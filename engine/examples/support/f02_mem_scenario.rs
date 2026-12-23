//! Escenario y utilidades del ejemplo `f02_mem` (F02-10).
//!
//! Este módulo NO es una librería pública ni se compila como example
//! independiente: se incluye con `#[path]` desde `examples/f02_mem.rs` y desde
//! `tests/f02_mem.rs`. Toda la lógica de fixtures, fases, CSV y parsing de
//! argumentos vive aquí para que el ejemplo y sus tests ejerciten exactamente
//! el mismo escenario.
//!
//! # Qué mide (y qué NO mide)
//!
//! Las cifras salen de [`engine::tree::WidgetTree::stats`]:
//!
//! * widgets vivos (`total`), alcanzables desde la raíz (`reachable`) y
//!   descolgados keep-alive (`detached`);
//! * texturas y canvases vivos de los almacenes CPU del árbol;
//! * bytes de payload y de capacidad reservada de esos almacenes CPU.
//!
//! **No es RSS, ni memoria total del proceso, ni memoria GPU.** Tampoco incluye
//! las estructuras internas del `SlotMap`/`HashMap`, el [`WidgetTree`] completo
//! (`size_of::<WidgetTree>()` no se usa) ni las copias del renderer. El ejemplo
//! no lanza `ps`, `sysctl`, `time` ni ningún subproceso: si se quiere medir RSS
//! real, `/usr/bin/time -l` es una medición EXTERNA y separada.
//!
//! # Fixture
//!
//! Cada ciclo construye 1000 widgets sobre el MISMO [`WidgetTree`] de la
//! corrida:
//!
//! * árbol activo de 968 widgets (raíz, contenido, 10 filas con 94 hojas cada
//!   una y 16 usuarios de recursos);
//! * subárbol descolgado de 32 widgets con 16 usuarios de recursos y hojas;
//! * 4 texturas RGBA8 de 64×64 px y 4 canvases de 16 líneas.
//!
//! Los recursos tienen DOS usuarios activos por handle. El subárbol descolgado
//! usa los CUATRO handles de textura y los CUATRO de canvas, de modo que
//! eliminar la raíz activa deja `reachable == 0` pero conserva los almacenes;
//! solo al eliminar el subárbol descolgado se liberan. Las capacidades de los
//! `Vec` se piden algo mayores que su longitud lógica a propósito, para que
//! `reserved_bytes` sea visiblemente distinto de `payload_bytes`.

// El módulo se comparte entre el example y el test: algunas constantes de
// fixture solo las consume el test, y el example no debe avisar de dead_code.
#![allow(dead_code)]

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use engine::canvas::{CanvasBuffer, CanvasHandle, CanvasLine};
use engine::taffy::Style;
use engine::texture::TextureId;
use engine::tree::{Paint, WidgetId, WidgetTree, WidgetTreeStats};

/// Ciclos por defecto cuando no se pasa `--cycles`.
pub const DEFAULT_CYCLES: usize = 3;

/// Tope de ciclos aceptado (acota una corrida accidentalmente enorme).
pub const MAX_CYCLES: usize = 64;

/// Número de fases emitidas por ciclo.
pub const PHASE_COUNT: usize = 6;

/// Cabecera CSV exacta, en el orden en que se emiten las columnas.
pub const CSV_HEADER: &str = "cycle,phase,total,reachable,detached,textures,texture_payload_bytes,texture_reserved_bytes,canvases,canvas_lines,canvas_payload_bytes,canvas_reserved_bytes";

/// Número de texturas del fixture.
pub const TEXTURE_COUNT: usize = 4;

/// Lado (px) de cada textura del fixture.
pub const TEXTURE_SIDE: u32 = 64;

/// Bytes lógicos de UNA textura RGBA8 de [`TEXTURE_SIDE`]×[`TEXTURE_SIDE`].
pub const TEXTURE_BYTES: usize = (TEXTURE_SIDE as usize) * (TEXTURE_SIDE as usize) * 4;

/// Payload de textura total del fixture (4 × 64×64 RGBA8).
pub const TEXTURE_PAYLOAD_BYTES: usize = TEXTURE_COUNT * TEXTURE_BYTES;

/// Número de canvases del fixture.
pub const CANVAS_COUNT: usize = 4;

/// Líneas por canvas del fixture.
pub const CANVAS_LINES: usize = 16;

/// `size_of::<CanvasLine>()`, el byte usado por las estadísticas de canvas.
pub const CANVAS_LINE_BYTES: usize = std::mem::size_of::<CanvasLine>();

/// Payload de canvas total del fixture (4 × 16 líneas).
pub const CANVAS_PAYLOAD_BYTES: usize = CANVAS_COUNT * CANVAS_LINES * CANVAS_LINE_BYTES;

/// Usuarios ACTIVOS por tipo de recurso (2 por cada handle de textura/canvas).
pub const RESOURCE_USERS: usize = 8;

/// Filas del árbol activo.
pub const ROWS: usize = 10;

/// Hojas por fila del árbol activo.
pub const FILLERS_PER_ROW: usize = 94;

/// Filas del subárbol descolgado.
pub const DETACHED_ROWS: usize = 2;

/// Hojas extra del subárbol descolgado.
pub const DETACHED_FILLERS: usize = 13;

/// Widgets alcanzables en la fase `built` (raíz + contenido + filas + hojas +
/// usuarios de recursos).
pub const ACTIVE_WIDGETS: usize = 1 + 1 + ROWS + ROWS * FILLERS_PER_ROW + 2 * RESOURCE_USERS;

/// Widgets del subárbol descolgado (raíz detached + filas + usuarios + hojas).
pub const DETACHED_WIDGETS: usize = 1 + DETACHED_ROWS + 2 * RESOURCE_USERS + DETACHED_FILLERS;

/// Total de widgets del fixture (`active + detached`).
pub const TOTAL_WIDGETS: usize = ACTIVE_WIDGETS + DETACHED_WIDGETS;

/// Fases de diagnóstico, en orden dentro de cada ciclo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Árbol vacío al inicio del ciclo (sin widgets ni recursos).
    Baseline,
    /// Fixture completo: árbol activo + subárbol descolgado + recursos.
    Built,
    /// Se eliminó UN usuario de textura compartida; los almacenes siguen vivos.
    PartialRemoved,
    /// Se eliminó la raíz activa: `reachable == 0`, el detached conserva todo.
    RootRemoved,
    /// Se eliminó el subárbol descolgado: todo a cero.
    DetachedRemoved,
    /// `clear()` final idempotente: todo a cero.
    Final,
}

impl Phase {
    /// Nombre estable usado en la columna `phase` del CSV.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::Built => "built",
            Self::PartialRemoved => "partial_removed",
            Self::RootRemoved => "root_removed",
            Self::DetachedRemoved => "detached_removed",
            Self::Final => "final",
        }
    }
}

/// Orden canónico de las fases dentro de un ciclo.
pub const PHASES: [Phase; PHASE_COUNT] = [
    Phase::Baseline,
    Phase::Built,
    Phase::PartialRemoved,
    Phase::RootRemoved,
    Phase::DetachedRemoved,
    Phase::Final,
];

/// Instantánea de una fase: ciclo, fase y stats CPU del árbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    /// Índice de ciclo (0-based).
    pub cycle: usize,
    /// Fase dentro del ciclo.
    pub phase: Phase,
    /// Stats devueltas por `WidgetTree::stats()`.
    pub stats: WidgetTreeStats,
}

impl Sample {
    /// Construye una muestra con la instantánea `stats`.
    #[must_use]
    pub fn new(cycle: usize, phase: Phase, stats: WidgetTreeStats) -> Self {
        Self {
            cycle,
            phase,
            stats,
        }
    }

    /// Fila CSV (sin el encabezado y sin salto de línea final).
    #[must_use]
    pub fn csv_row(&self) -> String {
        format!(
            "{},{},{},{},{},{},{},{},{},{},{},{}",
            self.cycle,
            self.phase.as_str(),
            self.stats.total,
            self.stats.reachable,
            self.stats.detached,
            self.stats.textures.len,
            self.stats.textures.payload_bytes,
            self.stats.textures.reserved_bytes,
            self.stats.canvases.len,
            self.stats.canvases.line_count,
            self.stats.canvases.payload_bytes,
            self.stats.canvases.reserved_bytes,
        )
    }
}

/// Serializa las muestras como CSV completo (cabecera + filas + `\n` final).
#[must_use]
pub fn render_csv(samples: &[Sample]) -> String {
    let mut csv = String::with_capacity(CSV_HEADER.len() + samples.len() * 96 + 1);
    csv.push_str(CSV_HEADER);
    csv.push('\n');
    for sample in samples {
        csv.push_str(&sample.csv_row());
        csv.push('\n');
    }
    csv
}

/// Configuración de línea de comandos.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// Ciclos a ejecutar (siempre en `1..=MAX_CYCLES`).
    pub cycles: usize,
    /// Ruta de salida; `None` = stdout.
    pub out: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            cycles: DEFAULT_CYCLES,
            out: None,
        }
    }
}

/// Error de parsing de argumentos. Nunca se convierte en pánico.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliError {
    /// Argumento que no es `--cycles` ni `--out`.
    UnknownArgument(OsString),
    /// Un flag esperaba un valor y no lo tenía (o el siguiente era otro flag).
    MissingValue {
        /// Flag afectado.
        flag: &'static str,
    },
    /// Flag repetido.
    DuplicateFlag {
        /// Flag afectado.
        flag: &'static str,
    },
    /// `--cycles` no era un entero representable.
    InvalidCycles(String),
    /// `--cycles` fuera de `1..=MAX_CYCLES`.
    CyclesOutOfRange {
        /// Valor recibido.
        value: usize,
        /// Tope aceptado.
        max: usize,
    },
    /// `--out` recibió una ruta vacía.
    EmptyOutPath,
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownArgument(argument) => {
                write!(f, "argumento desconocido: {}", argument.to_string_lossy())
            }
            Self::MissingValue { flag } => write!(f, "{flag} requiere un valor"),
            Self::DuplicateFlag { flag } => write!(f, "{flag} está repetido"),
            Self::InvalidCycles(value) => {
                write!(
                    f,
                    "--cycles debe ser un entero positivo (recibido: {value})"
                )
            }
            Self::CyclesOutOfRange { value, max } => {
                write!(f, "--cycles debe estar entre 1 y {max} (recibido: {value})")
            }
            Self::EmptyOutPath => f.write_str("--out requiere una ruta no vacía"),
        }
    }
}

impl std::error::Error for CliError {}

/// Error operativo después del parsing (E/S de salida).
#[derive(Debug)]
pub enum RunError {
    /// Error de argumentos.
    Cli(CliError),
    /// No se pudo escribir stdout o el archivo de `--out`.
    Output {
        /// Ruta afectada; `None` = stdout.
        path: Option<PathBuf>,
        /// Error de E/S original.
        source: io::Error,
    },
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cli(error) => error.fmt(f),
            Self::Output {
                path: Some(path),
                source,
            } => {
                write!(f, "no se pudo escribir {}: {source}", path.display())
            }
            Self::Output { path: None, source } => {
                write!(f, "no se pudo escribir stdout: {source}")
            }
        }
    }
}

impl std::error::Error for RunError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Cli(error) => Some(error),
            Self::Output { source, .. } => Some(source),
        }
    }
}

impl From<CliError> for RunError {
    fn from(error: CliError) -> Self {
        Self::Cli(error)
    }
}

/// Parsea `--cycles N` y `--out RUTA` sin dependencias.
///
/// * `--cycles` vale `1..=MAX_CYCLES`; por defecto [`DEFAULT_CYCLES`].
/// * `--out` es opcional y no puede ser una ruta vacía.
/// * Cualquier otro argumento, valor faltante o flag repetido es error.
pub fn parse_args<I>(args: I) -> Result<Config, CliError>
where
    I: IntoIterator<Item = OsString>,
{
    let mut args = args.into_iter();
    let mut cycles = DEFAULT_CYCLES;
    let mut cycles_seen = false;
    let mut out = None;
    while let Some(argument) = args.next() {
        if argument.as_os_str() == OsStr::new("--cycles") {
            if cycles_seen {
                return Err(CliError::DuplicateFlag { flag: "--cycles" });
            }
            cycles_seen = true;
            let value = next_value(&mut args, "--cycles")?;
            let text = value
                .to_str()
                .ok_or_else(|| CliError::InvalidCycles(value.to_string_lossy().into_owned()))?;
            let parsed = text
                .parse::<usize>()
                .map_err(|_| CliError::InvalidCycles(text.to_owned()))?;
            if !(1..=MAX_CYCLES).contains(&parsed) {
                return Err(CliError::CyclesOutOfRange {
                    value: parsed,
                    max: MAX_CYCLES,
                });
            }
            cycles = parsed;
        } else if argument.as_os_str() == OsStr::new("--out") {
            if out.is_some() {
                return Err(CliError::DuplicateFlag { flag: "--out" });
            }
            let value = next_value(&mut args, "--out")?;
            if value.is_empty() {
                return Err(CliError::EmptyOutPath);
            }
            out = Some(PathBuf::from(value));
        } else {
            return Err(CliError::UnknownArgument(argument));
        }
    }
    Ok(Config { cycles, out })
}

fn next_value<I>(args: &mut I, flag: &'static str) -> Result<OsString, CliError>
where
    I: Iterator<Item = OsString>,
{
    let Some(value) = args.next() else {
        return Err(CliError::MissingValue { flag });
    };
    // Un flag seguido de otro flag es un valor faltante, no una ruta/entero
    // llamado "--cycles" (evita diagnósticos confusos por un typo).
    if value.to_string_lossy().starts_with("--") {
        return Err(CliError::MissingValue { flag });
    }
    Ok(value)
}

/// Escribe `csv` a stdout (`out == None`) o a un archivo nuevo.
///
/// Con `--out` usa `create_new(true)`: falla si la ruta ya existe y NUNCA
/// trunca ni sobrescribe un archivo ajeno. Los errores de E/S se devuelven como
/// [`RunError::Output`], con la ruta para el diagnóstico.
pub fn write_csv(out: Option<&Path>, csv: &str) -> Result<(), RunError> {
    match out {
        None => {
            let stdout = io::stdout();
            let mut stdout = stdout.lock();
            stdout
                .write_all(csv.as_bytes())
                .map_err(|source| RunError::Output { path: None, source })?;
            stdout
                .flush()
                .map_err(|source| RunError::Output { path: None, source })
        }
        Some(path) => {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .map_err(|source| RunError::Output {
                    path: Some(path.to_path_buf()),
                    source,
                })?;
            file.write_all(csv.as_bytes())
                .and_then(|()| file.flush())
                .map_err(|source| RunError::Output {
                    path: Some(path.to_path_buf()),
                    source,
                })
        }
    }
}

/// Ejecuta un ciclo completo reutilizando `tree`.
///
/// Precondición: `tree` no tiene widgets ni recursos al entrar (el ejemplo
/// reutiliza el mismo árbol y cada ciclo termina en [`Phase::Final`] con todo a
/// cero). Devuelve las seis muestras en el orden de [`PHASES`].
pub fn run_cycle(tree: &mut WidgetTree, cycle: usize) -> [Sample; PHASE_COUNT] {
    let baseline = Sample::new(cycle, Phase::Baseline, tree.stats());

    let textures = create_textures(tree);
    let canvases = create_canvases(tree);
    let fixture = build_fixture(tree, &textures, &canvases);
    let built = Sample::new(cycle, Phase::Built, tree.stats());

    // Sale UN usuario activo de una textura COMPARTIDA: quedan otro usuario
    // activo y dos del subárbol detached, así que el almacén no pierde nada.
    tree.remove(fixture.first_texture_user);
    let partial_removed = Sample::new(cycle, Phase::PartialRemoved, tree.stats());

    // La raíz activa se va completa. El subárbol detached (parent == None)
    // sobrevive con los cuatro handles de textura y los cuatro de canvas.
    tree.remove(fixture.root);
    let root_removed = Sample::new(cycle, Phase::RootRemoved, tree.stats());

    tree.remove(fixture.detached_root);
    let detached_removed = Sample::new(cycle, Phase::DetachedRemoved, tree.stats());

    // Idempotente: no quedan widgets; el snapshot debe seguir a cero.
    tree.clear();
    let final_sample = Sample::new(cycle, Phase::Final, tree.stats());

    [
        baseline,
        built,
        partial_removed,
        root_removed,
        detached_removed,
        final_sample,
    ]
}

struct Fixture {
    root: WidgetId,
    detached_root: WidgetId,
    first_texture_user: WidgetId,
}

fn create_textures(tree: &mut WidgetTree) -> Vec<TextureId> {
    let mut handles = Vec::with_capacity(TEXTURE_COUNT);
    for index in 0..TEXTURE_COUNT {
        let handle = tree.textures_mut().create();
        // Capacidad extra deliberada (fixture): distingue reserved de payload.
        let mut rgba = Vec::with_capacity(TEXTURE_BYTES + index * 1024);
        rgba.resize(TEXTURE_BYTES, 0);
        for (offset, byte) in rgba.iter_mut().enumerate() {
            *byte = ((offset + index * 17) % 251) as u8;
        }
        tree.textures_mut()
            .upload(handle, TEXTURE_SIDE, TEXTURE_SIDE, rgba);
        handles.push(handle);
    }
    handles
}

fn create_canvases(tree: &mut WidgetTree) -> Vec<CanvasHandle> {
    let mut handles = Vec::with_capacity(CANVAS_COUNT);
    for index in 0..CANVAS_COUNT {
        let handle = tree.canvases_mut().create();
        // Capacidad extra deliberada (fixture): distingue reserved de payload.
        let mut lines = Vec::with_capacity(CANVAS_LINES + index * 4);
        for line_index in 0..CANVAS_LINES {
            let x = line_index as f32 + index as f32 * 0.25;
            let amplitude = 4.0 + (line_index % 7) as f32 * 2.0;
            lines.push(CanvasLine {
                x1: x,
                y1: TEXTURE_SIDE as f32,
                x2: x,
                y2: TEXTURE_SIDE as f32 - amplitude,
                width: 1.0,
                color: [0.2, 0.9, 0.6, 1.0],
            });
        }
        tree.canvases_mut().set_lines(
            handle,
            CanvasBuffer {
                width: 128.0,
                height: TEXTURE_SIDE as f32,
                lines,
            },
        );
        handles.push(handle);
    }
    handles
}

fn build_fixture(
    tree: &mut WidgetTree,
    textures: &[TextureId],
    canvases: &[CanvasHandle],
) -> Fixture {
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let content = tree.create_widget(Some(root), Style::default(), Paint::None);
    let mut active_children = Vec::with_capacity(ROWS + 2 * RESOURCE_USERS);

    for _ in 0..ROWS {
        let row = tree.create_widget(Some(content), Style::default(), Paint::None);
        active_children.push(row);
        for _ in 0..FILLERS_PER_ROW {
            tree.create_widget(Some(row), Style::default(), Paint::None);
        }
    }

    // Primer usuario activo de la textura 0: es el que se elimina en
    // `partial_removed`. Otros usuarios (activos y detached) la mantienen viva.
    let first_texture_user = tree.create_widget(
        Some(content),
        Style::default(),
        Paint::Texture {
            handle: textures[0],
        },
    );
    active_children.push(first_texture_user);
    for index in 1..RESOURCE_USERS {
        let handle = textures[index % textures.len()];
        let id = tree.create_widget(Some(content), Style::default(), Paint::Texture { handle });
        active_children.push(id);
    }
    for index in 0..RESOURCE_USERS {
        let handle = canvases[index % canvases.len()];
        let id = tree.create_widget(Some(content), Style::default(), Paint::Canvas { handle });
        active_children.push(id);
    }

    // El subárbol detached nace colgado de `content` y se desengancha con
    // `set_children` en la última línea: sus widgets siguen VIVOS (keep-alive)
    // y conservan sus recursos.
    let detached_root = tree.create_widget(Some(content), Style::default(), Paint::None);
    for _ in 0..DETACHED_ROWS {
        tree.create_widget(Some(detached_root), Style::default(), Paint::None);
    }
    for index in 0..RESOURCE_USERS {
        let handle = textures[index % textures.len()];
        tree.create_widget(
            Some(detached_root),
            Style::default(),
            Paint::Texture { handle },
        );
    }
    for index in 0..RESOURCE_USERS {
        let handle = canvases[index % canvases.len()];
        tree.create_widget(
            Some(detached_root),
            Style::default(),
            Paint::Canvas { handle },
        );
    }
    for _ in 0..DETACHED_FILLERS {
        tree.create_widget(Some(detached_root), Style::default(), Paint::None);
    }

    tree.set_children(content, &active_children);

    Fixture {
        root,
        detached_root,
        first_texture_user,
    }
}
