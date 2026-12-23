//! Animaciones declarativas estilo CSS Animations (fase 1) y transiciones
//! implícitas estilo CSS Transitions (fase 2).
//!
//! Este módulo es CPU PURO: no conoce [`crate::tree::WidgetTree`], no depende de
//! `winit` y no lee relojes globales. Una animación es un **valor** (se define
//! en un archivo del consumidor y se aplica a cualquier nodo) y el muestreo es
//! una función pura que recibe el tiempo transcurrido inyectado. Así el mismo
//! modelo sirve en macOS y Android y los tests son deterministas.
//!
//! # Modelo CSS adoptado
//!
//! * [`Easing`] reproduce las *timing functions* CSS
//!   (`animation-timing-function`): `linear`, `ease`, `ease-in`, `ease-out`,
//!   `ease-in-out`, `cubic-bezier(...)` y `steps(n, start|end)`.
//! * [`Keyframes`] es una lista de offsets `0.0..=1.0` con las propiedades que
//!   cambian en cada uno. Si una propiedad no tiene keyframe `0%` o `100%`, se
//!   usa el valor base del nodo (keyframes implícitos de CSS).
//! * [`Animation`] suma `duration`, `delay` (admite negativos), `easing`,
//!   `iterations` (incluidas fraccionarias), `direction` y `fill_mode`.
//! * [`sample`] implementa las fases *before / active / after*, la iteración
//!   actual, la dirección y el `fill-mode`.
//!
//! La fase 1 solo anima valores numéricos ([`AnimValue::Px`]) y colores
//! ([`AnimValue::Color`], RGBA sRGB no premultiplicado, el mismo formato de
//! [`crate::tree::Paint::Solid`]). La fase 2 añade las transiciones implícitas
//! ([`Transition`]) que el árbol dispara desde sus setters públicos. La fase 3a
//! parcial añade `border-radius`, `padding`, `margin` y `transform` 2D
//! (`translate` + `rotate` + `scale`, con `transform-origin`); las escalas y la
//! rotación usan [`AnimValue::Number`] y el resto longitudes [`AnimValue::Px`].
//! La fase 3a-U2 añade `opacity` exacta de grupo (también [`AnimValue::Number`],
//! recortada a `0..=1` al aplicarla). La fase 3b añade `rotate` y las capas de
//! transformación; la fase 4 añade timelines de scroll/vista. La fase 5 añade
//! eventos (`animation*`/`transition*`), coreografías, springs y movimiento
//! reducido. La fase 6 añade `skew`, interpolación en espacios de color
//! (`Srgb`, `SrgbLinear`, `Oklab`, `Oklch`), animación de `font-size`/
//! `letter-spacing` y `animation-composition` (`replace`/`add`/`accumulate`).
//! La fase 7 añade `box-shadow`, `filter` y `clip-path`
//! ([`AnimValue::ClipPath`], interpolación por parámetros o discreta). La fase 8
//! añade `rotateX`/`rotateY`/`translateZ`/`scaleZ`, la propiedad `perspective`
//! y `perspective()` del propio transform (componentes 3D de la homografía).

use std::cmp::Ordering;
use std::f32::consts::{PI, TAU};
use std::time::Duration;

use crate::scene::{BoxShadow, ClipPath, FilterFn};
use crate::tree::WidgetId;

/// Cadencia de frame usada por el scheduler mientras hay animaciones activas.
pub const ANIMATION_TICK: Duration = Duration::from_millis(16);

/// Tolerancia (px lógicos) usada al aplanar curvas de [`OffsetPath`].
pub const OFFSET_PATH_TOLERANCE: f32 = 0.05;

/// Trayectoria de `offset-path` en px relativos al origen de layout del PADRE.
///
/// Se construye con los builders encadenables [`Self::move_to`],
/// [`Self::line_to`], [`Self::quad_to`], [`Self::cubic_to`] y [`Self::close`],
/// o con los atajos [`Self::circle`] / [`Self::ellipse`]. Internamente las
/// curvas se aplanan a una polilínea (tolerancia [`OFFSET_PATH_TOLERANCE`]) y se
/// guarda una tabla de longitud acumulada para muestrear por longitud de arco.
/// [`Self::ray`] guarda parámetros sin aplanar y se resuelve en el árbol.
///
/// Un camino sin puntos o de longitud 0 no tiene efecto.
#[derive(Clone, Debug)]
pub struct OffsetPath {
    points: Vec<[f32; 2]>,
    cumulative: Vec<f32>,
    length: f32,
    closed: bool,
    current: [f32; 2],
    start: [f32; 2],
    started: bool,
    /// Cuando es `Some`, la trayectoria es un `ray()` que se resuelve en la
    /// composición porque depende del tamaño del bloque contenedor.
    ray: Option<Ray>,
}

/// Tamaño de un `ray()` de CSS, relativo al bloque contenedor (el padre).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RaySize {
    /// Distancia hasta el borde más cercano en la dirección del rayo.
    #[default]
    ClosestSide,
    /// Distancia hasta el borde más lejano en la dirección del rayo.
    FarthestSide,
    /// Distancia hasta la esquina más cercana del bloque contenedor.
    ClosestCorner,
    /// Distancia hasta la esquina más lejana del bloque contenedor.
    FarthestCorner,
    /// Distancia hasta el borde que corta el rayo (el de salida).
    Sides,
}

/// `ray(<angle> [<size>] [contain])` sin resolver: la geometría depende del
/// rect del padre y de la posición inicial del nodo, así que se guarda como
/// parámetros y se calcula al componer la transformación.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Ray {
    angle_deg: f32,
    size: RaySize,
    contain: bool,
}

impl Default for OffsetPath {
    fn default() -> Self {
        Self::new()
    }
}

impl PartialEq for OffsetPath {
    /// Compara la geometría aplanada (`points` y `closed`) y los parámetros de
    /// `ray()`; el estado interno de construcción (`current`, `start`,
    /// `started`, longitud y tabla acumulada) no participa.
    fn eq(&self, other: &Self) -> bool {
        self.points == other.points && self.closed == other.closed && self.ray == other.ray
    }
}

impl OffsetPath {
    /// Camino vacío.
    #[must_use]
    pub fn new() -> Self {
        Self {
            points: Vec::new(),
            cumulative: Vec::new(),
            length: 0.0,
            closed: false,
            current: [0.0, 0.0],
            start: [0.0, 0.0],
            started: false,
            ray: None,
        }
    }

    /// Construye un `ray()` de CSS: rayo desde la posición inicial del nodo
    /// (`offset-position`, o su ancla de layout si no se fija) en la dirección
    /// del ángulo CSS (`0deg` = arriba, sentido horario).
    ///
    /// La longitud la decide `size` sobre el bloque contenedor (el padre) y
    /// `offset-distance` la recorre como fracción; a diferencia de un camino
    /// abierto, el rayo no satura al pasar de `1.0`. `contain` acorta la
    /// longitud restando la mitad de la proyección de la caja en la dirección
    /// del rayo (aproximación documentada).
    ///
    /// Como depende del layout, [`Self::sample`] devuelve `None`; el árbol lo
    /// resuelve en la composición con el rect del padre.
    #[must_use]
    pub fn ray(angle_deg: f32, size: RaySize, contain: bool) -> Self {
        Self {
            ray: Some(Ray {
                angle_deg: if angle_deg.is_finite() {
                    angle_deg
                } else {
                    0.0
                },
                size,
                contain,
            }),
            ..Self::new()
        }
    }

    /// Inicia un subcamino en `(x, y)`. Varias llamadas separan subcaminos
    /// (sin longitud entre ellos).
    #[must_use]
    pub fn move_to(mut self, x: f32, y: f32) -> Self {
        let point = [x, y];
        if !point.iter().all(|value| value.is_finite()) {
            return self;
        }
        self.current = point;
        self.start = point;
        if !self.started {
            self.started = true;
            self.push_point(point);
        } else if self.points.last().copied() != Some(point) {
            self.push_discontinuity(point);
        }
        self
    }

    /// Añade una recta hasta `(x, y)`.
    #[must_use]
    pub fn line_to(mut self, x: f32, y: f32) -> Self {
        self.ensure_started();
        self.push_point([x, y]);
        self
    }

    /// Añade una cuadrática con control `(cx, cy)` hasta `(x, y)`.
    #[must_use]
    pub fn quad_to(mut self, cx: f32, cy: f32, x: f32, y: f32) -> Self {
        self.ensure_started();
        let control = [cx, cy];
        let end = [x, y];
        if control
            .iter()
            .chain(end.iter())
            .all(|value| value.is_finite())
        {
            self.flatten_quad(self.current, control, end, 0);
        }
        self
    }

    /// Añade una cúbica con controles `(c1x, c1y)`/`(c2x, c2y)` hasta `(x, y)`.
    #[must_use]
    pub fn cubic_to(mut self, c1x: f32, c1y: f32, c2x: f32, c2y: f32, x: f32, y: f32) -> Self {
        self.ensure_started();
        let c1 = [c1x, c1y];
        let c2 = [c2x, c2y];
        let end = [x, y];
        if c1
            .iter()
            .chain(c2.iter())
            .chain(end.iter())
            .all(|value| value.is_finite())
        {
            self.flatten_cubic(self.current, c1, c2, end, 0);
        }
        self
    }

    /// Cierra el subcamino actual (une el punto actual con el inicio). En un
    /// camino cerrado la fracción de muestreo hace *wrap* como CSS.
    #[must_use]
    pub fn close(mut self) -> Self {
        if !self.started || self.points.is_empty() {
            return self;
        }
        let start = self.start;
        if self.current != start {
            self.push_point(start);
        } else {
            self.current = start;
        }
        self.closed = true;
        self
    }

    /// Círculo de centro `(cx, cy)` y radio `r`, cerrado.
    #[must_use]
    pub fn circle(cx: f32, cy: f32, r: f32) -> Self {
        Self::ellipse(cx, cy, r, r)
    }

    /// Elipse de centro `(cx, cy)` y radios `rx`/`ry`, cerrada.
    #[must_use]
    pub fn ellipse(cx: f32, cy: f32, rx: f32, ry: f32) -> Self {
        if !cx.is_finite()
            || !cy.is_finite()
            || !rx.is_finite()
            || !ry.is_finite()
            || rx <= 0.0
            || ry <= 0.0
        {
            return Self::new();
        }
        // Aproximación cúbica estándar de una elipse (kappa de 4 arcos).
        const KAPPA: f32 = 0.552_284_8;
        let kx = KAPPA * rx;
        let ky = KAPPA * ry;
        Self::new()
            .move_to(cx + rx, cy)
            .cubic_to(cx + rx, cy + ky, cx + kx, cy + ry, cx, cy + ry)
            .cubic_to(cx - kx, cy + ry, cx - rx, cy + ky, cx - rx, cy)
            .cubic_to(cx - rx, cy - ky, cx - kx, cy - ry, cx, cy - ry)
            .cubic_to(cx + kx, cy - ry, cx + rx, cy - ky, cx + rx, cy)
            .close()
    }

    /// Longitud total aplanada (px lógicos).
    #[must_use]
    pub fn length(&self) -> f32 {
        self.length
    }

    /// ¿El camino está cerrado?
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Muestrea por longitud de arco. `fraction == 0` es el inicio y `1` el
    /// final; admite cualquier valor finito (el llamador puede usar `1.25`
    /// para pedir un cuarto de vuelta adicional). En un camino cerrado la
    /// fracción hace *wrap* y en uno abierto se satura. Devuelve el punto y el
    /// ángulo de la tangente (radianes). `None` para un camino vacío o de
    /// longitud 0, y siempre para un `ray()` (necesita el contexto del padre).
    #[must_use]
    pub fn sample(&self, fraction: f32) -> Option<([f32; 2], f32)> {
        if self.points.len() < 2 || !self.length.is_finite() || self.length <= f32::EPSILON {
            return None;
        }
        let fraction = if fraction.is_finite() { fraction } else { 0.0 };
        let fraction = if self.closed {
            fraction.rem_euclid(1.0)
        } else {
            fraction.clamp(0.0, 1.0)
        };
        let target = fraction * self.length;
        let mut last_nonzero = None;
        for index in 0..self.points.len() - 1 {
            let start = self.cumulative[index];
            let end = self.cumulative[index + 1];
            if end - start <= f32::EPSILON {
                continue;
            }
            last_nonzero = Some(index);
            if target >= start && target <= end {
                let local = ((target - start) / (end - start)).clamp(0.0, 1.0);
                return Some(self.sample_segment(index, local));
            }
        }
        let index = last_nonzero?;
        Some(self.sample_segment(index, 1.0))
    }

    /// Resuelve un `ray()` con el contexto de layout: `parent_size` es el
    /// tamaño del bloque contenedor, `base` el origen del rayo en coordenadas
    /// del padre y `box_size` la caja del nodo (para `contain`).
    ///
    /// Devuelve el punto del rayo (coordenadas del padre) y el ángulo CSS de
    /// la tangente, ya como rotación de la caja (`0` = apuntando a la derecha).
    /// `None` si la trayectoria no es un rayo o si algún dato no es finito.
    pub(crate) fn sample_ray(
        &self,
        fraction: f32,
        parent_size: [f32; 2],
        base: [f32; 2],
        box_size: [f32; 2],
    ) -> Option<([f32; 2], f32)> {
        let ray = self.ray?;
        if !parent_size
            .iter()
            .chain(base.iter())
            .chain(box_size.iter())
            .all(|value| value.is_finite())
        {
            return None;
        }
        let angle = ray.angle_deg.to_radians();
        let (sin, cos) = angle.sin_cos();
        // CSS: 0deg apunta arriba y el sentido es horario.
        let direction = [sin, -cos];
        let mut length = ray_length(ray.size, parent_size, base, direction);
        if ray.contain {
            // Aproximación: el centro de la caja recorre el rayo, así que
            // restamos media proyección de la caja en la dirección del rayo.
            let projection =
                0.5 * (direction[0].abs() * box_size[0] + direction[1].abs() * box_size[1]);
            length = (length - projection).max(0.0);
        }
        let fraction = if fraction.is_finite() {
            fraction.max(0.0)
        } else {
            0.0
        };
        let distance = fraction * length;
        let point = [
            base[0] + direction[0] * distance,
            base[1] + direction[1] * distance,
        ];
        Some((point, direction[1].atan2(direction[0])))
    }

    fn sample_segment(&self, index: usize, local: f32) -> ([f32; 2], f32) {
        let from = self.points[index];
        let to = self.points[index + 1];
        let point = [
            from[0] + (to[0] - from[0]) * local,
            from[1] + (to[1] - from[1]) * local,
        ];
        let angle = (to[1] - from[1]).atan2(to[0] - from[0]);
        (point, angle)
    }

    fn ensure_started(&mut self) {
        if !self.started {
            self.started = true;
            self.start = self.current;
            self.push_point(self.current);
        }
    }

    fn push_point(&mut self, point: [f32; 2]) {
        if !point.iter().all(|value| value.is_finite()) {
            return;
        }
        if self.points.last().copied() == Some(point) {
            self.current = point;
            return;
        }
        let segment = self
            .points
            .last()
            .map_or(0.0, |last| distance(*last, point));
        self.length += segment;
        self.points.push(point);
        self.cumulative.push(self.length);
        self.current = point;
    }

    /// Punto de un nuevo subcamino: no suma longitud (hueco entre subcaminos).
    fn push_discontinuity(&mut self, point: [f32; 2]) {
        if !point.iter().all(|value| value.is_finite()) {
            return;
        }
        self.points.push(point);
        self.cumulative.push(self.length);
        self.current = point;
    }

    fn flatten_quad(&mut self, p0: [f32; 2], p1: [f32; 2], p2: [f32; 2], depth: u32) {
        if depth >= 16 || distance_to_segment(p1, p0, p2) <= OFFSET_PATH_TOLERANCE {
            self.push_point(p2);
            return;
        }
        let mid01 = midpoint(p0, p1);
        let mid12 = midpoint(p1, p2);
        let mid = midpoint(mid01, mid12);
        self.flatten_quad(p0, mid01, mid, depth + 1);
        self.flatten_quad(mid, mid12, p2, depth + 1);
    }

    fn flatten_cubic(
        &mut self,
        p0: [f32; 2],
        p1: [f32; 2],
        p2: [f32; 2],
        p3: [f32; 2],
        depth: u32,
    ) {
        let flatness = distance_to_segment(p1, p0, p3).max(distance_to_segment(p2, p0, p3));
        if depth >= 16 || flatness <= OFFSET_PATH_TOLERANCE {
            self.push_point(p3);
            return;
        }
        let mid01 = midpoint(p0, p1);
        let mid12 = midpoint(p1, p2);
        let mid23 = midpoint(p2, p3);
        let mid012 = midpoint(mid01, mid12);
        let mid123 = midpoint(mid12, mid23);
        let mid = midpoint(mid012, mid123);
        self.flatten_cubic(p0, mid01, mid012, mid, depth + 1);
        self.flatten_cubic(mid, mid123, mid23, p3, depth + 1);
    }
}

/// Longitud de un rayo desde `base` (coordenadas del padre) en `direction`
/// (vector unitario) hasta el tamaño `size` del bloque `parent_size`.
fn ray_length(size: RaySize, parent_size: [f32; 2], base: [f32; 2], direction: [f32; 2]) -> f32 {
    let [width, height] = parent_size;
    if width <= 0.0 || height <= 0.0 {
        return 0.0;
    }
    if matches!(size, RaySize::ClosestCorner | RaySize::FarthestCorner) {
        let mut closest = f32::INFINITY;
        let mut farthest = 0.0_f32;
        for [x, y] in [[0.0, 0.0], [width, 0.0], [0.0, height], [width, height]] {
            let distance = ((x - base[0]).powi(2) + (y - base[1]).powi(2)).sqrt();
            closest = closest.min(distance);
            farthest = farthest.max(distance);
        }
        return if matches!(size, RaySize::ClosestCorner) {
            closest
        } else {
            farthest
        };
    }
    let mut closest = f32::INFINITY;
    let mut farthest = 0.0_f32;
    let mut consider = |t: f32| {
        if t.is_finite() && t > f32::EPSILON {
            closest = closest.min(t);
            farthest = farthest.max(t);
        }
    };
    if direction[0].abs() > f32::EPSILON {
        consider((0.0 - base[0]) / direction[0]);
        consider((width - base[0]) / direction[0]);
    }
    if direction[1].abs() > f32::EPSILON {
        consider((0.0 - base[1]) / direction[1]);
        consider((height - base[1]) / direction[1]);
    }
    match size {
        RaySize::FarthestSide => farthest,
        // `ClosestSide` y `Sides` son la salida del rayo: el primer borde que
        // corta en su dirección.
        _ => {
            if closest.is_finite() {
                closest
            } else {
                0.0
            }
        }
    }
}

/// Error de sintaxis al interpretar un atributo `d` de SVG (o el argumento de
/// CSS `offset-path: path("...")`) en [`OffsetPath::from_svg`].
///
/// Lleva el índice de **byte** de la entrada donde se detectó el problema y un
/// mensaje legible; implementa [`std::error::Error`] para poder propagarse con
/// `?`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OffsetPathParseError {
    position: usize,
    message: String,
}

impl OffsetPathParseError {
    fn new(position: usize, message: impl Into<String>) -> Self {
        Self {
            position,
            message: message.into(),
        }
    }

    /// Índice de byte de la entrada donde falló el análisis.
    #[must_use]
    pub fn position(&self) -> usize {
        self.position
    }

    /// Descripción del error.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for OffsetPathParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "offset-path inválido en byte {position}: {message}",
            position = self.position,
            message = self.message
        )
    }
}

impl std::error::Error for OffsetPathParseError {}

impl std::str::FromStr for OffsetPath {
    type Err = OffsetPathParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::from_svg(s)
    }
}

impl OffsetPath {
    /// Construye un camino a partir de la sintaxis del atributo `d` de SVG
    /// (la misma que acepta CSS `offset-path: path("...")`).
    ///
    /// Acepta los comandos `M m L l H h V v C c S s Q q T t A a Z z`, con
    /// números con signo, decimales y exponentes, separadores opcionales
    /// (coma/espacio) y números pegados (`"M10-5"`, `".5.5"`). Los comandos
    /// repetidos de forma implícita se interpretan con su comando asociado
    /// (tras un `M`/`m`, los pares extra son `L`/`l`). Los comandos relativos
    /// se resuelven respecto al punto actual, `S`/`T` reflejan el control
    /// anterior y los arcos elípticos (`A`/`a`) se convierten a cúbicas con el
    /// algoritmo de *endpoint parameterization* estándar de SVG.
    ///
    /// # Errors
    ///
    /// Devuelve [`OffsetPathParseError`] si un comando es desconocido o faltan
    /// números en medio de una serie de parámetros.
    pub fn from_svg(d: &str) -> Result<Self, OffsetPathParseError> {
        SvgPathParser::new(d).parse()
    }
}

/// Parser de la gramática de `d` de SVG. Se apoya en los builders de
/// [`OffsetPath`] para generar la geometría.
struct SvgPathParser<'a> {
    input: &'a [u8],
    position: usize,
    path: OffsetPath,
    current: [f32; 2],
    subpath_start: [f32; 2],
    last_cubic: Option<[f32; 2]>,
    last_quad: Option<[f32; 2]>,
}

impl<'a> SvgPathParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            input: input.as_bytes(),
            position: 0,
            path: OffsetPath::new(),
            current: [0.0, 0.0],
            subpath_start: [0.0, 0.0],
            last_cubic: None,
            last_quad: None,
        }
    }

    fn parse(mut self) -> Result<OffsetPath, OffsetPathParseError> {
        loop {
            self.skip_separators();
            if self.position >= self.input.len() {
                break;
            }
            let command = self.input[self.position];
            let known = matches!(
                command,
                b'M' | b'm'
                    | b'L'
                    | b'l'
                    | b'H'
                    | b'h'
                    | b'V'
                    | b'v'
                    | b'C'
                    | b'c'
                    | b'S'
                    | b's'
                    | b'Q'
                    | b'q'
                    | b'T'
                    | b't'
                    | b'A'
                    | b'a'
                    | b'Z'
                    | b'z'
            );
            if !known {
                return Err(OffsetPathParseError::new(
                    self.position,
                    "se esperaba un comando de path",
                ));
            }
            self.position += 1;
            self.command(command)?;
        }
        Ok(self.path)
    }

    fn command(&mut self, command: u8) -> Result<(), OffsetPathParseError> {
        match command {
            b'M' => self.moveto(false),
            b'm' => self.moveto(true),
            b'L' => self.lineto(false),
            b'l' => self.lineto(true),
            b'H' => self.horizontal(false),
            b'h' => self.horizontal(true),
            b'V' => self.vertical(false),
            b'v' => self.vertical(true),
            b'C' => self.cubic(false),
            b'c' => self.cubic(true),
            b'S' => self.smooth_cubic(false),
            b's' => self.smooth_cubic(true),
            b'Q' => self.quad(false),
            b'q' => self.quad(true),
            b'T' => self.smooth_quad(false),
            b't' => self.smooth_quad(true),
            b'A' => self.arc(false),
            b'a' => self.arc(true),
            b'Z' | b'z' => self.close_subpath(),
            _ => Ok(()),
        }
    }

    fn moveto(&mut self, relative: bool) -> Result<(), OffsetPathParseError> {
        let mut count = 0;
        loop {
            if !self.next_is_number() {
                break;
            }
            let x = self.parse_number()?;
            let y = self.parse_number()?;
            let point = self.resolve(relative, x, y);
            let path = std::mem::take(&mut self.path);
            if count == 0 {
                self.path = path.move_to(point[0], point[1]);
                self.subpath_start = point;
            } else {
                self.path = path.line_to(point[0], point[1]);
            }
            self.current = point;
            count += 1;
        }
        if count == 0 {
            return Err(self.missing("se esperaban coordenadas para M"));
        }
        self.clear_controls();
        Ok(())
    }

    fn lineto(&mut self, relative: bool) -> Result<(), OffsetPathParseError> {
        let mut count = 0;
        loop {
            if !self.next_is_number() {
                break;
            }
            let x = self.parse_number()?;
            let y = self.parse_number()?;
            let point = self.resolve(relative, x, y);
            let path = std::mem::take(&mut self.path);
            self.path = path.line_to(point[0], point[1]);
            self.current = point;
            count += 1;
        }
        if count == 0 {
            return Err(self.missing("se esperaban coordenadas para L"));
        }
        self.clear_controls();
        Ok(())
    }

    fn horizontal(&mut self, relative: bool) -> Result<(), OffsetPathParseError> {
        let mut count = 0;
        loop {
            if !self.next_is_number() {
                break;
            }
            let value = self.parse_number()?;
            let x = if relative {
                self.current[0] + value
            } else {
                value
            };
            let point = [x, self.current[1]];
            let path = std::mem::take(&mut self.path);
            self.path = path.line_to(point[0], point[1]);
            self.current = point;
            count += 1;
        }
        if count == 0 {
            return Err(self.missing("se esperaba una coordenada para H"));
        }
        self.clear_controls();
        Ok(())
    }

    fn vertical(&mut self, relative: bool) -> Result<(), OffsetPathParseError> {
        let mut count = 0;
        loop {
            if !self.next_is_number() {
                break;
            }
            let value = self.parse_number()?;
            let y = if relative {
                self.current[1] + value
            } else {
                value
            };
            let point = [self.current[0], y];
            let path = std::mem::take(&mut self.path);
            self.path = path.line_to(point[0], point[1]);
            self.current = point;
            count += 1;
        }
        if count == 0 {
            return Err(self.missing("se esperaba una coordenada para V"));
        }
        self.clear_controls();
        Ok(())
    }

    fn cubic(&mut self, relative: bool) -> Result<(), OffsetPathParseError> {
        let mut count = 0;
        loop {
            if !self.next_is_number() {
                break;
            }
            let c1x = self.parse_number()?;
            let c1y = self.parse_number()?;
            let c2x = self.parse_number()?;
            let c2y = self.parse_number()?;
            let x = self.parse_number()?;
            let y = self.parse_number()?;
            let c1 = self.resolve(relative, c1x, c1y);
            let c2 = self.resolve(relative, c2x, c2y);
            let end = self.resolve(relative, x, y);
            let path = std::mem::take(&mut self.path);
            self.path = path.cubic_to(c1[0], c1[1], c2[0], c2[1], end[0], end[1]);
            self.current = end;
            self.last_cubic = Some(c2);
            count += 1;
        }
        if count == 0 {
            return Err(self.missing("se esperaban 6 números para C"));
        }
        self.last_quad = None;
        Ok(())
    }

    fn smooth_cubic(&mut self, relative: bool) -> Result<(), OffsetPathParseError> {
        let mut count = 0;
        loop {
            if !self.next_is_number() {
                break;
            }
            let c2x = self.parse_number()?;
            let c2y = self.parse_number()?;
            let x = self.parse_number()?;
            let y = self.parse_number()?;
            let current = self.current;
            let c1 = match self.last_cubic {
                Some(prev) => [2.0 * current[0] - prev[0], 2.0 * current[1] - prev[1]],
                None => current,
            };
            let c2 = self.resolve(relative, c2x, c2y);
            let end = self.resolve(relative, x, y);
            let path = std::mem::take(&mut self.path);
            self.path = path.cubic_to(c1[0], c1[1], c2[0], c2[1], end[0], end[1]);
            self.current = end;
            self.last_cubic = Some(c2);
            count += 1;
        }
        if count == 0 {
            return Err(self.missing("se esperaban 4 números para S"));
        }
        self.last_quad = None;
        Ok(())
    }

    fn quad(&mut self, relative: bool) -> Result<(), OffsetPathParseError> {
        let mut count = 0;
        loop {
            if !self.next_is_number() {
                break;
            }
            let cx = self.parse_number()?;
            let cy = self.parse_number()?;
            let x = self.parse_number()?;
            let y = self.parse_number()?;
            let control = self.resolve(relative, cx, cy);
            let end = self.resolve(relative, x, y);
            let path = std::mem::take(&mut self.path);
            self.path = path.quad_to(control[0], control[1], end[0], end[1]);
            self.current = end;
            self.last_quad = Some(control);
            count += 1;
        }
        if count == 0 {
            return Err(self.missing("se esperaban 4 números para Q"));
        }
        self.last_cubic = None;
        Ok(())
    }

    fn smooth_quad(&mut self, relative: bool) -> Result<(), OffsetPathParseError> {
        let mut count = 0;
        loop {
            if !self.next_is_number() {
                break;
            }
            let x = self.parse_number()?;
            let y = self.parse_number()?;
            let current = self.current;
            let control = match self.last_quad {
                Some(prev) => [2.0 * current[0] - prev[0], 2.0 * current[1] - prev[1]],
                None => current,
            };
            let end = self.resolve(relative, x, y);
            let path = std::mem::take(&mut self.path);
            self.path = path.quad_to(control[0], control[1], end[0], end[1]);
            self.current = end;
            self.last_quad = Some(control);
            count += 1;
        }
        if count == 0 {
            return Err(self.missing("se esperaban 2 números para T"));
        }
        self.last_cubic = None;
        Ok(())
    }

    fn arc(&mut self, relative: bool) -> Result<(), OffsetPathParseError> {
        let mut count = 0;
        loop {
            if !self.next_is_number() {
                break;
            }
            let rx = self.parse_number()?;
            let ry = self.parse_number()?;
            let rotation = self.parse_number()?;
            let large_arc = self.parse_flag()?;
            let sweep = self.parse_flag()?;
            let x = self.parse_number()?;
            let y = self.parse_number()?;
            let end = self.resolve(relative, x, y);
            self.arc_to(rx, ry, rotation, large_arc, sweep, end);
            self.current = end;
            count += 1;
        }
        if count == 0 {
            return Err(self.missing("se esperaban 7 valores para A"));
        }
        self.clear_controls();
        Ok(())
    }

    fn close_subpath(&mut self) -> Result<(), OffsetPathParseError> {
        let path = std::mem::take(&mut self.path);
        self.path = path.close();
        self.current = self.subpath_start;
        self.clear_controls();
        Ok(())
    }

    /// Convierte un arco elíptico (endpoint parameterization de SVG, apéndice
    /// F.6) en una secuencia de cúbicas y las añade al camino.
    fn arc_to(
        &mut self,
        rx: f32,
        ry: f32,
        rotation: f32,
        large_arc: bool,
        sweep: bool,
        end: [f32; 2],
    ) {
        let start = self.current;
        if !rx.is_finite()
            || !ry.is_finite()
            || !rotation.is_finite()
            || !end.iter().all(|value| value.is_finite())
        {
            self.push_line(end);
            return;
        }
        let mut rx = rx.abs();
        let mut ry = ry.abs();
        if rx <= f32::EPSILON || ry <= f32::EPSILON {
            self.push_line(end);
            return;
        }
        if distance(start, end) <= f32::EPSILON {
            // Arco degenerado (mismos extremos): no aporta geometría.
            return;
        }
        let (sin_phi, cos_phi) = rotation.to_radians().sin_cos();
        let dx2 = (start[0] - end[0]) * 0.5;
        let dy2 = (start[1] - end[1]) * 0.5;
        let x1p = cos_phi * dx2 + sin_phi * dy2;
        let y1p = -sin_phi * dx2 + cos_phi * dy2;
        // Corrección de radios demasiado chicos (F.6.6).
        let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
        if lambda > 1.0 {
            let scale = lambda.sqrt();
            rx *= scale;
            ry *= scale;
        }
        let rx2 = rx * rx;
        let ry2 = ry * ry;
        let x1p2 = x1p * x1p;
        let y1p2 = y1p * y1p;
        let denom = rx2 * y1p2 + ry2 * x1p2;
        let numer = (rx2 * ry2 - rx2 * y1p2 - ry2 * x1p2).max(0.0);
        let mut coef = if denom > 0.0 {
            (numer / denom).sqrt()
        } else {
            0.0
        };
        if large_arc == sweep {
            coef = -coef;
        }
        let cxp = coef * rx * y1p / ry;
        let cyp = -coef * ry * x1p / rx;
        let center = [
            cos_phi * cxp - sin_phi * cyp + (start[0] + end[0]) * 0.5,
            sin_phi * cxp + cos_phi * cyp + (start[1] + end[1]) * 0.5,
        ];
        let ux = (x1p - cxp) / rx;
        let uy = (y1p - cyp) / ry;
        let vx = (-x1p - cxp) / rx;
        let vy = (-y1p - cyp) / ry;
        let theta1 = angle_between(1.0, 0.0, ux, uy);
        let mut delta = angle_between(ux, uy, vx, vy);
        if !sweep && delta > 0.0 {
            delta -= TAU;
        } else if sweep && delta < 0.0 {
            delta += TAU;
        }
        let count = ((delta.abs() / (PI * 0.5)).ceil() as usize).max(1);
        let step = delta / count as f32;
        let radii = [rx, ry];
        let mut t = theta1;
        for _ in 0..count {
            let t2 = t + step;
            let p1 = ellipse_point(center, radii, sin_phi, cos_phi, t);
            let p2 = ellipse_point(center, radii, sin_phi, cos_phi, t2);
            let alpha = (4.0 / 3.0) * (step * 0.25).tan();
            let d1 = ellipse_derivative(radii, sin_phi, cos_phi, t);
            let d2 = ellipse_derivative(radii, sin_phi, cos_phi, t2);
            let path = std::mem::take(&mut self.path);
            self.path = path.cubic_to(
                p1[0] + alpha * d1[0],
                p1[1] + alpha * d1[1],
                p2[0] - alpha * d2[0],
                p2[1] - alpha * d2[1],
                p2[0],
                p2[1],
            );
            t = t2;
        }
    }

    fn push_line(&mut self, end: [f32; 2]) {
        let path = std::mem::take(&mut self.path);
        self.path = path.line_to(end[0], end[1]);
    }

    fn parse_flag(&mut self) -> Result<bool, OffsetPathParseError> {
        self.skip_separators();
        match self.input.get(self.position).copied() {
            Some(b'0') => {
                self.position += 1;
                Ok(false)
            }
            Some(b'1') => {
                self.position += 1;
                Ok(true)
            }
            _ => Err(OffsetPathParseError::new(
                self.position,
                "se esperaba 0 o 1 (flag de arco)",
            )),
        }
    }

    fn next_is_number(&mut self) -> bool {
        self.skip_separators();
        match self.input.get(self.position).copied() {
            Some(byte) => byte == b'+' || byte == b'-' || byte == b'.' || byte.is_ascii_digit(),
            None => false,
        }
    }

    fn parse_number(&mut self) -> Result<f32, OffsetPathParseError> {
        self.skip_separators();
        let start = self.position;
        let len = self.input.len();
        let mut index = start;
        if index < len && (self.input[index] == b'+' || self.input[index] == b'-') {
            index += 1;
        }
        let mut has_digits = false;
        while index < len && self.input[index].is_ascii_digit() {
            index += 1;
            has_digits = true;
        }
        if index < len && self.input[index] == b'.' {
            index += 1;
            while index < len && self.input[index].is_ascii_digit() {
                index += 1;
                has_digits = true;
            }
        }
        if !has_digits {
            return Err(OffsetPathParseError::new(start, "se esperaba un número"));
        }
        if index < len && (self.input[index] == b'e' || self.input[index] == b'E') {
            let mut exponent = index + 1;
            if exponent < len && (self.input[exponent] == b'+' || self.input[exponent] == b'-') {
                exponent += 1;
            }
            if exponent < len && self.input[exponent].is_ascii_digit() {
                index = exponent;
                while index < len && self.input[index].is_ascii_digit() {
                    index += 1;
                }
            }
        }
        let text = std::str::from_utf8(&self.input[start..index])
            .map_err(|_| OffsetPathParseError::new(start, "número inválido"))?;
        let value = text
            .parse::<f32>()
            .map_err(|_| OffsetPathParseError::new(start, "número inválido"))?;
        self.position = index;
        Ok(value)
    }

    fn resolve(&self, relative: bool, x: f32, y: f32) -> [f32; 2] {
        if relative {
            [self.current[0] + x, self.current[1] + y]
        } else {
            [x, y]
        }
    }

    fn clear_controls(&mut self) {
        self.last_cubic = None;
        self.last_quad = None;
    }

    fn skip_separators(&mut self) {
        while let Some(byte) = self.input.get(self.position).copied() {
            if byte == b',' || byte.is_ascii_whitespace() {
                self.position += 1;
            } else {
                break;
            }
        }
    }

    fn missing(&self, message: &str) -> OffsetPathParseError {
        OffsetPathParseError::new(self.position, message)
    }
}

fn ellipse_point(
    center: [f32; 2],
    radii: [f32; 2],
    sin_phi: f32,
    cos_phi: f32,
    t: f32,
) -> [f32; 2] {
    let (sin_t, cos_t) = t.sin_cos();
    let x = radii[0] * cos_t;
    let y = radii[1] * sin_t;
    [
        center[0] + cos_phi * x - sin_phi * y,
        center[1] + sin_phi * x + cos_phi * y,
    ]
}

fn ellipse_derivative(radii: [f32; 2], sin_phi: f32, cos_phi: f32, t: f32) -> [f32; 2] {
    let (sin_t, cos_t) = t.sin_cos();
    let x = -radii[0] * sin_t;
    let y = radii[1] * cos_t;
    [cos_phi * x - sin_phi * y, sin_phi * x + cos_phi * y]
}

fn angle_between(ux: f32, uy: f32, vx: f32, vy: f32) -> f32 {
    let dot = ux * vx + uy * vy;
    let cross = ux * vy - uy * vx;
    let len = (ux * ux + uy * uy).sqrt() * (vx * vx + vy * vy).sqrt();
    let angle = if len > 0.0 {
        (dot / len).clamp(-1.0, 1.0).acos()
    } else {
        0.0
    };
    if cross < 0.0 { -angle } else { angle }
}

fn distance(a: [f32; 2], b: [f32; 2]) -> f32 {
    ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt()
}

fn midpoint(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5]
}

fn distance_to_segment(point: [f32; 2], from: [f32; 2], to: [f32; 2]) -> f32 {
    let dx = to[0] - from[0];
    let dy = to[1] - from[1];
    let length_sq = dx * dx + dy * dy;
    if length_sq <= f32::EPSILON {
        return distance(point, from);
    }
    let t = (((point[0] - from[0]) * dx + (point[1] - from[1]) * dy) / length_sq).clamp(0.0, 1.0);
    distance(point, [from[0] + dx * t, from[1] + dy * t])
}

/// `offset-rotate` de CSS Motion Path.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum OffsetRotate {
    /// `auto`: la orientación sigue la tangente del camino.
    #[default]
    Auto,
    /// `auto <angle>`: tangente más un ángulo fijo (grados).
    AutoPlus(f32),
    /// `<angle>`: ángulo fijo (grados), ignora la tangente.
    Fixed(f32),
}

impl OffsetRotate {
    /// Ángulo fijo declarado en grados (`Auto` = 0).
    #[must_use]
    pub fn degrees(self) -> f32 {
        match self {
            Self::Auto => 0.0,
            Self::AutoPlus(degrees) | Self::Fixed(degrees) => degrees,
        }
    }
}

/// Eje de una línea de tiempo de scroll o vista.
///
/// `Block` es el eje de flujo (vertical en una columna, Y en el motor) e
/// `Inline` el eje perpendicular (horizontal en una columna, X).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollAxis {
    /// Eje de bloque (Y en la convención del motor).
    Block,
    /// Eje inline (X en la convención del motor).
    Inline,
}

impl ScrollAxis {
    /// Índice `0` = X, `1` = Y usado por los offsets del árbol.
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Block => 1,
            Self::Inline => 0,
        }
    }
}

/// Línea de tiempo que gobierna una animación.
///
/// `Document` reproduce el comportamiento temporal histórico (fases 1-3b).
/// `Scroll` y `View` convierten el progreso en la posición del scroller: el
/// tiempo (`duration_ms`) se ignora y la animación se reevalúa cuando cambia el
/// offset o el layout.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum AnimationTimeline {
    /// Línea de tiempo temporal (default).
    #[default]
    Document,
    /// `animation-timeline: scroll(source axis)`.
    Scroll {
        /// Scroller fuente.
        source: WidgetId,
        /// Eje del scroller.
        axis: ScrollAxis,
    },
    /// `animation-timeline: view(axis source?)`.
    View {
        /// Sujeto observado (el nodo animado).
        subject: WidgetId,
        /// Eje del scroller.
        axis: ScrollAxis,
        /// Scroller fuente; `None` = ancestro scroller más cercano.
        source: Option<WidgetId>,
    },
}

impl AnimationTimeline {
    /// ¿Es la línea de tiempo temporal histórica?
    #[must_use]
    pub fn is_document(&self) -> bool {
        matches!(self, Self::Document)
    }
}

/// Nombre de un rango de `view-timeline` (CSS `animation-range`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimationRangeName {
    /// El sujeto cubre el viewport (de entrar por el final a salir por el
    /// inicio).
    Cover,
    /// El sujeto está completamente contenido en el viewport.
    Contain,
    /// Desde el inicio de `cover` hasta el inicio de `contain`.
    Entry,
    /// Desde el final de `contain` hasta el final de `cover`.
    Exit,
}

/// Extremo de un [`AnimationRange`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnimationRangeEndpoint {
    /// Fracción `0..=1` del rango por defecto (`cover`).
    Percent(f32),
    /// Inicio (extremo `start`) o final (extremo `end`) del rango nombrado.
    Name(AnimationRangeName),
    /// Fracción `0..=1` DENTRO del rango nombrado.
    Named(AnimationRangeName, f32),
}

/// Rango activo de una animación con timeline de scroll/vista.
///
/// Para `Scroll` los nombres se resuelven como el rango completo `0..=max` y
/// los porcentajes operan sobre él. Para `View`, `Cover` es el rango por
/// defecto de CSS y `Contain`/`Entry`/`Exit` son sus subrangos.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnimationRange {
    /// Extremo inicial.
    pub start: AnimationRangeEndpoint,
    /// Extremo final.
    pub end: AnimationRangeEndpoint,
}

impl AnimationRange {
    /// Rango `cover` completo.
    #[must_use]
    pub const fn cover() -> Self {
        Self {
            start: AnimationRangeEndpoint::Name(AnimationRangeName::Cover),
            end: AnimationRangeEndpoint::Name(AnimationRangeName::Cover),
        }
    }

    /// Rango `contain` completo.
    #[must_use]
    pub const fn contain() -> Self {
        Self {
            start: AnimationRangeEndpoint::Name(AnimationRangeName::Contain),
            end: AnimationRangeEndpoint::Name(AnimationRangeName::Contain),
        }
    }

    /// Rango `entry` completo.
    #[must_use]
    pub const fn entry() -> Self {
        Self {
            start: AnimationRangeEndpoint::Name(AnimationRangeName::Entry),
            end: AnimationRangeEndpoint::Name(AnimationRangeName::Entry),
        }
    }

    /// Rango `exit` completo.
    #[must_use]
    pub const fn exit() -> Self {
        Self {
            start: AnimationRangeEndpoint::Name(AnimationRangeName::Exit),
            end: AnimationRangeEndpoint::Name(AnimationRangeName::Exit),
        }
    }

    /// Porcentajes `0..=1` sobre el rango por defecto (`cover`).
    #[must_use]
    pub const fn percent(start: f32, end: f32) -> Self {
        Self {
            start: AnimationRangeEndpoint::Percent(start),
            end: AnimationRangeEndpoint::Percent(end),
        }
    }

    /// Porcentajes `0..=1` DENTRO de `name`.
    #[must_use]
    pub const fn named(name: AnimationRangeName, start: f32, end: f32) -> Self {
        Self {
            start: AnimationRangeEndpoint::Named(name, start),
            end: AnimationRangeEndpoint::Named(name, end),
        }
    }
}

/// Resuelve un extremo de rango a un offset absoluto.
///
/// `bounds(name)` devuelve `[inicio, fin]` del rango nombrado en la misma
/// unidad que `cover` (offset de scroll). `is_start` decide qué extremo del
/// rango nombrado usa [`AnimationRangeEndpoint::Name`].
pub(crate) fn resolve_range_endpoint(
    endpoint: AnimationRangeEndpoint,
    is_start: bool,
    cover: [f32; 2],
    bounds: impl Fn(AnimationRangeName) -> [f32; 2],
) -> f32 {
    let lerp = |range: [f32; 2], fraction: f32| {
        let fraction = if fraction.is_finite() {
            fraction.clamp(0.0, 1.0)
        } else {
            0.0
        };
        range[0] + (range[1] - range[0]) * fraction
    };
    match endpoint {
        AnimationRangeEndpoint::Percent(fraction) => lerp(cover, fraction),
        AnimationRangeEndpoint::Name(name) => {
            let range = bounds(name);
            if is_start { range[0] } else { range[1] }
        }
        AnimationRangeEndpoint::Named(name, fraction) => lerp(bounds(name), fraction),
    }
}

/// Progreso `0..=1` de `offset` dentro de `[start, end]`.
pub(crate) fn range_progress(offset: f32, start: f32, end: f32) -> f32 {
    if !offset.is_finite() || !start.is_finite() || !end.is_finite() {
        return 0.0;
    }
    let span = end - start;
    if span > f32::EPSILON {
        ((offset - start) / span).clamp(0.0, 1.0)
    } else if offset >= end {
        1.0
    } else {
        0.0
    }
}

/// Posición de salto de `steps(...)` (equivalente CSS `start`/`end`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepPosition {
    /// `steps(n, start)` / `jump-start`: salta al primer valor de inmediato.
    Start,
    /// `steps(n, end)` / `jump-end`: mantiene el valor hasta el final del paso.
    End,
}

/// Parámetros de un resorte amortiguado (`Easing::Spring`).
///
/// El valor normalizado va de `0` a `1`; con amortiguación baja puede
/// sobrepasar `1` (overshoot). `initial_velocity` está en unidades de valor por
/// segundo (para un desplazamiento normalizado, `2.0` = dos recorridos por
/// segundo). Los parámetros se sanean: los no finitos usan el valor por
/// defecto y los extremos se acotan (`stiffness`/`mass` a `[1e-3, 1e5]`,
/// `damping` a `[0, 1e5]`); si la solución no queda finita, el muestreo degrada
/// a lineal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    /// Rigidez `k` (mayor = más rápido).
    pub stiffness: f32,
    /// Amortiguación `c` (mayor = menos rebote).
    pub damping: f32,
    /// Masa `m` (mayor = más lento).
    pub mass: f32,
    /// Velocidad inicial del valor normalizado, por segundo.
    pub initial_velocity: f32,
}

impl Spring {
    /// Construye un resorte con los cuatro parámetros físicos.
    #[must_use]
    pub const fn new(stiffness: f32, damping: f32, mass: f32, initial_velocity: f32) -> Self {
        Self {
            stiffness,
            damping,
            mass,
            initial_velocity,
        }
    }

    /// Preset suave: subamortiguado con poco rebote.
    #[must_use]
    pub const fn gentle() -> Self {
        Self::new(120.0, 14.0, 1.0, 0.0)
    }

    /// Preset con rebote visible (el clásico «wobbly»).
    #[must_use]
    pub const fn wobbly() -> Self {
        Self::new(180.0, 12.0, 1.0, 0.0)
    }

    /// Preset rápido y casi crítico.
    #[must_use]
    pub const fn stiff() -> Self {
        Self::new(300.0, 30.0, 1.0, 0.0)
    }

    /// Duración de asentamiento en ms: tiempo hasta que la envolvente de la
    /// oscilación queda por debajo de `0.1 %` del destino.
    ///
    /// Es la duración que usa [`Animation::spring_duration`] cuando no se fija
    /// una explícita. Un resorte sin amortiguación no converge: se devuelve el
    /// tope de `60_000 ms`.
    #[must_use]
    pub fn settle_duration_ms(self) -> f32 {
        let (omega0, zeta) = self.omega_and_zeta();
        let rate = if zeta < 1.0 {
            zeta * omega0
        } else if (zeta - 1.0).abs() <= 1e-4 {
            omega0
        } else {
            omega0 * (zeta - (zeta * zeta - 1.0).sqrt())
        };
        if !rate.is_finite() || rate <= 0.0 {
            return 60_000.0;
        }
        let seconds = (1.0_f32 / 0.001).ln() / rate;
        let millis = seconds * 1000.0;
        if millis.is_finite() {
            millis.clamp(1.0, 60_000.0)
        } else {
            60_000.0
        }
    }

    /// Evalúa el oscilador en `t` (`0..=1`), devolviendo el valor normalizado.
    ///
    /// El tiempo se escala por [`Self::settle_duration_ms`], así que `t = 1`
    /// coincide con el asentamiento y devuelve exactamente `1`. La salida
    /// puede salir de `0..=1` durante un overshoot.
    #[must_use]
    pub fn sample(self, t: f32) -> f32 {
        let t = if t.is_finite() {
            t.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if t <= 0.0 {
            return 0.0;
        }
        if t >= 1.0 {
            return 1.0;
        }
        let (omega0, zeta) = self.omega_and_zeta();
        let seconds = t * self.settle_duration_ms() / 1000.0;
        let v0 = if self.initial_velocity.is_finite() {
            self.initial_velocity
        } else {
            0.0
        };
        let value = if zeta < 1.0 - 1e-4 {
            let omega_d = omega0 * (1.0 - zeta * zeta).sqrt();
            let decay = (-zeta * omega0 * seconds).exp();
            let cosine = (omega_d * seconds).cos();
            let sine = (omega_d * seconds).sin();
            1.0 - decay * (cosine + ((zeta * omega0 - v0) / omega_d) * sine)
        } else if (zeta - 1.0).abs() <= 1e-4 {
            let decay = (-omega0 * seconds).exp();
            1.0 - (1.0 + (omega0 - v0) * seconds) * decay
        } else {
            let root = (zeta * zeta - 1.0).sqrt();
            let r1 = omega0 * (-zeta + root);
            let r2 = omega0 * (-zeta - root);
            let denominator = r1 - r2;
            let c1 = (v0 + r2) / denominator;
            let c2 = (-v0 - r1) / denominator;
            1.0 + c1 * (r1 * seconds).exp() + c2 * (r2 * seconds).exp()
        };
        // Un `initial_velocity` extremo (aun finito) puede desbordar la
        // solución analítica a ±inf/NaN; se degrada a lineal.
        if value.is_finite() { value } else { t }
    }
    fn omega_and_zeta(self) -> (f32, f32) {
        // Extremos FINITOS (p. ej. `f32::MAX`) desbordan `stiffness * mass` y
        // producen omega/zeta no finitos. Se acotan a rangos donde la solución
        // analítica se mantiene representable; el muestreo degrada a lineal si
        // aun así el resultado no es finito.
        let stiffness = if self.stiffness.is_finite() {
            self.stiffness.clamp(1e-3, 1e5)
        } else {
            1.0
        };
        let mass = if self.mass.is_finite() {
            self.mass.clamp(1e-3, 1e5)
        } else {
            1.0
        };
        let damping = if self.damping.is_finite() {
            self.damping.clamp(0.0, 1e5)
        } else {
            0.0
        };
        let omega0 = (stiffness / mass).sqrt();
        let zeta = damping / (2.0 * (stiffness * mass).sqrt());
        if omega0.is_finite() && zeta.is_finite() {
            (omega0, zeta)
        } else {
            (1.0, 1.0)
        }
    }
}

/// Duración de asentamiento de un [`Spring`], en ms.
///
/// Atajo libre de [`Spring::settle_duration_ms`].
#[must_use]
pub fn spring_settle_duration_ms(spring: Spring) -> f32 {
    spring.settle_duration_ms()
}

/// *Timing function* CSS (`animation-timing-function`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Easing {
    /// `linear`.
    Linear,
    /// `ease` = `cubic-bezier(0.25, 0.1, 0.25, 1)`.
    Ease,
    /// `ease-in` = `cubic-bezier(0.42, 0, 1, 1)`.
    EaseIn,
    /// `ease-out` = `cubic-bezier(0, 0, 0.58, 1)`.
    EaseOut,
    /// `ease-in-out` = `cubic-bezier(0.42, 0, 0.58, 1)`.
    EaseInOut,
    /// `cubic-bezier(x1, y1, x2, y2)` explícita.
    CubicBezier(f32, f32, f32, f32),
    /// `steps(n, start|end)`.
    Steps(u32, StepPosition),
    /// Resorte amortiguado (overshoot permitido).
    Spring(Spring),
}

impl Easing {
    /// Resorte amortiguado con masa `1` y velocidad inicial `0`.
    #[must_use]
    pub const fn spring(stiffness: f32, damping: f32) -> Self {
        Self::Spring(Spring::new(stiffness, damping, 1.0, 0.0))
    }

    /// Resorte con parámetros completos.
    #[must_use]
    pub const fn spring_with(spring: Spring) -> Self {
        Self::Spring(spring)
    }

    /// Evalúa la curva en `t` (se recorta a `0.0..=1.0`).
    ///
    /// Como en CSS, la curva se aplica a CADA intervalo entre keyframes, no al
    /// progreso global de la animación.
    #[must_use]
    pub fn sample(self, t: f32) -> f32 {
        let t = if t.is_finite() {
            t.clamp(0.0, 1.0)
        } else {
            0.0
        };
        match self {
            Self::Linear => t,
            Self::Ease => cubic_bezier(0.25, 0.1, 0.25, 1.0, t),
            Self::EaseIn => cubic_bezier(0.42, 0.0, 1.0, 1.0, t),
            Self::EaseOut => cubic_bezier(0.0, 0.0, 0.58, 1.0, t),
            Self::EaseInOut => cubic_bezier(0.42, 0.0, 0.58, 1.0, t),
            Self::CubicBezier(x1, y1, x2, y2) => cubic_bezier(x1, y1, x2, y2, t),
            Self::Steps(n, position) => {
                let n = n.max(1) as f32;
                let steps = (t * n).floor();
                let value = match position {
                    StepPosition::End => steps / n,
                    StepPosition::Start => (steps + 1.0) / n,
                };
                value.clamp(0.0, 1.0)
            }
            Self::Spring(spring) => spring.sample(t),
        }
    }
}

/// Resuelve `x` para una `cubic-bezier` CSS: Newton-Raphson + bisección de
/// respaldo. Los puntos de control `x` se recortan a `0.0..=1.0` como exige
/// CSS; los `y` pueden sobresalir (overshoot).
fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    let x1 = sanitize_unit(x1);
    let x2 = sanitize_unit(x2);
    let cx = 3.0 * x1;
    let bx = 3.0 * (x2 - x1) - cx;
    let ax = 1.0 - cx - bx;
    let cy = 3.0 * y1;
    let by = 3.0 * (y2 - y1) - cy;
    let ay = 1.0 - cy - by;

    let sample_x = |t: f32| ((ax * t + bx) * t + cx) * t;
    let sample_dx = |t: f32| (3.0 * ax * t + 2.0 * bx) * t + cx;
    let sample_y = |t: f32| ((ay * t + by) * t + cy) * t;

    let mut t = x;
    for _ in 0..8 {
        let error = sample_x(t) - x;
        if error.abs() < 1e-6 {
            return sample_y(t);
        }
        let derivative = sample_dx(t);
        if derivative.abs() < 1e-6 {
            break;
        }
        t -= error / derivative;
        if !t.is_finite() {
            break;
        }
        t = t.clamp(0.0, 1.0);
    }

    // Bisección: robusta si Newton no converge o la derivada es ~0.
    let mut low = 0.0_f32;
    let mut high = 1.0_f32;
    let probe = t.clamp(0.0, 1.0);
    if sample_x(probe) < x {
        low = probe;
    } else {
        high = probe;
    }
    for _ in 0..32 {
        let mid = (low + high) * 0.5;
        if sample_x(mid) < x {
            low = mid;
        } else {
            high = mid;
        }
    }
    sample_y((low + high) * 0.5)
}

fn sanitize_unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Recorta un canal de color a `0..=1` (los no finitos se sanean a `0`).
fn clamp_color_channel(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Política de interpolación del tono en [`ColorSpace::Oklch`] (CSS
/// `color-mix(... hue ...)`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HueInterpolation {
    /// Ruta más corta en el círculo cromático (default CSS).
    #[default]
    Shorter,
    /// Ruta más larga.
    Longer,
    /// Avance creciente (0 → 360).
    Increasing,
    /// Avance decreciente.
    Decreasing,
}

/// Espacio de interpolación de color (`color-interpolation` / `color-mix`).
///
/// [`ColorSpace::Srgb`] es el default histórico y conserva la interpolación
/// lineal canal a canal NO premultiplicada, así que la escena y los valores de
/// los tests previos quedan BIT A BIT iguales. Los demás espacios convierten,
/// premultiplican por alpha, interpolan y des-premultiplican, como CSS.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColorSpace {
    /// sRGB no premultiplicado (comportamiento histórico).
    #[default]
    Srgb,
    /// sRGB lineal (gamma decodificada), alpha premultiplicado.
    SrgbLinear,
    /// Oklab (fórmulas de Björn Ottosson), alpha premultiplicado.
    Oklab,
    /// Oklch con política de tono; chroma≈0 hace el tono *powerless*.
    Oklch {
        /// Política de interpolación del tono.
        hue: HueInterpolation,
    },
}

/// Valor animable. El color usa RGBA **sRGB** no premultiplicado
/// `0.0..=1.0`, el mismo formato de [`crate::tree::Paint::Solid`].
#[derive(Clone, Debug, PartialEq)]
pub enum AnimValue {
    /// Longitud en px lógicos.
    Px(f32),
    /// Número adimensional (factores de escala de `transform`).
    Number(f32),
    /// Color RGBA sRGB `0.0..=1.0`.
    Color([f32; 4]),
    /// Lista de `box-shadow` en orden CSS (la primera se pinta arriba).
    Shadows(Vec<BoxShadow>),
    /// Lista de filtros CSS (`filter`) en orden CSS.
    Filters(Vec<FilterFn>),
    /// `clip-path` (forma en coordenadas de la caja de borde del nodo).
    ClipPath(ClipPath),
}

impl AnimValue {
    /// Interpolación lineal por componente en [`ColorSpace::Srgb`] (el
    /// comportamiento histórico). `t` no se recorta a `0..=1` para permitir el
    /// *overshoot* de una `cubic-bezier` o un resorte; `Px` y `Number`
    /// extrapolan y los colores recortan cada canal a `0..=1` (el clamp de
    /// `opacity` lo hace `apply_animation_value`). Los valores no finitos se
    /// tratan como `0`.
    #[must_use]
    pub fn interpolate(self, other: Self, t: f32) -> Self {
        self.interpolate_in(other, t, ColorSpace::Srgb)
    }

    /// Igual que [`Self::interpolate`] pero eligiendo el espacio de color.
    ///
    /// En `Srgb` se conserva la interpolación directa no premultiplicada (bit a
    /// bit con las fases 1-5). En `SrgbLinear`, `Oklab` y `Oklch` se
    /// premultiplica por alpha, se interpola y se des-premultiplica, como CSS;
    /// el tono de `Oklch` no se premultiplica.
    #[must_use]
    pub fn interpolate_in(self, other: Self, t: f32, space: ColorSpace) -> Self {
        let t = if t.is_finite() { t } else { 0.0 };
        match (self, other) {
            (Self::Px(a), Self::Px(b)) => Self::Px(a + (b - a) * t),
            (Self::Number(a), Self::Number(b)) => Self::Number(a + (b - a) * t),
            (Self::Color(a), Self::Color(b)) => Self::Color(interpolate_color(a, b, t, space)),
            (Self::Shadows(a), Self::Shadows(b)) => {
                Self::Shadows(interpolate_shadow_lists(a, b, t, space))
            }
            (Self::Filters(a), Self::Filters(b)) => {
                Self::Filters(interpolate_filter_lists(a, b, t, space))
            }
            (Self::ClipPath(a), Self::ClipPath(b)) => {
                Self::ClipPath(interpolate_clip_paths(a, b, t))
            }
            (start, end) => {
                if t < 0.5 {
                    start
                } else {
                    end
                }
            }
        }
    }
}

/// Interpola dos colores RGBA sRGB según el espacio pedido.
fn interpolate_color(a: [f32; 4], b: [f32; 4], t: f32, space: ColorSpace) -> [f32; 4] {
    if matches!(space, ColorSpace::Srgb) {
        return [
            clamp_color_channel(a[0] + (b[0] - a[0]) * t),
            clamp_color_channel(a[1] + (b[1] - a[1]) * t),
            clamp_color_channel(a[2] + (b[2] - a[2]) * t),
            clamp_color_channel(a[3] + (b[3] - a[3]) * t),
        ];
    }
    let alpha = clamp_color_channel(a[3] + (b[3] - a[3]) * t);
    match space {
        ColorSpace::Srgb => unreachable!("la rama sRGB retorna antes"),
        ColorSpace::SrgbLinear => {
            let ca = linear_from_srgb(a);
            let cb = linear_from_srgb(b);
            let mut linear = [0.0_f32; 3];
            for (index, slot) in linear.iter_mut().enumerate() {
                let value = premultiplied_lerp(ca[index], a[3], cb[index], b[3], t);
                *slot = unpremultiply(value, alpha);
            }
            let rgb = srgb_from_linear(linear);
            [
                clamp_color_channel(rgb[0]),
                clamp_color_channel(rgb[1]),
                clamp_color_channel(rgb[2]),
                alpha,
            ]
        }
        ColorSpace::Oklab => {
            let ca = oklab_from_srgb(a);
            let cb = oklab_from_srgb(b);
            let mut lab = [0.0_f32; 3];
            for (index, slot) in lab.iter_mut().enumerate() {
                let value = premultiplied_lerp(ca[index], a[3], cb[index], b[3], t);
                *slot = unpremultiply(value, alpha);
            }
            let rgb = srgb_from_oklab(lab);
            [
                clamp_color_channel(rgb[0]),
                clamp_color_channel(rgb[1]),
                clamp_color_channel(rgb[2]),
                alpha,
            ]
        }
        ColorSpace::Oklch { hue } => {
            let mut ca = oklch_from_srgb(a);
            let mut cb = oklch_from_srgb(b);
            // CSS: un tono con chroma ≈ 0 es *powerless* y adopta el del otro
            // color. Si ambos son acromáticos, el tono no influye.
            let a_powerless = ca[1] <= OKLCH_CHROMA_EPSILON;
            let b_powerless = cb[1] <= OKLCH_CHROMA_EPSILON;
            match (a_powerless, b_powerless) {
                (true, true) => {
                    ca[2] = 0.0;
                    cb[2] = 0.0;
                }
                (true, false) => ca[2] = cb[2],
                (false, true) => cb[2] = ca[2],
                (false, false) => {}
            }
            let h = interpolate_hue(ca[2], cb[2], t, hue);
            let lightness = unpremultiply(premultiplied_lerp(ca[0], a[3], cb[0], b[3], t), alpha);
            let chroma = unpremultiply(premultiplied_lerp(ca[1], a[3], cb[1], b[3], t), alpha);
            let rgb = srgb_from_oklch([lightness, chroma.max(0.0), h]);
            [
                clamp_color_channel(rgb[0]),
                clamp_color_channel(rgb[1]),
                clamp_color_channel(rgb[2]),
                alpha,
            ]
        }
    }
}

/// Sombra transparente de relleno para igualar longitudes de lista: mismos
/// desplazamiento/blur/spread en 0 y el MISMO `inset` que su pareja.
fn transparent_shadow(inset: bool) -> BoxShadow {
    BoxShadow {
        offset: [0.0, 0.0],
        blur: 0.0,
        spread: 0.0,
        color: [0.0; 4],
        inset,
    }
}

/// Interpola dos sombras con el mismo `inset`.
fn interpolate_shadow(a: BoxShadow, b: BoxShadow, t: f32, space: ColorSpace) -> BoxShadow {
    BoxShadow {
        offset: [
            a.offset[0] + (b.offset[0] - a.offset[0]) * t,
            a.offset[1] + (b.offset[1] - a.offset[1]) * t,
        ],
        blur: a.blur + (b.blur - a.blur) * t,
        spread: a.spread + (b.spread - a.spread) * t,
        color: interpolate_color(a.color, b.color, t, space),
        inset: a.inset,
    }
}

/// Interpola listas `box-shadow` por pares. La lista corta se completa con
/// sombras transparentes en 0 con el mismo `inset`; un par con `inset`
/// distinto no es interpolable y salta en `t = 0.5` (CSS).
fn interpolate_shadow_lists(
    from: Vec<BoxShadow>,
    to: Vec<BoxShadow>,
    t: f32,
    space: ColorSpace,
) -> Vec<BoxShadow> {
    let len = from.len().max(to.len());
    let mut out = Vec::with_capacity(len);
    for index in 0..len {
        let start = from.get(index).copied();
        let end = to.get(index).copied();
        let (start, end) = match (start, end) {
            (Some(start), Some(end)) => (start, end),
            (Some(start), None) => (start, transparent_shadow(start.inset)),
            (None, Some(end)) => (transparent_shadow(end.inset), end),
            (None, None) => break,
        };
        if start.inset == end.inset {
            out.push(interpolate_shadow(start, end, t, space));
        } else if t < 0.5 {
            out.push(start);
        } else {
            out.push(end);
        }
    }
    out
}

/// Valor identidad de un filtro (el que no altera la imagen). Se usa para
/// completar la lista corta cuando una es prefijo de la otra (CSS).
fn identity_filter(filter: FilterFn) -> FilterFn {
    match filter {
        FilterFn::Blur(_) => FilterFn::Blur(0.0),
        FilterFn::Brightness(_) => FilterFn::Brightness(1.0),
        FilterFn::Contrast(_) => FilterFn::Contrast(1.0),
        FilterFn::Grayscale(_) => FilterFn::Grayscale(0.0),
        FilterFn::Saturate(_) => FilterFn::Saturate(1.0),
        FilterFn::HueRotate(_) => FilterFn::HueRotate(0.0),
        FilterFn::Invert(_) => FilterFn::Invert(0.0),
        FilterFn::Sepia(_) => FilterFn::Sepia(0.0),
        FilterFn::Opacity(_) => FilterFn::Opacity(1.0),
        FilterFn::DropShadow { .. } => FilterFn::DropShadow {
            offset: [0.0, 0.0],
            blur: 0.0,
            color: [0.0; 4],
        },
    }
}

/// ¿Dos filtros son de la MISMA función? (los valores pueden diferir).
fn same_filter_kind(a: FilterFn, b: FilterFn) -> bool {
    core::mem::discriminant(&a) == core::mem::discriminant(&b)
}

fn lerp_filter_value(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Interpola dos filtros de la MISMA función.
fn interpolate_filter(a: FilterFn, b: FilterFn, t: f32, space: ColorSpace) -> FilterFn {
    match (a, b) {
        (FilterFn::Blur(x), FilterFn::Blur(y)) => FilterFn::Blur(lerp_filter_value(x, y, t)),
        (FilterFn::Brightness(x), FilterFn::Brightness(y)) => {
            FilterFn::Brightness(lerp_filter_value(x, y, t))
        }
        (FilterFn::Contrast(x), FilterFn::Contrast(y)) => {
            FilterFn::Contrast(lerp_filter_value(x, y, t))
        }
        (FilterFn::Grayscale(x), FilterFn::Grayscale(y)) => {
            FilterFn::Grayscale(lerp_filter_value(x, y, t))
        }
        (FilterFn::Saturate(x), FilterFn::Saturate(y)) => {
            FilterFn::Saturate(lerp_filter_value(x, y, t))
        }
        (FilterFn::HueRotate(x), FilterFn::HueRotate(y)) => {
            FilterFn::HueRotate(lerp_filter_value(x, y, t))
        }
        (FilterFn::Invert(x), FilterFn::Invert(y)) => FilterFn::Invert(lerp_filter_value(x, y, t)),
        (FilterFn::Sepia(x), FilterFn::Sepia(y)) => FilterFn::Sepia(lerp_filter_value(x, y, t)),
        (FilterFn::Opacity(x), FilterFn::Opacity(y)) => {
            FilterFn::Opacity(lerp_filter_value(x, y, t))
        }
        (
            FilterFn::DropShadow {
                offset: ao,
                blur: ab,
                color: ac,
            },
            FilterFn::DropShadow {
                offset: bo,
                blur: bb,
                color: bc,
            },
        ) => FilterFn::DropShadow {
            offset: [
                lerp_filter_value(ao[0], bo[0], t),
                lerp_filter_value(ao[1], bo[1], t),
            ],
            blur: lerp_filter_value(ab, bb, t),
            color: interpolate_color(ac, bc, t, space),
        },
        // Mismo discriminante garantizado por el llamador; por si acaso, salto
        // discreto en t = 0.5 (CSS).
        (start, end) => {
            if t < 0.5 {
                start
            } else {
                end
            }
        }
    }
}

/// ¿`shorter` coincide función a función con el prefijo de `longer`?
fn filter_list_is_prefix(shorter: &[FilterFn], longer: &[FilterFn]) -> bool {
    shorter.len() <= longer.len()
        && shorter
            .iter()
            .zip(longer)
            .all(|(a, b)| same_filter_kind(*a, *b))
}

/// Interpola listas de filtros CSS.
///
/// Si una lista es PREFIJO de la otra (mismo orden de funciones), se completa
/// la corta con valores identidad y se interpola por pares. Si no son
/// compatibles, salta discreto en `t = 0.5`.
fn interpolate_filter_lists(
    from: Vec<FilterFn>,
    to: Vec<FilterFn>,
    t: f32,
    space: ColorSpace,
) -> Vec<FilterFn> {
    if from.is_empty() && to.is_empty() {
        return Vec::new();
    }
    let (from, to, len) = if filter_list_is_prefix(&from, &to) {
        let len = to.len();
        let mut filled = from;
        while filled.len() < len {
            filled.push(identity_filter(to[filled.len()]));
        }
        (filled, to, len)
    } else if filter_list_is_prefix(&to, &from) {
        let len = from.len();
        let mut filled = to;
        while filled.len() < len {
            filled.push(identity_filter(from[filled.len()]));
        }
        (from, filled, len)
    } else {
        return if t < 0.5 { from } else { to };
    };
    (0..len)
        .map(|index| interpolate_filter(from[index], to[index], t, space))
        .collect()
}

/// Interpola dos formas de `clip-path` (reglas CSS).
///
/// Misma variante → interpola sus parámetros; un polígono solo interpola punto
/// a punto si AMBOS tienen la misma cantidad de vértices. Formas distintas (o
/// polígonos con distinto número de vértices) cambian de forma discreta en
/// `t = 0.5`.
fn interpolate_clip_paths(from: ClipPath, to: ClipPath, t: f32) -> ClipPath {
    let lerp = lerp_filter_value;
    match (from, to) {
        (
            ClipPath::Inset {
                insets: a_insets,
                radius: a_radius,
            },
            ClipPath::Inset {
                insets: b_insets,
                radius: b_radius,
            },
        ) => ClipPath::Inset {
            insets: [
                lerp(a_insets[0], b_insets[0], t),
                lerp(a_insets[1], b_insets[1], t),
                lerp(a_insets[2], b_insets[2], t),
                lerp(a_insets[3], b_insets[3], t),
            ],
            radius: lerp(a_radius, b_radius, t),
        },
        (
            ClipPath::Circle {
                radius: a_radius,
                center: a_center,
            },
            ClipPath::Circle {
                radius: b_radius,
                center: b_center,
            },
        ) => ClipPath::Circle {
            radius: lerp(a_radius, b_radius, t),
            center: [
                lerp(a_center[0], b_center[0], t),
                lerp(a_center[1], b_center[1], t),
            ],
        },
        (
            ClipPath::Ellipse {
                radii: a_radii,
                center: a_center,
            },
            ClipPath::Ellipse {
                radii: b_radii,
                center: b_center,
            },
        ) => ClipPath::Ellipse {
            radii: [
                lerp(a_radii[0], b_radii[0], t),
                lerp(a_radii[1], b_radii[1], t),
            ],
            center: [
                lerp(a_center[0], b_center[0], t),
                lerp(a_center[1], b_center[1], t),
            ],
        },
        (ClipPath::Polygon(a), ClipPath::Polygon(b)) if a.len() == b.len() => ClipPath::Polygon(
            a.into_iter()
                .zip(b)
                .map(|(a, b)| [lerp(a[0], b[0], t), lerp(a[1], b[1], t)])
                .collect(),
        ),
        (a, b) => {
            if t < 0.5 {
                a
            } else {
                b
            }
        }
    }
}

/// Chroma por debajo del cual el tono Oklch es *powerless*.
const OKLCH_CHROMA_EPSILON: f32 = 1.0e-6;

fn premultiplied_lerp(a: f32, alpha_a: f32, b: f32, alpha_b: f32, t: f32) -> f32 {
    let from = a * alpha_a;
    from + (b * alpha_b - from) * t
}

fn unpremultiply(value: f32, alpha: f32) -> f32 {
    if alpha.abs() > 1.0e-6 {
        value / alpha
    } else {
        0.0
    }
}

fn srgb_channel_to_linear(channel: f32) -> f32 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_channel_to_srgb(channel: f32) -> f32 {
    if channel <= 0.003_130_8 {
        12.92 * channel
    } else {
        1.055 * channel.powf(1.0 / 2.4) - 0.055
    }
}

fn linear_from_srgb(rgba: [f32; 4]) -> [f32; 3] {
    [
        srgb_channel_to_linear(rgba[0]),
        srgb_channel_to_linear(rgba[1]),
        srgb_channel_to_linear(rgba[2]),
    ]
}

fn srgb_from_linear(linear: [f32; 3]) -> [f32; 3] {
    [
        linear_channel_to_srgb(linear[0]),
        linear_channel_to_srgb(linear[1]),
        linear_channel_to_srgb(linear[2]),
    ]
}

/// sRGB → Oklab (matrices de Björn Ottosson, sobre sRGB lineal).
fn oklab_from_srgb(rgba: [f32; 4]) -> [f32; 3] {
    let [r, g, b] = linear_from_srgb(rgba);
    let l = 0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b;
    let m = 0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b;
    let s = 0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b;
    let l_ = l.cbrt();
    let m_ = m.cbrt();
    let s_ = s.cbrt();
    [
        0.210_454_26 * l_ + 0.793_617_8 * m_ - 0.004_072_047 * s_,
        1.977_998_5 * l_ - 2.428_592_2 * m_ + 0.450_593_7 * s_,
        0.025_904_037 * l_ + 0.782_771_77 * m_ - 0.808_675_77 * s_,
    ]
}

/// Oklab → sRGB (matrices inversas de Björn Ottosson).
fn srgb_from_oklab(lab: [f32; 3]) -> [f32; 3] {
    let [lightness, a, b] = lab;
    let l_ = lightness + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = lightness - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = lightness - 0.089_484_18 * a - 1.291_485_5 * b;
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    let linear = [
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s,
        -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    ];
    srgb_from_linear(linear)
}

fn oklch_from_srgb(rgba: [f32; 4]) -> [f32; 3] {
    let [lightness, a, b] = oklab_from_srgb(rgba);
    let chroma = a.hypot(b);
    let hue = if chroma <= OKLCH_CHROMA_EPSILON {
        0.0
    } else {
        b.atan2(a).to_degrees().rem_euclid(360.0)
    };
    [lightness, chroma, hue]
}

fn srgb_from_oklch(lch: [f32; 3]) -> [f32; 3] {
    let [lightness, chroma, hue] = lch;
    let radians = hue.to_radians();
    let a = chroma * radians.cos();
    let b = chroma * radians.sin();
    srgb_from_oklab([lightness, a, b])
}

/// Interpola dos tonos (grados) según la política CSS.
fn interpolate_hue(h1: f32, h2: f32, t: f32, hue: HueInterpolation) -> f32 {
    let shorter = {
        let delta = (h2 - h1).rem_euclid(360.0);
        if delta > 180.0 { delta - 360.0 } else { delta }
    };
    let delta = match hue {
        HueInterpolation::Shorter => shorter,
        HueInterpolation::Longer => {
            if shorter > 0.0 {
                shorter - 360.0
            } else if shorter < 0.0 {
                shorter + 360.0
            } else {
                360.0
            }
        }
        HueInterpolation::Increasing => (h2 - h1).rem_euclid(360.0),
        HueInterpolation::Decreasing => -(h1 - h2).rem_euclid(360.0),
    };
    h1 + delta * t
}

impl From<f32> for AnimValue {
    fn from(value: f32) -> Self {
        Self::Px(value)
    }
}

impl From<[f32; 4]> for AnimValue {
    fn from(value: [f32; 4]) -> Self {
        Self::Color(value)
    }
}

impl From<Vec<FilterFn>> for AnimValue {
    fn from(value: Vec<FilterFn>) -> Self {
        Self::Filters(value)
    }
}

impl From<ClipPath> for AnimValue {
    fn from(value: ClipPath) -> Self {
        Self::ClipPath(value)
    }
}

/// Propiedad animable. El enum es `#[non_exhaustive]`: las fases posteriores
/// añadirán `rotate`, etc. sin romper a los consumidores. La fase 3a ya expone
/// radio, padding/margin, `transform` 2D (translate/scale) y `opacity`.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AnimProp {
    /// `width` (px lógicos).
    Width,
    /// `height` (px lógicos).
    Height,
    /// `border-radius` (px lógicos; solo paint).
    Radius,
    /// `padding-top` (px lógicos; re-layout).
    PaddingTop,
    /// `padding-right` (px lógicos; re-layout).
    PaddingRight,
    /// `padding-bottom` (px lógicos; re-layout).
    PaddingBottom,
    /// `padding-left` (px lógicos; re-layout).
    PaddingLeft,
    /// `margin-top` (px lógicos; re-layout).
    MarginTop,
    /// `margin-right` (px lógicos; re-layout).
    MarginRight,
    /// `margin-bottom` (px lógicos; re-layout).
    MarginBottom,
    /// `margin-left` (px lógicos; re-layout).
    MarginLeft,
    /// Componente X de `translate` (px lógicos; solo paint).
    TranslateX,
    /// Componente Y de `translate` (px lógicos; solo paint).
    TranslateY,
    /// Componente X de `scale` (adimensional; solo paint).
    ScaleX,
    /// Componente Y de `scale` (adimensional; solo paint).
    ScaleY,
    /// `rotate` en grados (sentido CSS; solo paint). Los nodos con rotación
    /// no nula se emiten como capa de transformación para aplicar la matriz
    /// completa en el compositor.
    Rotate,
    /// `skewX` en grados (adimensional; solo paint). Un skew no nulo deja de
    /// ser axis-aligned y promueve el nodo a capa de transformación.
    SkewX,
    /// `skewY` en grados (adimensional; solo paint).
    SkewY,
    /// `rotateX` en grados (sentido CSS; solo paint). Una rotación X/Y no nula
    /// promueve el nodo a capa 3D con homografía.
    RotateX,
    /// `rotateY` en grados (sentido CSS; solo paint).
    RotateY,
    /// `translateZ` en px lógicos (solo paint; componente 3D).
    TranslateZ,
    /// `scaleZ` (adimensional; solo paint). Sin efecto visible con
    /// `transform-style: flat`, pero se guarda y participa de la matriz 3D.
    ScaleZ,
    /// `perspective` del nodo como propiedad que afecta a sus hijos (px).
    Perspective,
    /// `perspective()` dentro del transform del propio nodo (px). La propiedad
    /// es opcional: sin valor base no se anima.
    PerspectiveFn,
    /// `opacity` de grupo (`0.0..=1.0`, adimensional; solo paint). El valor
    /// aplicado se recorta a `0..=1`; `< 1` compone el subárbol en una capa
    /// offscreen y `0` lo oculta sin alterar el hit-test.
    Opacity,
    /// Color de fondo del nodo (solo representable si el paint es `Solid`/`None`).
    Background,
    /// Color del borde.
    BorderColor,
    /// Color del texto (reconstruye `Paint::Text` conservando el contenido).
    TextColor,
    /// Tamaño de fuente de `Paint::Text` (px lógicos; RE-LAYOUT: re-shapea).
    FontSize,
    /// Espaciado extra por glifo de un nodo de texto (px lógicos; RE-LAYOUT).
    LetterSpacing,
    /// `box-shadow` (lista en orden CSS; solo paint).
    BoxShadow,
    /// `filter` (lista de filtros CSS en orden; solo paint).
    Filter,
    /// `clip-path` (forma relativa a la caja de borde; solo paint). Una forma
    /// presente fuerza una capa de composición.
    ClipPath,
    /// `offset-distance` como fracción del camino (`Number`; solo paint).
    /// Admite cualquier valor finito: el muestreo hace *wrap* en caminos
    /// cerrados y satura en abiertos. Requiere un `offset-path` en el nodo.
    OffsetDistance,
    /// `offset-rotate` en grados (`Number`; solo paint). El ángulo se suma a la
    /// tangente si la variante vigente es `auto`/`auto <angle>` y la ignora si
    /// es `<angle>` fijo.
    OffsetRotate,
}

/// Estado de la línea de tiempo de una animación para un instante dado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimationPhase {
    /// Antes del inicio activo (retardo positivo pendiente).
    Before,
    /// Dentro de la duración activa.
    Active,
    /// Después de agotar todas las iteraciones.
    After,
}

/// Número de iteraciones CSS. `Count` admite valores fraccionarios.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Iterations {
    /// Número finito de iteraciones (se recorta a `>= 0`).
    Count(f32),
    /// `infinite`.
    Infinite,
}

/// Dirección de reproducción (`animation-direction`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// `normal`.
    Normal,
    /// `reverse`.
    Reverse,
    /// `alternate`.
    Alternate,
    /// `alternate-reverse`.
    AlternateReverse,
}

/// Modo de composición cuando varias animaciones afectan la misma propiedad
/// del mismo nodo (`animation-composition`).
///
/// * [`Self::Replace`] (default histórico): la animación nueva reemplaza a las
///   anteriores en esa propiedad.
/// * [`Self::Add`] y [`Self::Accumulate`]: las animaciones conviven y se
///   componen en orden de creación sobre el valor subyacente. En este motor
///   `Px`/`Number` suman y `Color` suma por canal con clamp; `ScaleX`/`ScaleY`
///   multiplican en ambos modos (los transforms escalares translate/rotate/
///   skew suman). `Add` y `Accumulate` se comportan igual para estas
///   propiedades.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CompositeOperation {
    /// `replace`: último gana (default).
    #[default]
    Replace,
    /// `add`: el efecto se suma al valor subyacente.
    Add,
    /// `accumulate`: acumula sobre el subyacente (misma regla que `add` aquí).
    Accumulate,
}

/// Modo de relleno (`animation-fill-mode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillMode {
    /// `none`: fuera de la fase activa no aplica valores.
    None,
    /// `forwards`: conserva el último valor al terminar.
    Forwards,
    /// `backwards`: aplica el primer valor durante el retardo.
    Backwards,
    /// `both`.
    Both,
}

/// Constructor de un keyframe. Los métodos consumen y devuelven `Self` para
/// permitir el encadenado `|k| k.width(100.0).background(color)`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KeyframeBuilder {
    properties: Vec<(AnimProp, AnimValue)>,
    easing: Option<Easing>,
}

impl KeyframeBuilder {
    /// Constructor vacío (equivale a [`Default`]).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Añade/reemplaza `width` en este keyframe.
    #[must_use]
    pub fn width(mut self, value: impl Into<AnimValue>) -> Self {
        self.set(AnimProp::Width, value.into());
        self
    }

    /// Añade/reemplaza `height` en este keyframe.
    #[must_use]
    pub fn height(mut self, value: impl Into<AnimValue>) -> Self {
        self.set(AnimProp::Height, value.into());
        self
    }

    /// Añade/reemplaza el color de fondo en este keyframe.
    #[must_use]
    pub fn background(mut self, value: impl Into<AnimValue>) -> Self {
        self.set(AnimProp::Background, value.into());
        self
    }

    /// Añade/reemplaza el color del borde en este keyframe.
    #[must_use]
    pub fn border_color(mut self, value: impl Into<AnimValue>) -> Self {
        self.set(AnimProp::BorderColor, value.into());
        self
    }

    /// Añade/reemplaza el color del texto en este keyframe.
    #[must_use]
    pub fn text_color(mut self, value: impl Into<AnimValue>) -> Self {
        self.set(AnimProp::TextColor, value.into());
        self
    }

    /// Añade/reemplaza `border-radius` (px) en este keyframe.
    #[must_use]
    pub fn radius(mut self, value: impl Into<AnimValue>) -> Self {
        self.set(AnimProp::Radius, value.into());
        self
    }

    /// Añade/reemplaza los CUATRO lados de `padding` (px) en este keyframe.
    #[must_use]
    pub fn padding(mut self, value: impl Into<AnimValue>) -> Self {
        let value = value.into();
        self.set(AnimProp::PaddingTop, value.clone());
        self.set(AnimProp::PaddingRight, value.clone());
        self.set(AnimProp::PaddingBottom, value.clone());
        self.set(AnimProp::PaddingLeft, value);
        self
    }

    /// Añade/reemplaza `padding` horizontal (izquierda y derecha) en px.
    #[must_use]
    pub fn padding_x(mut self, value: impl Into<AnimValue>) -> Self {
        let value = value.into();
        self.set(AnimProp::PaddingLeft, value.clone());
        self.set(AnimProp::PaddingRight, value);
        self
    }

    /// Añade/reemplaza `padding` vertical (arriba y abajo) en px.
    #[must_use]
    pub fn padding_y(mut self, value: impl Into<AnimValue>) -> Self {
        let value = value.into();
        self.set(AnimProp::PaddingTop, value.clone());
        self.set(AnimProp::PaddingBottom, value);
        self
    }

    /// Añade/reemplaza los CUATRO lados de `margin` (px) en este keyframe.
    #[must_use]
    pub fn margin(mut self, value: impl Into<AnimValue>) -> Self {
        let value = value.into();
        self.set(AnimProp::MarginTop, value.clone());
        self.set(AnimProp::MarginRight, value.clone());
        self.set(AnimProp::MarginBottom, value.clone());
        self.set(AnimProp::MarginLeft, value);
        self
    }

    /// Añade/reemplaza `margin` horizontal (izquierda y derecha) en px.
    #[must_use]
    pub fn margin_x(mut self, value: impl Into<AnimValue>) -> Self {
        let value = value.into();
        self.set(AnimProp::MarginLeft, value.clone());
        self.set(AnimProp::MarginRight, value);
        self
    }

    /// Añade/reemplaza `margin` vertical (arriba y abajo) en px.
    #[must_use]
    pub fn margin_y(mut self, value: impl Into<AnimValue>) -> Self {
        let value = value.into();
        self.set(AnimProp::MarginTop, value.clone());
        self.set(AnimProp::MarginBottom, value);
        self
    }

    /// Añade/reemplaza `translate(x, y)` en px.
    #[must_use]
    pub fn translate(mut self, x: f32, y: f32) -> Self {
        self.set(AnimProp::TranslateX, AnimValue::Px(x));
        self.set(AnimProp::TranslateY, AnimValue::Px(y));
        self
    }

    /// Añade/reemplaza la componente X de `translate` en px.
    #[must_use]
    pub fn translate_x(mut self, x: f32) -> Self {
        self.set(AnimProp::TranslateX, AnimValue::Px(x));
        self
    }

    /// Añade/reemplaza la componente Y de `translate` en px.
    #[must_use]
    pub fn translate_y(mut self, y: f32) -> Self {
        self.set(AnimProp::TranslateY, AnimValue::Px(y));
        self
    }

    /// Añade/reemplaza `scale` uniforme (ambos ejes).
    #[must_use]
    pub fn scale(mut self, value: f32) -> Self {
        self.set(AnimProp::ScaleX, AnimValue::Number(value));
        self.set(AnimProp::ScaleY, AnimValue::Number(value));
        self
    }

    /// Añade/reemplaza `scale(sx, sy)` no uniforme.
    #[must_use]
    pub fn scale_xy(mut self, sx: f32, sy: f32) -> Self {
        self.set(AnimProp::ScaleX, AnimValue::Number(sx));
        self.set(AnimProp::ScaleY, AnimValue::Number(sy));
        self
    }

    /// Añade/reemplaza `rotate` en grados (sentido CSS).
    #[must_use]
    pub fn rotate(mut self, degrees: f32) -> Self {
        self.set(AnimProp::Rotate, AnimValue::Number(degrees));
        self
    }

    /// Añade/reemplaza `rotateX` en grados (3D).
    #[must_use]
    pub fn rotate_x(mut self, degrees: f32) -> Self {
        self.set(AnimProp::RotateX, AnimValue::Number(degrees));
        self
    }

    /// Añade/reemplaza `rotateY` en grados (3D).
    #[must_use]
    pub fn rotate_y(mut self, degrees: f32) -> Self {
        self.set(AnimProp::RotateY, AnimValue::Number(degrees));
        self
    }

    /// Añade/reemplaza `offset-distance` como fracción finita del camino
    /// (wrap en cerrado, saturación en abierto).
    #[must_use]
    pub fn offset_distance(mut self, fraction: f32) -> Self {
        self.set(AnimProp::OffsetDistance, AnimValue::Number(fraction));
        self
    }

    /// Añade/reemplaza el ángulo de `offset-rotate` en grados. La variante
    /// vigente del nodo se conserva (`Auto`/`AutoPlus` siguen la tangente,
    /// `Fixed` la ignora).
    #[must_use]
    pub fn offset_rotate_deg(mut self, degrees: f32) -> Self {
        self.set(AnimProp::OffsetRotate, AnimValue::Number(degrees));
        self
    }

    /// Añade/reemplaza `translateZ` en px (3D).
    #[must_use]
    pub fn translate_z(mut self, px: f32) -> Self {
        self.set(AnimProp::TranslateZ, AnimValue::Px(px));
        self
    }

    /// Añade/reemplaza `scaleZ` (3D; sin efecto visible con
    /// `transform-style: flat`, pero participa de la matriz).
    #[must_use]
    pub fn scale_z(mut self, value: f32) -> Self {
        self.set(AnimProp::ScaleZ, AnimValue::Number(value));
        self
    }

    /// Añade/reemplaza la propiedad `perspective` (px) que afecta a los hijos.
    #[must_use]
    pub fn perspective(mut self, px: f32) -> Self {
        self.set(AnimProp::Perspective, AnimValue::Px(px));
        self
    }

    /// Añade/reemplaza `perspective()` DENTRO del transform del nodo (px).
    #[must_use]
    pub fn perspective_fn(mut self, px: f32) -> Self {
        self.set(AnimProp::PerspectiveFn, AnimValue::Px(px));
        self
    }

    /// Añade/reemplaza `opacity` (adimensional; se recorta a `0..=1` al
    /// aplicarla).
    #[must_use]
    pub fn opacity(mut self, value: f32) -> Self {
        self.set(AnimProp::Opacity, AnimValue::Number(value));
        self
    }

    /// Añade/reemplaza `skew(skew_x, skew_y)` en grados.
    #[must_use]
    pub fn skew(mut self, skew_x: f32, skew_y: f32) -> Self {
        self.set(AnimProp::SkewX, AnimValue::Number(skew_x));
        self.set(AnimProp::SkewY, AnimValue::Number(skew_y));
        self
    }

    /// Añade/reemplaza `skewX` en grados.
    #[must_use]
    pub fn skew_x(mut self, degrees: f32) -> Self {
        self.set(AnimProp::SkewX, AnimValue::Number(degrees));
        self
    }

    /// Añade/reemplaza `skewY` en grados.
    #[must_use]
    pub fn skew_y(mut self, degrees: f32) -> Self {
        self.set(AnimProp::SkewY, AnimValue::Number(degrees));
        self
    }

    /// Añade/reemplaza el tamaño de fuente (px) de un `Paint::Text`.
    #[must_use]
    pub fn font_size(mut self, px: f32) -> Self {
        self.set(AnimProp::FontSize, AnimValue::Px(px));
        self
    }

    /// Añade/reemplaza el espaciado extra por glifo (px).
    #[must_use]
    pub fn letter_spacing(mut self, px: f32) -> Self {
        self.set(AnimProp::LetterSpacing, AnimValue::Px(px));
        self
    }

    /// Fija `box-shadow` (lista en orden CSS) en este keyframe.
    #[must_use]
    pub fn box_shadow(mut self, shadows: Vec<BoxShadow>) -> Self {
        self.set(AnimProp::BoxShadow, AnimValue::Shadows(shadows));
        self
    }

    /// Fija `filter` (lista en orden CSS) en este keyframe.
    #[must_use]
    pub fn filter(mut self, filters: Vec<FilterFn>) -> Self {
        self.set(AnimProp::Filter, AnimValue::Filters(filters));
        self
    }

    /// Fija `clip-path` en este keyframe.
    #[must_use]
    pub fn clip_path(mut self, path: impl Into<AnimValue>) -> Self {
        self.set(AnimProp::ClipPath, path.into());
        self
    }

    /// Fija el *timing function* del intervalo que EMPIEZA en este keyframe
    /// (semántica CSS `animation-timing-function` dentro de un keyframe).
    #[must_use]
    pub fn easing(mut self, easing: Easing) -> Self {
        self.easing = Some(easing);
        self
    }

    fn set(&mut self, prop: AnimProp, value: AnimValue) {
        if let Some(slot) = self.properties.iter_mut().find(|(p, _)| *p == prop) {
            slot.1 = value;
        } else {
            self.properties.push((prop, value));
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Keyframe {
    offset: f32,
    properties: Vec<(AnimProp, AnimValue)>,
    easing: Option<Easing>,
}

/// Lista de keyframes CSS. Se construye con
/// [`Keyframes::new`]`().at(offsets...)`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Keyframes {
    frames: Vec<Keyframe>,
}

impl Keyframes {
    /// Lista vacía.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Añade un keyframe en `offset` (`0.0..=1.0`, se recorta) usando el
    /// builder recibido. Varias llamadas al MISMO offset se fusionan (las
    /// propiedades posteriores reemplazan a las anteriores, como en CSS).
    #[must_use]
    pub fn at(
        mut self,
        offset: f32,
        build: impl FnOnce(KeyframeBuilder) -> KeyframeBuilder,
    ) -> Self {
        let offset = sanitize_offset(offset);
        let builder = build(KeyframeBuilder::new());
        if let Some(existing) = self.frames.iter_mut().find(|frame| frame.offset == offset) {
            for (prop, value) in builder.properties {
                if let Some(slot) = existing.properties.iter_mut().find(|(p, _)| *p == prop) {
                    slot.1 = value;
                } else {
                    existing.properties.push((prop, value));
                }
            }
            if builder.easing.is_some() {
                existing.easing = builder.easing;
            }
        } else {
            self.frames.push(Keyframe {
                offset,
                properties: builder.properties,
                easing: builder.easing,
            });
        }
        self
    }

    /// Propiedades distintas que la lista toca, en orden de aparición.
    #[must_use]
    pub fn animated_props(&self) -> Vec<AnimProp> {
        let mut props = Vec::new();
        for frame in &self.frames {
            for (prop, _) in &frame.properties {
                if !props.contains(prop) {
                    props.push(*prop);
                }
            }
        }
        props
    }

    fn set_property(&mut self, offset: f32, prop: AnimProp, value: AnimValue) {
        let offset = sanitize_offset(offset);
        if let Some(existing) = self.frames.iter_mut().find(|frame| frame.offset == offset) {
            if let Some(slot) = existing.properties.iter_mut().find(|(p, _)| *p == prop) {
                slot.1 = value;
            } else {
                existing.properties.push((prop, value));
            }
        } else {
            self.frames.push(Keyframe {
                offset,
                properties: vec![(prop, value)],
                easing: None,
            });
        }
    }
}

fn sanitize_offset(offset: f32) -> f32 {
    if offset.is_finite() {
        offset.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn sanitize_duration(duration_ms: f32) -> f32 {
    if duration_ms.is_finite() {
        duration_ms.max(0.0)
    } else {
        0.0
    }
}

fn sanitize_delay(delay_ms: f32) -> f32 {
    if delay_ms.is_finite() { delay_ms } else { 0.0 }
}

/// Animación CSS completa (keyframes + parámetros de reproducción).
#[derive(Clone, Debug, PartialEq)]
pub struct Animation {
    keyframes: Keyframes,
    duration: f32,
    delay: f32,
    easing: Easing,
    iterations: Iterations,
    direction: Direction,
    fill_mode: FillMode,
    timeline: AnimationTimeline,
    range: Option<AnimationRange>,
    essential: bool,
    color_space: ColorSpace,
    composition: CompositeOperation,
}

impl Animation {
    /// Crea una animación con `keyframes` y duración en milisegundos.
    #[must_use]
    pub fn keyframes(keyframes: Keyframes, duration_ms: f32) -> Self {
        Self {
            keyframes,
            duration: sanitize_duration(duration_ms),
            delay: 0.0,
            easing: Easing::Ease,
            iterations: Iterations::Count(1.0),
            direction: Direction::Normal,
            fill_mode: FillMode::None,
            timeline: AnimationTimeline::Document,
            range: None,
            essential: false,
            color_space: ColorSpace::Srgb,
            composition: CompositeOperation::Replace,
        }
    }

    /// Atajo de una sola transición: `Animation::to(ms).width(300.0)` equivale a
    /// un keyframe `100%` con `0%` implícito en el valor actual del nodo.
    #[must_use]
    pub fn to(duration_ms: f32) -> Self {
        Self::keyframes(Keyframes::new(), duration_ms)
    }

    /// Añade `width` al keyframe `100%` (solo para el atajo [`Self::to`]).
    #[must_use]
    pub fn width(mut self, value: impl Into<AnimValue>) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::Width, value.into());
        self
    }

    /// Añade `height` al keyframe `100%`.
    #[must_use]
    pub fn height(mut self, value: impl Into<AnimValue>) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::Height, value.into());
        self
    }

    /// Añade el color de fondo al keyframe `100%`.
    #[must_use]
    pub fn background(mut self, value: impl Into<AnimValue>) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::Background, value.into());
        self
    }

    /// Añade el color del borde al keyframe `100%`.
    #[must_use]
    pub fn border_color(mut self, value: impl Into<AnimValue>) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::BorderColor, value.into());
        self
    }

    /// Añade el color de texto al keyframe `100%`.
    #[must_use]
    pub fn text_color(mut self, value: impl Into<AnimValue>) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::TextColor, value.into());
        self
    }

    /// Añade `border-radius` (px) al keyframe `100%`.
    #[must_use]
    pub fn radius(mut self, value: impl Into<AnimValue>) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::Radius, value.into());
        self
    }

    /// Añade los CUATRO lados de `padding` (px) al keyframe `100%`.
    #[must_use]
    pub fn padding(mut self, value: impl Into<AnimValue>) -> Self {
        let value = value.into();
        for prop in [
            AnimProp::PaddingTop,
            AnimProp::PaddingRight,
            AnimProp::PaddingBottom,
            AnimProp::PaddingLeft,
        ] {
            self.keyframes.set_property(1.0, prop, value.clone());
        }
        self
    }

    /// Añade `padding` horizontal (px) al keyframe `100%`.
    #[must_use]
    pub fn padding_x(mut self, value: impl Into<AnimValue>) -> Self {
        let value = value.into();
        for prop in [AnimProp::PaddingLeft, AnimProp::PaddingRight] {
            self.keyframes.set_property(1.0, prop, value.clone());
        }
        self
    }

    /// Añade `padding` vertical (px) al keyframe `100%`.
    #[must_use]
    pub fn padding_y(mut self, value: impl Into<AnimValue>) -> Self {
        let value = value.into();
        for prop in [AnimProp::PaddingTop, AnimProp::PaddingBottom] {
            self.keyframes.set_property(1.0, prop, value.clone());
        }
        self
    }

    /// Añade los CUATRO lados de `margin` (px) al keyframe `100%`.
    #[must_use]
    pub fn margin(mut self, value: impl Into<AnimValue>) -> Self {
        let value = value.into();
        for prop in [
            AnimProp::MarginTop,
            AnimProp::MarginRight,
            AnimProp::MarginBottom,
            AnimProp::MarginLeft,
        ] {
            self.keyframes.set_property(1.0, prop, value.clone());
        }
        self
    }

    /// Añade `margin` horizontal (px) al keyframe `100%`.
    #[must_use]
    pub fn margin_x(mut self, value: impl Into<AnimValue>) -> Self {
        let value = value.into();
        for prop in [AnimProp::MarginLeft, AnimProp::MarginRight] {
            self.keyframes.set_property(1.0, prop, value.clone());
        }
        self
    }

    /// Añade `margin` vertical (px) al keyframe `100%`.
    #[must_use]
    pub fn margin_y(mut self, value: impl Into<AnimValue>) -> Self {
        let value = value.into();
        for prop in [AnimProp::MarginTop, AnimProp::MarginBottom] {
            self.keyframes.set_property(1.0, prop, value.clone());
        }
        self
    }

    /// Añade `translate(x, y)` (px) al keyframe `100%`.
    #[must_use]
    pub fn translate(mut self, x: f32, y: f32) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::TranslateX, AnimValue::Px(x));
        self.keyframes
            .set_property(1.0, AnimProp::TranslateY, AnimValue::Px(y));
        self
    }

    /// Añade la componente X de `translate` (px) al keyframe `100%`.
    #[must_use]
    pub fn translate_x(mut self, x: f32) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::TranslateX, AnimValue::Px(x));
        self
    }

    /// Añade la componente Y de `translate` (px) al keyframe `100%`.
    #[must_use]
    pub fn translate_y(mut self, y: f32) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::TranslateY, AnimValue::Px(y));
        self
    }

    /// Añade `scale` uniforme al keyframe `100%`.
    #[must_use]
    pub fn scale(mut self, value: f32) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::ScaleX, AnimValue::Number(value));
        self.keyframes
            .set_property(1.0, AnimProp::ScaleY, AnimValue::Number(value));
        self
    }

    /// Añade `scale(sx, sy)` no uniforme al keyframe `100%`.
    #[must_use]
    pub fn scale_xy(mut self, sx: f32, sy: f32) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::ScaleX, AnimValue::Number(sx));
        self.keyframes
            .set_property(1.0, AnimProp::ScaleY, AnimValue::Number(sy));
        self
    }

    /// Añade `rotate` (grados, sentido CSS) al keyframe `100%`.
    #[must_use]
    pub fn rotate(mut self, degrees: f32) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::Rotate, AnimValue::Number(degrees));
        self
    }

    /// Añade `rotateX` (grados, 3D) al keyframe `100%`.
    #[must_use]
    pub fn rotate_x(mut self, degrees: f32) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::RotateX, AnimValue::Number(degrees));
        self
    }

    /// Añade `rotateY` (grados, 3D) al keyframe `100%`.
    #[must_use]
    pub fn rotate_y(mut self, degrees: f32) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::RotateY, AnimValue::Number(degrees));
        self
    }

    /// Añade `offset-distance` (fracción finita del camino) al keyframe `100%`.
    #[must_use]
    pub fn offset_distance(mut self, fraction: f32) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::OffsetDistance, AnimValue::Number(fraction));
        self
    }

    /// Añade `offset-rotate` (grados) al keyframe `100%`. La variante vigente
    /// del nodo se conserva (`Auto`/`AutoPlus` siguen la tangente, `Fixed` la
    /// ignora).
    #[must_use]
    pub fn offset_rotate_deg(mut self, degrees: f32) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::OffsetRotate, AnimValue::Number(degrees));
        self
    }

    /// Añade `translateZ` (px, 3D) al keyframe `100%`.
    #[must_use]
    pub fn translate_z(mut self, px: f32) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::TranslateZ, AnimValue::Px(px));
        self
    }

    /// Añade `scaleZ` (3D) al keyframe `100%`.
    #[must_use]
    pub fn scale_z(mut self, value: f32) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::ScaleZ, AnimValue::Number(value));
        self
    }

    /// Añade la propiedad `perspective` (px) al keyframe `100%`.
    #[must_use]
    pub fn perspective(mut self, px: f32) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::Perspective, AnimValue::Px(px));
        self
    }

    /// Añade `perspective()` (px) DENTRO del transform al keyframe `100%`.
    #[must_use]
    pub fn perspective_fn(mut self, px: f32) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::PerspectiveFn, AnimValue::Px(px));
        self
    }

    /// Añade `opacity` al keyframe `100%`.
    #[must_use]
    pub fn opacity(mut self, value: f32) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::Opacity, AnimValue::Number(value));
        self
    }

    /// Añade `skew(skew_x, skew_y)` (grados) al keyframe `100%`.
    #[must_use]
    pub fn skew(mut self, skew_x: f32, skew_y: f32) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::SkewX, AnimValue::Number(skew_x));
        self.keyframes
            .set_property(1.0, AnimProp::SkewY, AnimValue::Number(skew_y));
        self
    }

    /// Añade `skewX` (grados) al keyframe `100%`.
    #[must_use]
    pub fn skew_x(mut self, degrees: f32) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::SkewX, AnimValue::Number(degrees));
        self
    }

    /// Añade `skewY` (grados) al keyframe `100%`.
    #[must_use]
    pub fn skew_y(mut self, degrees: f32) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::SkewY, AnimValue::Number(degrees));
        self
    }

    /// Añade el tamaño de fuente (px) al keyframe `100%`.
    #[must_use]
    pub fn font_size(mut self, px: f32) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::FontSize, AnimValue::Px(px));
        self
    }

    /// Añade el espaciado extra por glifo (px) al keyframe `100%`.
    #[must_use]
    pub fn letter_spacing(mut self, px: f32) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::LetterSpacing, AnimValue::Px(px));
        self
    }

    /// Añade `box-shadow` (lista en orden CSS) al keyframe `100%`.
    #[must_use]
    pub fn box_shadow(mut self, shadows: Vec<BoxShadow>) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::BoxShadow, AnimValue::Shadows(shadows));
        self
    }

    /// Añade `filter` (lista en orden CSS) al keyframe `100%`.
    #[must_use]
    pub fn filter(mut self, filters: Vec<FilterFn>) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::Filter, AnimValue::Filters(filters));
        self
    }

    /// Añade `clip-path` al keyframe `100%`.
    #[must_use]
    pub fn clip_path(mut self, path: impl Into<AnimValue>) -> Self {
        self.keyframes
            .set_property(1.0, AnimProp::ClipPath, path.into());
        self
    }

    /// Fija el retardo en ms (puede ser negativo, como CSS).
    #[must_use]
    pub fn delay(mut self, delay_ms: f32) -> Self {
        self.delay = sanitize_delay(delay_ms);
        self
    }

    /// Fija el *timing function* global.
    #[must_use]
    pub fn easing(mut self, easing: Easing) -> Self {
        self.easing = easing;
        self
    }

    /// Ajusta la duración al asentamiento del [`Easing::Spring`] actual.
    ///
    /// Con otro easing es un no-op. Pensado para encadenarlo tras
    /// `.easing(Easing::spring(..))`; equivale a dejar `duration_ms == 0`
    /// ([`Self::effective_duration_ms`] ya resuelve ese caso).
    #[must_use]
    pub fn spring_duration(mut self) -> Self {
        if let Easing::Spring(spring) = self.easing {
            self.duration = sanitize_duration(spring.settle_duration_ms());
        }
        self
    }

    /// Marca la animación como esencial: con movimiento reducido sigue
    /// animándose (opt-out explícito, p. ej. un spinner).
    #[must_use]
    pub fn essential(mut self, essential: bool) -> Self {
        self.essential = essential;
        self
    }

    /// Fija el número de iteraciones.
    #[must_use]
    pub fn iterations(mut self, iterations: Iterations) -> Self {
        self.iterations = iterations;
        self
    }

    /// Fija la dirección.
    #[must_use]
    pub fn direction(mut self, direction: Direction) -> Self {
        self.direction = direction;
        self
    }

    /// Fija el modo de relleno.
    #[must_use]
    pub fn fill_mode(mut self, fill_mode: FillMode) -> Self {
        self.fill_mode = fill_mode;
        self
    }

    /// Fija el espacio de interpolación de color (`color-interpolation`).
    #[must_use]
    pub fn color_space(mut self, color_space: ColorSpace) -> Self {
        self.color_space = color_space;
        self
    }

    /// Fija el modo de composición (`animation-composition`).
    #[must_use]
    pub fn composition(mut self, composition: CompositeOperation) -> Self {
        self.composition = composition;
        self
    }

    /// Fija la línea de tiempo (`animation-timeline`).
    #[must_use]
    pub fn timeline(mut self, timeline: AnimationTimeline) -> Self {
        self.timeline = timeline;
        self
    }

    /// Fija el rango activo (`animation-range`). Sin rango, una timeline de
    /// vista usa `cover` y una de scroll usa el rango completo.
    #[must_use]
    pub fn range(mut self, range: AnimationRange) -> Self {
        self.range = Some(range);
        self
    }

    /// Duración en ms tal como se declaró (`0` = automática para springs).
    #[must_use]
    pub fn duration_ms(&self) -> f32 {
        self.duration
    }

    /// Duración efectiva usada por el muestreo.
    ///
    /// Con `duration_ms == 0` y easing [`Easing::Spring`] devuelve
    /// [`Spring::settle_duration_ms`]; en cualquier otro caso la duración
    /// declarada.
    #[must_use]
    pub fn effective_duration_ms(&self) -> f32 {
        if self.duration <= f32::EPSILON
            && let Easing::Spring(spring) = self.easing
        {
            return spring.settle_duration_ms();
        }
        self.duration
    }

    /// ¿Sigue animándose con movimiento reducido?
    #[must_use]
    pub fn is_essential(&self) -> bool {
        self.essential
    }

    /// Retardo en ms.
    #[must_use]
    pub fn delay_ms(&self) -> f32 {
        self.delay
    }

    /// *Timing function* global.
    #[must_use]
    pub fn easing_value(&self) -> Easing {
        self.easing
    }

    /// Iteraciones.
    #[must_use]
    pub fn iterations_value(&self) -> Iterations {
        self.iterations
    }

    /// Dirección.
    #[must_use]
    pub fn direction_value(&self) -> Direction {
        self.direction
    }

    /// Modo de relleno.
    #[must_use]
    pub fn fill_mode_value(&self) -> FillMode {
        self.fill_mode
    }

    /// Espacio de interpolación de color.
    #[must_use]
    pub fn color_space_value(&self) -> ColorSpace {
        self.color_space
    }

    /// Modo de composición.
    #[must_use]
    pub fn composition_value(&self) -> CompositeOperation {
        self.composition
    }

    /// Línea de tiempo.
    #[must_use]
    pub fn timeline_value(&self) -> &AnimationTimeline {
        &self.timeline
    }

    /// Rango activo, si se declaró.
    #[must_use]
    pub fn range_value(&self) -> Option<&AnimationRange> {
        self.range.as_ref()
    }

    /// Keyframes.
    #[must_use]
    pub fn keyframes_value(&self) -> &Keyframes {
        &self.keyframes
    }
}

/// Fase de la animación en `elapsed_ms` (tiempo desde el inicio lógico).
#[must_use]
pub fn phase(animation: &Animation, elapsed_ms: f32) -> AnimationPhase {
    if !elapsed_ms.is_finite() {
        return AnimationPhase::Before;
    }
    let local = elapsed_ms - animation.delay;
    if !local.is_finite() || local < 0.0 {
        return AnimationPhase::Before;
    }
    match animation.iterations {
        Iterations::Infinite => AnimationPhase::Active,
        Iterations::Count(count) => {
            let count = if count.is_finite() {
                count.max(0.0)
            } else {
                0.0
            };
            let active = animation.effective_duration_ms() * count;
            if local < active {
                AnimationPhase::Active
            } else {
                AnimationPhase::After
            }
        }
    }
}

/// Muestrea la animación en `elapsed_ms` (tiempo desde el inicio lógico).
///
/// Devuelve `None` cuando la fase no debe aplicar valores (p. ej. antes del
/// retardo con `fill-mode: none`). `base_values` aporta los valores actuales del
/// nodo para los keyframes implícitos `0%`/`100%`; si falta una propiedad, se
/// usa el keyframe conocido más cercano.
#[must_use]
pub fn sample(
    animation: &Animation,
    elapsed_ms: f32,
    base_values: &[(AnimProp, AnimValue)],
) -> Option<Vec<(AnimProp, AnimValue)>> {
    let current_phase = phase(animation, elapsed_ms);
    let filled = match current_phase {
        AnimationPhase::Before => {
            matches!(animation.fill_mode, FillMode::Backwards | FillMode::Both)
        }
        AnimationPhase::Active => true,
        AnimationPhase::After => {
            matches!(animation.fill_mode, FillMode::Forwards | FillMode::Both)
        }
    };
    if !filled {
        return None;
    }

    let (iteration_index, iteration_pos) = match current_phase {
        AnimationPhase::Before => (0.0, 0.0),
        AnimationPhase::Active | AnimationPhase::After => {
            iteration_progress(animation, elapsed_ms - animation.delay, current_phase)
        }
    };
    let directed = directed_progress(animation.direction, iteration_index, iteration_pos);

    let props = animation.keyframes.animated_props();
    let mut values = Vec::with_capacity(props.len());
    for prop in props {
        if let Some(value) = sample_property(animation, prop, directed, base_values) {
            values.push((prop, value));
        }
    }
    if values.is_empty() {
        None
    } else {
        Some(values)
    }
}

/// Muestrea una animación gobernada por una timeline de scroll/vista.
///
/// `progress` es la posición `0..=1` dentro del rango activo. La duración y el
/// retardo temporales se ignoran (CSS `animation-duration: auto`), pero
/// iteraciones, dirección y easing se aplican sobre ese progreso. La timeline
/// se considera siempre activa en `0..=1`, así que `fill-mode` no altera el
/// resultado.
#[must_use]
pub fn sample_progress(
    animation: &Animation,
    progress: f32,
    base_values: &[(AnimProp, AnimValue)],
) -> Option<Vec<(AnimProp, AnimValue)>> {
    if !progress.is_finite() {
        return None;
    }
    let progress = progress.clamp(0.0, 1.0);
    let (iteration_index, iteration_pos) = match animation.iterations {
        Iterations::Infinite => (0.0, progress),
        Iterations::Count(count) => {
            let count = if count.is_finite() {
                count.max(0.0)
            } else {
                0.0
            };
            if count <= 0.0 {
                return None;
            }
            let raw = progress * count;
            if raw >= count {
                ((count - 1.0).max(0.0), 1.0)
            } else {
                (raw.floor(), raw - raw.floor())
            }
        }
    };
    let directed = directed_progress(animation.direction, iteration_index, iteration_pos);

    let props = animation.keyframes.animated_props();
    let mut values = Vec::with_capacity(props.len());
    for prop in props {
        if let Some(value) = sample_property(animation, prop, directed, base_values) {
            values.push((prop, value));
        }
    }
    if values.is_empty() {
        None
    } else {
        Some(values)
    }
}

fn iteration_progress(
    animation: &Animation,
    local_ms: f32,
    current_phase: AnimationPhase,
) -> (f32, f32) {
    let duration = animation.effective_duration_ms();
    if duration <= f32::EPSILON {
        return (0.0, 1.0);
    }
    match current_phase {
        AnimationPhase::After => match animation.iterations {
            Iterations::Count(count) => {
                let count = if count.is_finite() {
                    count.max(0.0)
                } else {
                    0.0
                };
                let full = count.floor();
                let fraction = count - full;
                if fraction > 0.0 {
                    (full, fraction)
                } else {
                    ((full - 1.0).max(0.0), 1.0)
                }
            }
            Iterations::Infinite => (0.0, 1.0),
        },
        AnimationPhase::Before => (0.0, 0.0),
        AnimationPhase::Active => {
            let raw = (local_ms / duration).max(0.0);
            let index = raw.floor();
            (index, (raw - index).clamp(0.0, 1.0))
        }
    }
}

fn directed_progress(direction: Direction, iteration_index: f32, progress: f32) -> f32 {
    let index = iteration_index as i64;
    let reversed = match direction {
        Direction::Normal => false,
        Direction::Reverse => true,
        Direction::Alternate => index % 2 != 0,
        Direction::AlternateReverse => index % 2 == 0,
    };
    if reversed { 1.0 - progress } else { progress }
}

#[derive(Clone)]
struct TrackPoint {
    offset: f32,
    value: AnimValue,
    easing: Option<Easing>,
}

fn sample_property(
    animation: &Animation,
    prop: AnimProp,
    directed: f32,
    base_values: &[(AnimProp, AnimValue)],
) -> Option<AnimValue> {
    let mut track: Vec<TrackPoint> = Vec::new();
    for frame in &animation.keyframes.frames {
        if let Some((_, value)) = frame.properties.iter().find(|(p, _)| *p == prop) {
            track.push(TrackPoint {
                offset: frame.offset,
                value: value.clone(),
                easing: frame.easing,
            });
        }
    }
    if track.is_empty() {
        return None;
    }
    track.sort_by(|a, b| a.offset.partial_cmp(&b.offset).unwrap_or(Ordering::Equal));
    // Offsets duplicados: gana el último (misma semántica de fusión que el
    // builder). Tras ordenar, basta con colapsar entradas contiguas iguales.
    let mut points: Vec<TrackPoint> = Vec::with_capacity(track.len());
    for point in track {
        if let Some(last) = points.last_mut()
            && (last.offset - point.offset).abs() <= f32::EPSILON
        {
            *last = point;
            continue;
        }
        points.push(point);
    }

    let base = base_values
        .iter()
        .find(|(p, _)| *p == prop)
        .map(|(_, value)| value.clone());
    if points[0].offset > 0.0 {
        let value = base.clone().unwrap_or_else(|| points[0].value.clone());
        points.insert(
            0,
            TrackPoint {
                offset: 0.0,
                value,
                easing: None,
            },
        );
    }
    let last_offset = points.last().map_or(1.0, |point| point.offset);
    if last_offset < 1.0 {
        let fallback = points
            .last()
            .map_or_else(|| points[0].value.clone(), |point| point.value.clone());
        let value = base.clone().unwrap_or(fallback);
        points.push(TrackPoint {
            offset: 1.0,
            value,
            easing: None,
        });
    }

    let progress = if directed.is_finite() {
        directed.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let first = points.first().cloned()?;
    if progress <= first.offset {
        return Some(first.value);
    }
    let last = points.last().cloned()?;
    if progress >= last.offset {
        return Some(last.value);
    }
    for pair in points.windows(2) {
        let start = pair[0].clone();
        let end = pair[1].clone();
        if progress >= start.offset && progress <= end.offset {
            let span = end.offset - start.offset;
            let local = if span > f32::EPSILON {
                (progress - start.offset) / span
            } else {
                1.0
            };
            let easing = start.easing.unwrap_or(animation.easing);
            return Some(start.value.interpolate_in(
                end.value,
                easing.sample(local),
                animation.color_space,
            ));
        }
    }
    Some(points.last()?.value.clone())
}

/// Propiedad a la que aplica una entrada de [`Transition`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TransitionProp {
    /// `all`: cualquier propiedad animable sin entrada específica.
    All,
    /// Una propiedad concreta (`transition-property: width`, etc.).
    Prop(AnimProp),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct TransitionEntry {
    prop: TransitionProp,
    duration_ms: f32,
    delay_ms: f32,
    easing: Easing,
}

/// Declaración CSS `transition`: duración, retardo y *timing function* por
/// propiedad.
///
/// Es un VALOR (no estado): el consumidor lo define una vez y lo instala en un
/// nodo con [`crate::tree::WidgetTree::set_transition`]. Una entrada
/// [`TransitionProp::Prop`] gana siempre sobre [`TransitionProp::All`]; si hay
/// varias entradas para la misma propiedad, la última declarada manda (igual
/// que CSS). Duración `0` significa «sin transición».
///
/// ```
/// use engine::{AnimProp, Easing, Transition};
///
/// let transition = Transition::all(200.0)
///     .easing(Easing::EaseOut)
///     .delay(50.0)
///     .prop(AnimProp::Background, 400.0, Easing::Linear);
/// ```
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Transition {
    entries: Vec<TransitionEntry>,
    color_space: ColorSpace,
}

impl Transition {
    /// Declaración vacía (sin entradas): equivale a no tener transición.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Añade una entrada `all` (equivale a `transition-property: all`).
    #[must_use]
    pub fn all(duration_ms: f32) -> Self {
        Self::new().push(TransitionProp::All, duration_ms, Easing::Ease)
    }

    /// Añade una entrada para una propiedad concreta.
    #[must_use]
    pub fn prop(self, prop: AnimProp, duration_ms: f32, easing: Easing) -> Self {
        self.push(TransitionProp::Prop(prop), duration_ms, easing)
    }

    /// Fija la *timing function* de la ÚLTIMA entrada añadida.
    #[must_use]
    pub fn easing(mut self, easing: Easing) -> Self {
        if let Some(entry) = self.entries.last_mut() {
            entry.easing = easing;
        }
        self
    }

    /// Fija el retardo (ms, admite negativos) de la ÚLTIMA entrada añadida.
    #[must_use]
    pub fn delay(mut self, delay_ms: f32) -> Self {
        if let Some(entry) = self.entries.last_mut() {
            entry.delay_ms = sanitize_delay(delay_ms);
        }
        self
    }

    /// Fija el espacio de interpolación de color de TODAS las entradas.
    #[must_use]
    pub fn color_space(mut self, color_space: ColorSpace) -> Self {
        self.color_space = color_space;
        self
    }

    /// Espacio de interpolación de color.
    #[must_use]
    pub fn color_space_value(&self) -> ColorSpace {
        self.color_space
    }

    /// ¿La declaración no tiene ninguna entrada?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Resuelve la temporización de `prop` como `(duración_ms, retardo_ms,
    /// easing)`. La entrada específica gana sobre `all`; sin coincidencia
    /// devuelve `None`.
    #[must_use]
    pub fn resolve(&self, prop: AnimProp) -> Option<(f32, f32, Easing)> {
        let mut specific = None;
        let mut all = None;
        for entry in &self.entries {
            match entry.prop {
                TransitionProp::Prop(candidate) if candidate == prop => specific = Some(entry),
                TransitionProp::All => all = Some(entry),
                _ => {}
            }
        }
        specific.or(all).map(|entry| {
            (
                sanitize_duration(entry.duration_ms),
                sanitize_delay(entry.delay_ms),
                entry.easing,
            )
        })
    }

    #[must_use]
    fn push(mut self, prop: TransitionProp, duration_ms: f32, easing: Easing) -> Self {
        self.entries.push(TransitionEntry {
            prop,
            duration_ms: sanitize_duration(duration_ms),
            delay_ms: 0.0,
            easing,
        });
        self
    }
}

/// Tipo de evento de una animación (`animationstart`/`animationiteration`/
/// `animationend`/`animationcancel`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimationEventKind {
    /// La animación salió de la fase `before` y empezó a correr.
    Start,
    /// Terminó la iteración `n` (1-based) y comienza la siguiente. Para
    /// `iteration-count: 3` se emiten `Iteration(1)` e `Iteration(2)`; el final
    /// de la última iteración se reporta como [`Self::End`] (semántica CSS).
    Iteration(u32),
    /// La animación agotó todas sus iteraciones.
    End,
    /// La animación se canceló explícitamente o fue reemplazada en todas sus
    /// propiedades. La eliminación del nodo NO emite cancelación.
    Cancel,
}

/// Evento de animación consumible por [`crate::tree::WidgetTree`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnimationEvent {
    /// Animación que originó el evento.
    pub id: AnimationId,
    /// Nodo animado.
    pub widget: WidgetId,
    /// Tipo de evento.
    pub kind: AnimationEventKind,
    /// Tiempo desde el inicio lógico de la animación, en ms. Para `Start` es
    /// el final del retardo; para `Iteration` el límite de iteración; para
    /// `End` el final activo; para `Cancel` el instante de cancelación.
    pub elapsed_ms: f32,
}

/// Tipo de evento de una transición (`transitionrun`/`transitionstart`/
/// `transitionend`/`transitioncancel`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransitionEventKind {
    /// La transición se creó (aún puede estar en su retardo).
    Run,
    /// Terminó el retardo y empezó el tramo activo.
    Start,
    /// La transición alcanzó su destino.
    End,
    /// La transición se canceló o fue reemplazada. La eliminación del nodo NO
    /// emite cancelación.
    Cancel,
}

/// Evento de transición consumible por [`crate::tree::WidgetTree`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransitionEvent {
    /// Nodo cuya propiedad transiciona.
    pub widget: WidgetId,
    /// Propiedad concreta (nunca `all`).
    pub prop: AnimProp,
    /// Tipo de evento.
    pub kind: TransitionEventKind,
    /// Tiempo desde el inicio de la transición, en ms.
    pub elapsed_ms: f32,
}

/// Identificador opaco de una coreografía en ejecución.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ChoreographyId(u64);

impl ChoreographyId {
    /// Construye un id a partir de su valor crudo (uso interno del motor).
    #[must_use]
    pub(crate) const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    /// Valor numérico del id (monótono, nunca reutilizado).
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Debug, PartialEq)]
struct ChoreographyEntry {
    widget: WidgetId,
    animation: Animation,
    offset_ms: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct ChoreographyStep {
    entries: Vec<ChoreographyEntry>,
}

/// Coreografía estilo WAAPI (`GroupEffect`/`SequenceEffect` + stagger).
///
/// Se construye con métodos encadenados y se aplica con
/// [`crate::tree::WidgetTree::play`]. `then` abre un paso secuencial, `with`
/// añade una animación paralela al paso actual y `stagger` abre un paso con la
/// misma animación y retardos crecientes. `delay` desplaza toda la coreografía.
///
/// Solo las animaciones con [`AnimationTimeline::Document`] reciben los
/// retardos de secuencia; las de scroll/vista los ignoran (su tiempo lo manda
/// el scroll). Dentro de una secuencia, `Iterations::Infinite` se trata como
/// una iteración para calcular cuándo empieza el siguiente paso.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choreography {
    steps: Vec<ChoreographyStep>,
    delay_ms: f32,
}

impl Choreography {
    /// Coreografía vacía.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Abre un paso secuencial con `widget` y `animation`.
    #[must_use]
    pub fn then(mut self, widget: WidgetId, animation: Animation) -> Self {
        self.steps.push(ChoreographyStep {
            entries: vec![ChoreographyEntry {
                widget,
                animation,
                offset_ms: 0.0,
            }],
        });
        self
    }

    /// Añade `widget` en PARALELO al paso actual (o abre uno si no hay).
    #[must_use]
    pub fn with(mut self, widget: WidgetId, animation: Animation) -> Self {
        if self.steps.is_empty() {
            self.steps.push(ChoreographyStep::default());
        }
        if let Some(step) = self.steps.last_mut() {
            step.entries.push(ChoreographyEntry {
                widget,
                animation,
                offset_ms: 0.0,
            });
        }
        self
    }

    /// Abre un paso con la MISMA animación para cada widget, separados por
    /// `step_ms`.
    #[must_use]
    pub fn stagger(mut self, widgets: &[WidgetId], animation: Animation, step_ms: f32) -> Self {
        let step_ms = sanitize_delay(step_ms).max(0.0);
        let mut entries = Vec::with_capacity(widgets.len());
        for (index, widget) in widgets.iter().enumerate() {
            entries.push(ChoreographyEntry {
                widget: *widget,
                animation: animation.clone(),
                offset_ms: index as f32 * step_ms,
            });
        }
        if !entries.is_empty() {
            self.steps.push(ChoreographyStep { entries });
        }
        self
    }

    /// Retardo global en ms aplicado a TODOS los pasos (admite negativos).
    #[must_use]
    pub fn delay(mut self, delay_ms: f32) -> Self {
        self.delay_ms = sanitize_delay(delay_ms);
        self
    }

    /// ¿La coreografía no tiene ningún paso?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    /// Duración temporal total en ms (incluye el retardo global y los propios
    /// retardos de cada animación). Las animaciones de scroll/vista no suman.
    #[must_use]
    pub fn total_duration_ms(&self) -> f32 {
        let (_, total) = self.resolve();
        (total + self.delay_ms).max(0.0)
    }

    /// Resuelve la coreografía a animaciones normales con sus retardos.
    ///
    /// Devuelve `(widget, animation)` en orden de declaración y la duración
    /// temporal de la secuencia (sin el retardo global).
    pub(crate) fn resolve(&self) -> (Vec<(WidgetId, Animation)>, f32) {
        let mut out = Vec::new();
        let mut cursor = 0.0_f32;
        for step in &self.steps {
            let mut span = 0.0_f32;
            for entry in &step.entries {
                let document = entry.animation.timeline_value().is_document();
                let base_delay = entry.animation.delay_ms();
                let mut animation = entry.animation.clone();
                if document {
                    let sequence_delay = cursor + entry.offset_ms + self.delay_ms;
                    animation = animation.delay(base_delay + sequence_delay);
                    let iterations = match entry.animation.iterations_value() {
                        Iterations::Infinite => 1.0,
                        Iterations::Count(count) => {
                            if count.is_finite() {
                                count.max(0.0)
                            } else {
                                0.0
                            }
                        }
                    };
                    let contribution = entry.offset_ms
                        + base_delay.max(0.0)
                        + entry.animation.effective_duration_ms() * iterations;
                    span = span.max(contribution);
                }
                out.push((entry.widget, animation));
            }
            cursor += span;
        }
        (out, cursor)
    }
}

/// Identificador opaco de una animación en ejecución.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AnimationId(u64);

impl AnimationId {
    /// Construye un id a partir de su valor crudo (uso interno del motor).
    #[must_use]
    pub(crate) const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    /// Valor numérico del id (monótono, nunca reutilizado).
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: f32, expected: f32, tolerance: f32) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "actual {actual} != esperado {expected} (tol {tolerance})"
        );
    }

    #[test]
    fn offset_path_samples_line_by_arc_length() {
        let path = OffsetPath::new().move_to(0.0, 0.0).line_to(10.0, 0.0);
        assert_close(path.length(), 10.0, 1.0e-5);
        let (start, angle) = path.sample(0.0).expect("inicio");
        assert_close(start[0], 0.0, 1.0e-5);
        assert_close(start[1], 0.0, 1.0e-5);
        assert_close(angle, 0.0, 1.0e-5);
        let (mid, angle) = path.sample(0.5).expect("medio");
        assert_close(mid[0], 5.0, 1.0e-5);
        assert_close(mid[1], 0.0, 1.0e-5);
        assert_close(angle, 0.0, 1.0e-5);
        let (quarter, _) = path.sample(0.25).expect("cuarto");
        assert_close(quarter[0], 2.5, 1.0e-5);
    }

    #[test]
    fn offset_ray_resolves_lengths_against_the_parent_block() {
        let ray = OffsetPath::ray(90.0, RaySize::ClosestSide, false);
        assert!(ray.sample(0.5).is_none(), "un rayo necesita contexto");
        assert_eq!(ray.length(), 0.0);
        let (point, angle) = ray
            .sample_ray(0.5, [200.0, 100.0], [100.0, 50.0], [100.0, 50.0])
            .expect("rayo");
        assert_close(point[0], 150.0, 1.0e-4);
        assert_close(point[1], 50.0, 1.0e-4);
        assert_close(angle, 0.0, 1.0e-5);

        let (corner, _) = OffsetPath::ray(90.0, RaySize::FarthestCorner, false)
            .sample_ray(0.5, [200.0, 100.0], [100.0, 50.0], [100.0, 50.0])
            .expect("esquina");
        let diagonal = (100.0_f32.powi(2) + 50.0_f32.powi(2)).sqrt();
        assert_close(corner[0], 100.0 + diagonal / 2.0, 1.0e-3);

        let (side, _) = OffsetPath::ray(45.0, RaySize::Sides, false)
            .sample_ray(0.5, [200.0, 100.0], [50.0, 50.0], [10.0, 10.0])
            .expect("lado");
        assert_close(side[0], 75.0, 1.0e-3);
        assert_close(side[1], 25.0, 1.0e-3);

        let (contained, _) = OffsetPath::ray(90.0, RaySize::ClosestSide, true)
            .sample_ray(0.5, [200.0, 100.0], [100.0, 50.0], [100.0, 50.0])
            .expect("contain");
        assert_close(contained[0], 125.0, 1.0e-4);

        let (_, up) = OffsetPath::ray(0.0, RaySize::ClosestSide, false)
            .sample_ray(0.0, [200.0, 100.0], [100.0, 50.0], [10.0, 10.0])
            .expect("arriba");
        assert_close(up, -std::f32::consts::FRAC_PI_2, 1.0e-5);
    }

    #[test]
    fn offset_path_samples_circle_by_arc_length() {
        let circle = OffsetPath::circle(0.0, 0.0, 10.0);
        assert!(circle.is_closed());
        assert_close(circle.length(), std::f32::consts::TAU * 10.0, 0.2);
        let (start, _) = circle.sample(0.0).expect("inicio");
        assert_close(start[0], 10.0, 0.3);
        assert_close(start[1], 0.0, 0.3);
        let (quarter, angle) = circle.sample(0.25).expect("cuarto");
        assert_close(quarter[0], 0.0, 0.4);
        assert_close(quarter[1], 10.0, 0.4);
        assert!(
            (angle.abs() - std::f32::consts::PI).abs() < 0.15,
            "ángulo {angle}"
        );
        let (half, _) = circle.sample(0.5).expect("mitad");
        assert_close(half[0], -10.0, 0.4);
        assert_close(half[1], 0.0, 0.4);
    }

    #[test]
    fn offset_path_wraps_closed_and_saturates_open() {
        let open = OffsetPath::new().move_to(0.0, 0.0).line_to(10.0, 0.0);
        let (end, _) = open.sample(1.0).expect("final");
        assert_close(end[0], 10.0, 1.0e-5);
        let (past, _) = open.sample(2.0).expect("saturado");
        assert_close(past[0], 10.0, 1.0e-5);
        let (past, _) = open.sample(1.25).expect("saturado 1.25");
        assert_close(past[0], 10.0, 1.0e-5);

        let closed = OffsetPath::new()
            .move_to(0.0, 0.0)
            .line_to(10.0, 0.0)
            .close();
        assert!(closed.is_closed());
        let (wrapped, _) = closed.sample(1.0).expect("wrap");
        assert_close(wrapped[0], 0.0, 1.0e-5);
        assert_close(wrapped[1], 0.0, 1.0e-5);
        let (quarter, _) = closed.sample(0.25).expect("cuarto");
        let (wrapped_quarter, _) = closed.sample(1.25).expect("wrap 1.25");
        assert_close(wrapped_quarter[0], quarter[0], 1.0e-5);
        assert_close(wrapped_quarter[1], quarter[1], 1.0e-5);
    }

    #[test]
    fn offset_path_empty_or_zero_length_has_no_effect() {
        assert!(OffsetPath::new().sample(0.5).is_none());
        let zero = OffsetPath::new().move_to(5.0, 5.0).line_to(5.0, 5.0);
        assert!(zero.sample(0.5).is_none());
    }

    #[test]
    fn offset_path_equality_compares_only_flattened_geometry() {
        let path = OffsetPath::new().move_to(0.0, 0.0).line_to(10.0, 0.0);
        let clone = path.clone();
        assert_eq!(path, clone);

        // Misma geometría aplanada con estado de construcción distinto: la
        // igualdad lo ignora.
        let mut altered = path.clone();
        altered.length = 999.0;
        altered.current = [9.0, 9.0];
        altered.started = false;
        assert_eq!(path, altered);

        let other = OffsetPath::new().move_to(0.0, 0.0).line_to(10.0, 1.0);
        assert_ne!(path, other);
    }

    #[test]
    fn offset_path_parses_absolute_and_relative_equivalently() {
        let absolute = OffsetPath::from_svg("M10 10 L20 20 C20 25 25 30 30 30").expect("absoluto");
        let relative = OffsetPath::from_svg("m10 10 l10 10 c0 5 5 10 10 10").expect("relativo");
        assert_eq!(absolute, relative);

        let quad_abs = OffsetPath::from_svg("M0 0 Q5 10 10 0").expect("q absoluta");
        let quad_rel = OffsetPath::from_svg("m0 0 q5 10 10 0").expect("q relativa");
        assert_eq!(quad_abs, quad_rel);

        let arc_abs = OffsetPath::from_svg("M0 0 A5 5 0 0 1 10 0").expect("a absoluta");
        let arc_rel = OffsetPath::from_svg("m0 0 a5 5 0 0 1 10 0").expect("a relativa");
        assert_eq!(arc_abs, arc_rel);
    }

    #[test]
    fn offset_path_parses_horizontal_and_vertical() {
        let shorthand = OffsetPath::from_svg("M10 10 H30 V40 h-10 v-10").expect("hv");
        let explicit = OffsetPath::from_svg("M10 10 L30 10 L30 40 L20 40 L20 30").expect("lineas");
        assert_eq!(shorthand, explicit);

        let rel = OffsetPath::from_svg("m10 10 h20 v30").expect("hv relativas");
        let rel_explicit = OffsetPath::from_svg("M10 10 L30 10 L30 40").expect("lineas relativas");
        assert_eq!(rel, rel_explicit);
    }

    #[test]
    fn offset_path_reflects_previous_controls_for_smooth_commands() {
        let smooth_cubic = OffsetPath::from_svg("M0 0 C1 1 2 2 3 3 S5 5 6 6").expect("S");
        let explicit_cubic =
            OffsetPath::from_svg("M0 0 C1 1 2 2 3 3 C4 4 5 5 6 6").expect("C explicita");
        assert_eq!(smooth_cubic, explicit_cubic);

        let smooth_quad = OffsetPath::from_svg("M0 0 Q1 1 2 2 T4 4").expect("T");
        let explicit_quad = OffsetPath::from_svg("M0 0 Q1 1 2 2 Q3 3 4 4").expect("Q explicita");
        assert_eq!(smooth_quad, explicit_quad);

        // Variantes relativas de los comandos suaves.
        let smooth_cubic_rel =
            OffsetPath::from_svg("m0 0 c1 1 2 2 3 3 s2 2 3 3").expect("s relativa");
        assert_eq!(smooth_cubic_rel, explicit_cubic);
        let smooth_quad_rel = OffsetPath::from_svg("m0 0 q1 1 2 2 t2 2").expect("t relativa");
        assert_eq!(smooth_quad_rel, explicit_quad);

        // Tras un comando que no es cúbico, el control reflejado es el actual.
        let after_line = OffsetPath::from_svg("M0 0 L3 3 S6 6 9 9").expect("S tras L");
        let explicit_line = OffsetPath::from_svg("M0 0 L3 3 C3 3 6 6 9 9").expect("C tras L");
        assert_eq!(after_line, explicit_line);
    }

    #[test]
    fn offset_path_arc_half_circle_matches_arc_length() {
        let arc = OffsetPath::from_svg("M10 0 A10 10 0 0 1 -10 0").expect("medio circulo");
        assert_close(arc.length(), std::f32::consts::PI * 10.0, 0.2);
        let (end, _) = arc.sample(1.0).expect("final");
        assert_close(end[0], -10.0, 0.2);
        assert_close(end[1], 0.0, 0.2);

        // Radios demasiado chicos: se corrigen y el arco sigue uniendo extremos.
        let corrected = OffsetPath::from_svg("M0 0 A1 1 0 0 1 10 0").expect("radios corregidos");
        assert_close(corrected.length(), std::f32::consts::PI * 5.0, 0.2);

        // rx o ry nulos equivalen a una recta.
        let degenerate = OffsetPath::from_svg("M0 0 A0 5 0 0 1 10 0").expect("rx cero");
        let line = OffsetPath::from_svg("M0 0 L10 0").expect("linea");
        assert_eq!(degenerate, line);
    }

    #[test]
    fn offset_path_parses_packed_numbers_and_exponents() {
        let packed = OffsetPath::from_svg("M10-5L.5.5l1e1-1e1").expect("pegados");
        let explicit = OffsetPath::from_svg("M10 -5 L0.5 0.5 L10.5 -9.5").expect("explicito");
        assert_eq!(packed, explicit);

        let with_commas = OffsetPath::from_svg("M,0,0,L,10,0").expect("comas");
        let plain = OffsetPath::from_svg("M0 0 L10 0").expect("sin comas");
        assert_eq!(with_commas, plain);
    }

    #[test]
    fn offset_path_parses_implicit_repetition() {
        let repeated = OffsetPath::from_svg("M0 0 10 0 10 10").expect("repeticion M");
        let explicit = OffsetPath::from_svg("M0 0 L10 0 L10 10").expect("explicito M");
        assert_eq!(repeated, explicit);

        // Tras un `m`, los pares extra son `l` relativos.
        let rel = OffsetPath::from_svg("m1 1 2 0 0 2").expect("repeticion m");
        let rel_explicit = OffsetPath::from_svg("M1 1 L3 1 L3 3").expect("explicito m");
        assert_eq!(rel, rel_explicit);
    }

    #[test]
    fn offset_path_z_closes_and_returns_to_subpath_start() {
        let closed = OffsetPath::from_svg("M0 0 L10 0 L10 10 Z").expect("cerrado");
        assert!(closed.is_closed());
        assert_close(closed.length(), 20.0 + 200.0_f32.sqrt(), 1.0e-3);

        // Tras `Z` el punto actual vuelve al inicio del subcamino: la recta
        // relativa siguiente mide 10.
        let after_close = OffsetPath::from_svg("M0 0 L10 0 Z l0 10").expect("tras Z");
        assert_close(after_close.length(), 30.0, 1.0e-3);
    }

    #[test]
    fn offset_path_parse_errors_report_byte_position() {
        let invalid_command = OffsetPath::from_svg("M0 0 X10 10").unwrap_err();
        assert_eq!(invalid_command.position(), 5);
        assert!(!invalid_command.message().is_empty());

        let missing_number = OffsetPath::from_svg("M10").unwrap_err();
        assert_eq!(missing_number.position(), 3);

        let missing_arc = OffsetPath::from_svg("M0 0 A5 5 0 0").unwrap_err();
        assert_eq!(missing_arc.position(), 13);

        let display = missing_number.to_string();
        assert!(display.contains("byte 3"), "mensaje: {display}");
    }

    fn px(values: &[(AnimProp, AnimValue)], prop: AnimProp) -> f32 {
        let (_, value) = values
            .iter()
            .find(|(p, _)| *p == prop)
            .expect("propiedad presente");
        match value {
            AnimValue::Px(px) => *px,
            AnimValue::Number(_) => panic!("se esperaba Px"),
            AnimValue::Color(_) => panic!("se esperaba Px"),
            AnimValue::Shadows(_) => panic!("se esperaba Px"),
            AnimValue::Filters(_) => panic!("se esperaba Px"),
            AnimValue::ClipPath(_) => panic!("se esperaba Px"),
        }
    }

    fn base_width(value: f32) -> Vec<(AnimProp, AnimValue)> {
        vec![(AnimProp::Width, AnimValue::Px(value))]
    }

    fn linear_width(from: f32, to: f32, duration_ms: f32) -> Animation {
        Animation::keyframes(
            Keyframes::new()
                .at(0.0, |k| k.width(from))
                .at(1.0, |k| k.width(to)),
            duration_ms,
        )
        .easing(Easing::Linear)
    }

    #[test]
    fn ease_at_half_matches_css_value() {
        let value = Easing::Ease.sample(0.5);
        assert!(
            (value - 0.8024).abs() < 0.002,
            "ease(0.5) CSS ≈ 0.8024, fue {value}"
        );
        assert!(Easing::Ease.sample(0.0).abs() < 1e-6);
        assert!((Easing::Ease.sample(1.0) - 1.0).abs() < 1e-6);
        assert_eq!(Easing::Linear.sample(0.25), 0.25);
    }

    #[test]
    fn steps_start_and_end_match_css() {
        let end = Easing::Steps(4, StepPosition::End);
        assert_eq!(end.sample(0.0), 0.0);
        assert_eq!(end.sample(0.24), 0.0);
        assert_eq!(end.sample(0.26), 0.25);
        assert_eq!(end.sample(1.0), 1.0);

        let start = Easing::Steps(4, StepPosition::Start);
        assert_eq!(start.sample(0.0), 0.25);
        assert_eq!(start.sample(0.26), 0.5);
        assert_eq!(start.sample(1.0), 1.0);
    }

    #[test]
    fn keyframes_intermediate_and_per_keyframe_easing() {
        let animation = Animation::keyframes(
            Keyframes::new()
                .at(0.0, |k| k.width(0.0))
                .at(0.5, |k| {
                    k.width(100.0).easing(Easing::Steps(2, StepPosition::End))
                })
                .at(1.0, |k| k.width(200.0)),
            1000.0,
        )
        .easing(Easing::Linear)
        .fill_mode(FillMode::Both);
        let base = base_width(0.0);

        // Primer intervalo: easing global linear, 25% → 50.
        let values = sample(&animation, 250.0, &base).expect("activa");
        assert!((px(&values, AnimProp::Width) - 50.0).abs() < 0.001);

        // Segundo intervalo: el steps del keyframe 50% manda (0.6 → 0.5).
        let values = sample(&animation, 800.0, &base).expect("activa");
        assert!((px(&values, AnimProp::Width) - 150.0).abs() < 0.001);
    }

    #[test]
    fn implicit_endpoints_use_base_values() {
        let only_middle =
            Animation::keyframes(Keyframes::new().at(0.5, |k| k.width(100.0)), 1000.0)
                .easing(Easing::Linear)
                .fill_mode(FillMode::Both);
        let base = base_width(20.0);

        let start = sample(&only_middle, 0.0, &base).expect("fill backwards");
        assert!((px(&start, AnimProp::Width) - 20.0).abs() < 0.001);
        let middle = sample(&only_middle, 500.0, &base).expect("activa");
        assert!((px(&middle, AnimProp::Width) - 100.0).abs() < 0.001);
        let end = sample(&only_middle, 1000.0, &base).expect("fill forwards");
        assert!((px(&end, AnimProp::Width) - 20.0).abs() < 0.001);

        // Solo 100% definido: el 0% implícito toma el valor base.
        let only_end = Animation::keyframes(Keyframes::new().at(1.0, |k| k.width(100.0)), 1000.0)
            .easing(Easing::Linear);
        let half = sample(&only_end, 500.0, &base).expect("activa");
        assert!((px(&half, AnimProp::Width) - 60.0).abs() < 0.001);
    }

    #[test]
    fn positive_and_negative_delay_follow_css_phases() {
        let delayed = linear_width(100.0, 300.0, 1000.0)
            .delay(500.0)
            .fill_mode(FillMode::Both);
        let base = base_width(100.0);

        let before = sample(&delayed, 100.0, &base).expect("backwards");
        assert!((px(&before, AnimProp::Width) - 100.0).abs() < 0.001);
        let active_start = sample(&delayed, 500.0, &base).expect("activa en 0%");
        assert!((px(&active_start, AnimProp::Width) - 100.0).abs() < 0.001);
        let half = sample(&delayed, 1000.0, &base).expect("activa");
        assert!((px(&half, AnimProp::Width) - 200.0).abs() < 0.001);

        let advanced = linear_width(100.0, 300.0, 1000.0).delay(-500.0);
        let half = sample(&advanced, 0.0, &base).expect("arranca a mitad");
        assert!((px(&half, AnimProp::Width) - 200.0).abs() < 0.001);
    }

    #[test]
    fn fractional_iterations_and_fill_forwards() {
        let animation = linear_width(0.0, 100.0, 1000.0)
            .iterations(Iterations::Count(2.5))
            .fill_mode(FillMode::Forwards);
        let base = base_width(0.0);

        let active = sample(&animation, 2250.0, &base).expect("activa");
        assert!((px(&active, AnimProp::Width) - 25.0).abs() < 0.001);
        let after = sample(&animation, 2500.0, &base).expect("fill forwards");
        assert!((px(&after, AnimProp::Width) - 50.0).abs() < 0.001);
    }

    #[test]
    fn directions_apply_iteration_parity() {
        let base = base_width(0.0);
        let build = |direction| {
            linear_width(0.0, 100.0, 1000.0)
                .iterations(Iterations::Count(2.0))
                .direction(direction)
        };

        let normal = sample(&build(Direction::Normal), 1250.0, &base).expect("activa");
        assert!((px(&normal, AnimProp::Width) - 25.0).abs() < 0.001);

        let reverse = sample(&build(Direction::Reverse), 1250.0, &base).expect("activa");
        assert!((px(&reverse, AnimProp::Width) - 75.0).abs() < 0.001);

        let alternate = sample(&build(Direction::Alternate), 1250.0, &base).expect("activa");
        assert!((px(&alternate, AnimProp::Width) - 75.0).abs() < 0.001);

        let alternate_reverse =
            sample(&build(Direction::AlternateReverse), 1250.0, &base).expect("activa");
        assert!((px(&alternate_reverse, AnimProp::Width) - 25.0).abs() < 0.001);
    }

    #[test]
    fn fill_modes_control_before_and_after() {
        let base = base_width(0.0);
        let build = |fill| {
            linear_width(0.0, 100.0, 1000.0)
                .delay(1000.0)
                .fill_mode(fill)
        };

        for fill in [FillMode::None, FillMode::Forwards] {
            assert!(
                sample(&build(fill), 500.0, &base).is_none(),
                "{fill:?} before"
            );
        }
        for fill in [FillMode::Backwards, FillMode::Both] {
            let values = sample(&build(fill), 500.0, &base).expect("before con fill");
            assert!(px(&values, AnimProp::Width).abs() < 0.001);
        }

        for fill in [FillMode::None, FillMode::Backwards] {
            assert!(
                sample(&build(fill), 3000.0, &base).is_none(),
                "{fill:?} after"
            );
        }
        for fill in [FillMode::Forwards, FillMode::Both] {
            let values = sample(&build(fill), 3000.0, &base).expect("after con fill");
            assert!((px(&values, AnimProp::Width) - 100.0).abs() < 0.001);
        }
    }

    #[test]
    fn color_interpolation_is_linear_per_channel() {
        let value = AnimValue::Color([0.0, 0.2, 0.4, 1.0])
            .interpolate(AnimValue::Color([1.0, 0.6, 0.8, 0.0]), 0.5);
        match value {
            AnimValue::Color(channels) => {
                for (actual, expected) in channels.iter().zip([0.5, 0.4, 0.6, 0.5]) {
                    assert!(
                        (*actual - expected).abs() < 1e-6,
                        "canal {actual} != {expected}"
                    );
                }
            }
            AnimValue::Px(_) => panic!("se esperaba Color"),
            AnimValue::Number(_) => panic!("se esperaba Color"),
            AnimValue::Shadows(_) => panic!("se esperaba Color"),
            AnimValue::Filters(_) => panic!("se esperaba Color"),
            AnimValue::ClipPath(_) => panic!("se esperaba Color"),
        }
    }

    #[test]
    fn number_interpolation_is_linear_and_builders_add_phase_3a_props() {
        assert_eq!(
            AnimValue::Number(1.0).interpolate(AnimValue::Number(3.0), 0.25),
            AnimValue::Number(1.5)
        );
        let keyframes = Keyframes::new()
            .at(0.0, |k| {
                k.radius(4.0)
                    .padding(8.0)
                    .margin_x(2.0)
                    .translate(10.0, 20.0)
                    .scale(1.5)
            })
            .at(1.0, |k| k.radius(12.0).scale_xy(2.0, 3.0));
        let props = keyframes.animated_props();
        for prop in [
            AnimProp::Radius,
            AnimProp::PaddingTop,
            AnimProp::PaddingRight,
            AnimProp::PaddingBottom,
            AnimProp::PaddingLeft,
            AnimProp::MarginLeft,
            AnimProp::MarginRight,
            AnimProp::TranslateX,
            AnimProp::TranslateY,
            AnimProp::ScaleX,
            AnimProp::ScaleY,
        ] {
            assert!(props.contains(&prop), "falta {prop:?}");
        }
    }

    #[test]
    fn opacity_builder_and_interpolation_use_number() {
        let animation = Animation::keyframes(
            Keyframes::new()
                .at(0.0, |k| k.opacity(0.0))
                .at(1.0, |k| k.opacity(1.0)),
            1000.0,
        )
        .easing(Easing::Linear);
        let base = vec![(AnimProp::Opacity, AnimValue::Number(1.0))];
        let half = sample(&animation, 500.0, &base).expect("activa");
        let (_, value) = half
            .iter()
            .find(|(prop, _)| *prop == AnimProp::Opacity)
            .expect("opacity presente");
        assert_eq!(value, &AnimValue::Number(0.5));

        let at_end = Animation::to(500.0).opacity(0.25);
        let props = at_end.keyframes_value().animated_props();
        assert_eq!(props, vec![AnimProp::Opacity]);
    }

    #[test]
    fn phase_8_builders_add_3d_props() {
        let keyframes = Keyframes::new().at(0.0, |k| {
            k.rotate_x(10.0)
                .rotate_y(20.0)
                .translate_z(30.0)
                .scale_z(1.5)
                .perspective(800.0)
                .perspective_fn(600.0)
        });
        let props = keyframes.animated_props();
        for prop in [
            AnimProp::RotateX,
            AnimProp::RotateY,
            AnimProp::TranslateZ,
            AnimProp::ScaleZ,
            AnimProp::Perspective,
            AnimProp::PerspectiveFn,
        ] {
            assert!(props.contains(&prop), "falta {prop:?}");
        }

        let animation = Animation::to(500.0)
            .rotate_y(180.0)
            .translate_z(10.0)
            .perspective(900.0)
            .perspective_fn(700.0);
        assert_eq!(
            animation.keyframes_value().animated_props(),
            vec![
                AnimProp::RotateY,
                AnimProp::TranslateZ,
                AnimProp::Perspective,
                AnimProp::PerspectiveFn,
            ]
        );
    }

    #[test]
    fn phases_respect_delay_and_iterations() {
        let animation = linear_width(0.0, 1.0, 1000.0)
            .delay(100.0)
            .iterations(Iterations::Count(2.0));
        assert_eq!(phase(&animation, 50.0), AnimationPhase::Before);
        assert_eq!(phase(&animation, 100.0), AnimationPhase::Active);
        assert_eq!(phase(&animation, 2099.0), AnimationPhase::Active);
        assert_eq!(phase(&animation, 2100.0), AnimationPhase::After);

        let infinite = linear_width(0.0, 1.0, 1000.0).iterations(Iterations::Infinite);
        assert_eq!(phase(&infinite, 1_000_000.0), AnimationPhase::Active);
    }

    #[test]
    fn spring_presets_cover_subcritical_critical_and_overdamped() {
        let wobbly = Spring::wobbly();
        assert_eq!(wobbly.sample(0.0), 0.0);
        assert_eq!(wobbly.sample(1.0), 1.0);
        assert!(
            wobbly.sample(0.2) > 1.0,
            "un resorte subamortiguado debe rebotar: {}",
            wobbly.sample(0.2)
        );

        let critical = Spring::new(100.0, 20.0, 1.0, 0.0);
        let critical_half = critical.sample(0.5);
        assert!(
            (critical_half - 0.8591).abs() < 1e-3,
            "crítico {critical_half}"
        );

        let overdamped = Spring::new(100.0, 40.0, 1.0, 0.0);
        let overdamped_half = overdamped.sample(0.5);
        assert!(
            (overdamped_half - 0.9659).abs() < 1e-3,
            "sobreamortiguado {overdamped_half}"
        );
        assert!(overdamped.sample(0.25) < overdamped.sample(0.5));

        let settle = wobbly.settle_duration_ms();
        assert!((settle - 1151.29).abs() < 1.0, "settle {settle}");
        assert_eq!(spring_settle_duration_ms(wobbly), settle);
    }

    #[test]
    fn spring_extreme_finite_params_stay_finite_or_fall_back_linear() {
        for spring in [
            Spring::new(f32::MAX, f32::MAX, f32::MAX, f32::MAX),
            Spring::new(f32::MAX, 0.0, f32::MIN_POSITIVE, 0.0),
            Spring::new(f32::MIN_POSITIVE, f32::MAX, f32::MIN_POSITIVE, 0.0),
        ] {
            assert!(spring.settle_duration_ms().is_finite());
            for step in 0..=100 {
                let t = step as f32 / 100.0;
                let value = Easing::Spring(spring).sample(t);
                assert!(value.is_finite(), "spring no finito en t={t}: {value}");
            }
        }
    }

    #[test]
    fn spring_overshoots_in_px_and_clamps_color_channels() {
        let animation = Animation::keyframes(
            Keyframes::new()
                .at(0.0, |k| k.width(0.0))
                .at(1.0, |k| k.width(100.0)),
            1000.0,
        )
        .easing(Easing::spring_with(Spring::wobbly()))
        .spring_duration();
        let base = base_width(0.0);
        let mid =
            sample(&animation, animation.effective_duration_ms() * 0.2, &base).expect("activa");
        assert!(
            px(&mid, AnimProp::Width) > 100.0,
            "el resorte debe sobrepasar el destino en px: {}",
            px(&mid, AnimProp::Width)
        );

        let color = AnimValue::Color([0.0, 0.2, 0.4, 1.0])
            .interpolate(AnimValue::Color([1.0, 1.0, 1.0, 1.0]), 1.5);
        match color {
            AnimValue::Color(channels) => {
                for channel in &channels[..3] {
                    assert_eq!(*channel, 1.0, "los canales se recortan a 1");
                }
            }
            other => panic!("se esperaba Color: {other:?}"),
        }
    }

    #[test]
    fn choreography_resolves_then_with_and_stagger_start_times() {
        let widget = WidgetId::dangling();
        let animation = || Animation::to(1000.0).width(300.0).easing(Easing::Linear);
        let choreography = Choreography::new()
            .then(widget, animation())
            .with(widget, animation())
            .then(widget, animation())
            .stagger(&[widget, widget], animation(), 100.0)
            .delay(50.0);

        let (resolved, total) = choreography.resolve();
        let delays: Vec<f32> = resolved
            .iter()
            .map(|(_, animation)| animation.delay_ms())
            .collect();
        assert_eq!(delays, vec![50.0, 50.0, 1050.0, 2050.0, 2150.0]);
        assert_eq!(total, 3100.0, "secuencia sin retardo global");
        assert_eq!(choreography.total_duration_ms(), 3150.0);
    }

    fn color_of(value: AnimValue) -> [f32; 4] {
        match value {
            AnimValue::Color(channels) => channels,
            other => panic!("se esperaba Color: {other:?}"),
        }
    }

    #[test]
    fn srgb_is_still_the_default_and_bit_exact() {
        let a = AnimValue::Color([0.0, 0.2, 0.4, 1.0]);
        let b = AnimValue::Color([1.0, 0.6, 0.8, 0.0]);
        let legacy = color_of(a.clone().interpolate(b.clone(), 0.5));
        let explicit = color_of(a.interpolate_in(b, 0.5, ColorSpace::Srgb));
        // Bit a bit igual a la fórmula histórica `a + (b - a) * t` por canal.
        let historic = [0.0f32, 0.2, 0.4, 1.0]
            .iter()
            .zip([1.0f32, 0.6, 0.8, 0.0])
            .map(|(a, b)| a + (b - a) * 0.5)
            .collect::<Vec<_>>();
        assert_eq!(legacy.to_vec(), historic);
        assert_eq!(legacy, explicit);
    }

    #[test]
    fn oklab_midpoint_red_blue_matches_reference_value() {
        let value = color_of(AnimValue::Color([1.0, 0.0, 0.0, 1.0]).interpolate_in(
            AnimValue::Color([0.0, 0.0, 1.0, 1.0]),
            0.5,
            ColorSpace::Oklab,
        ));
        // Oklab (Ottosson): punto medio (0.5400, 0.0962, -0.0928) → sRGB
        // codificado (0.5504, 0.3256, 0.6365), calculado con las matrices de
        // referencia.
        let expected = [0.5504, 0.3256, 0.6365];
        for (actual, expected) in value[..3].iter().zip(expected) {
            assert!(
                (actual - expected).abs() < 0.01,
                "oklab mitad rojo→azul: {actual} != {expected}"
            );
        }
        assert!((value[3] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn oklch_hue_shorter_longer_increasing_and_decreasing() {
        let shorter = interpolate_hue(350.0, 10.0, 0.5, HueInterpolation::Shorter);
        let longer = interpolate_hue(350.0, 10.0, 0.5, HueInterpolation::Longer);
        assert!(
            (shorter - 360.0).abs() < 1e-4,
            "shorter 350→10 cruza 0: {shorter}"
        );
        assert!((longer - 180.0).abs() < 1e-4, "longer da 180: {longer}");
        let increasing = interpolate_hue(350.0, 10.0, 0.5, HueInterpolation::Increasing);
        let decreasing = interpolate_hue(350.0, 10.0, 0.5, HueInterpolation::Decreasing);
        assert!((increasing - 360.0).abs() < 1e-4);
        assert!((decreasing - 180.0).abs() < 1e-4);

        let backwards = interpolate_hue(10.0, 350.0, 0.5, HueInterpolation::Shorter);
        assert!(
            backwards.abs() < 1e-4,
            "10→350 shorter termina en 0: {backwards}"
        );
    }

    #[test]
    fn oklch_powerless_hue_adopts_the_chromatic_color() {
        let value = color_of(AnimValue::Color([0.5, 0.5, 0.5, 1.0]).interpolate_in(
            AnimValue::Color([1.0, 0.0, 0.0, 1.0]),
            0.5,
            ColorSpace::Oklch {
                hue: HueInterpolation::Shorter,
            },
        ));
        let lch = oklch_from_srgb(value);
        assert!(lch[1] > 0.01, "el punto medio conserva chroma: {lch:?}");
        assert!(
            (lch[2] - 29.23).abs() < 1.0,
            "el tono powerless adopta el del rojo: {lch:?}"
        );
    }

    #[test]
    fn non_srgb_color_spaces_premultiply_alpha() {
        // Rojo opaco → azul transparente: a mitad de alfa el resultado debe
        // seguir siendo rojo (canales premultiplicados), no violeta.
        let value = color_of(AnimValue::Color([1.0, 0.0, 0.0, 1.0]).interpolate_in(
            AnimValue::Color([0.0, 0.0, 1.0, 0.0]),
            0.5,
            ColorSpace::Oklab,
        ));
        assert!(
            (value[0] - 1.0).abs() < 0.01,
            "rojo premultiplicado: {value:?}"
        );
        assert!(value[2].abs() < 0.01, "sin azul premultiplicado: {value:?}");
        assert!((value[3] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn animation_color_space_reaches_sampling() {
        let animation = Animation::keyframes(
            Keyframes::new()
                .at(0.0, |k| k.background([1.0, 0.0, 0.0, 1.0]))
                .at(1.0, |k| k.background([0.0, 0.0, 1.0, 1.0])),
            1000.0,
        )
        .easing(Easing::Linear)
        .color_space(ColorSpace::Oklab);
        let values = sample(&animation, 500.0, &[]).expect("activa");
        let (_, value) = values
            .iter()
            .find(|(prop, _)| *prop == AnimProp::Background)
            .expect("fondo");
        let channels = color_of(value.clone());
        assert!((channels[0] - 0.5504).abs() < 0.01, "{channels:?}");
    }

    fn shadows(value: AnimValue) -> Vec<BoxShadow> {
        match value {
            AnimValue::Shadows(list) => list,
            other => panic!("se esperaban Shadows: {other:?}"),
        }
    }

    fn clip_path(value: AnimValue) -> ClipPath {
        match value {
            AnimValue::ClipPath(path) => path,
            other => panic!("se esperaba ClipPath: {other:?}"),
        }
    }

    #[test]
    fn clip_path_interpolates_matching_shapes() {
        let inset = clip_path(
            AnimValue::ClipPath(ClipPath::Inset {
                insets: [0.0; 4],
                radius: 0.0,
            })
            .interpolate(
                AnimValue::ClipPath(ClipPath::Inset {
                    insets: [10.0, 20.0, 30.0, 40.0],
                    radius: 8.0,
                }),
                0.5,
            ),
        );
        assert_eq!(
            inset,
            ClipPath::Inset {
                insets: [5.0, 10.0, 15.0, 20.0],
                radius: 4.0,
            }
        );

        let circle = clip_path(
            AnimValue::ClipPath(ClipPath::Circle {
                radius: 10.0,
                center: [0.0, 0.0],
            })
            .interpolate(
                AnimValue::ClipPath(ClipPath::Circle {
                    radius: 30.0,
                    center: [10.0, 20.0],
                }),
                0.25,
            ),
        );
        assert_eq!(
            circle,
            ClipPath::Circle {
                radius: 15.0,
                center: [2.5, 5.0],
            }
        );

        let ellipse = clip_path(
            AnimValue::ClipPath(ClipPath::Ellipse {
                radii: [10.0, 20.0],
                center: [0.0, 0.0],
            })
            .interpolate(
                AnimValue::ClipPath(ClipPath::Ellipse {
                    radii: [30.0, 40.0],
                    center: [10.0, 10.0],
                }),
                0.5,
            ),
        );
        assert_eq!(
            ellipse,
            ClipPath::Ellipse {
                radii: [20.0, 30.0],
                center: [5.0, 5.0],
            }
        );
    }

    #[test]
    fn polygon_clip_paths_interpolate_pointwise_or_switch_at_half() {
        let from = ClipPath::Polygon(vec![[0.0, 0.0], [10.0, 0.0], [0.0, 10.0]]);
        let to = ClipPath::Polygon(vec![[10.0, 10.0], [20.0, 10.0], [10.0, 20.0]]);
        let midpoint = clip_path(
            AnimValue::ClipPath(from.clone()).interpolate(AnimValue::ClipPath(to.clone()), 0.5),
        );
        assert_eq!(
            midpoint,
            ClipPath::Polygon(vec![[5.0, 5.0], [15.0, 5.0], [5.0, 15.0]])
        );

        let other_len = ClipPath::Polygon(vec![[0.0, 0.0], [1.0, 1.0]]);
        let below = clip_path(
            AnimValue::ClipPath(from.clone())
                .interpolate(AnimValue::ClipPath(other_len.clone()), 0.49),
        );
        let above = clip_path(
            AnimValue::ClipPath(from.clone())
                .interpolate(AnimValue::ClipPath(other_len.clone()), 0.5),
        );
        assert_eq!(below, from);
        assert_eq!(above, other_len);

        let different = ClipPath::Circle {
            radius: 5.0,
            center: [1.0, 1.0],
        };
        assert_eq!(
            clip_path(
                AnimValue::ClipPath(from.clone())
                    .interpolate(AnimValue::ClipPath(different.clone()), 0.2)
            ),
            from
        );
        assert_eq!(
            clip_path(
                AnimValue::ClipPath(from).interpolate(AnimValue::ClipPath(different.clone()), 0.5)
            ),
            different
        );
    }

    #[test]
    fn clip_path_builders_set_the_property() {
        let keyframe = KeyframeBuilder::new().clip_path(ClipPath::Circle {
            radius: 4.0,
            center: [1.0, 2.0],
        });
        assert_eq!(
            keyframe.properties,
            vec![(
                AnimProp::ClipPath,
                AnimValue::ClipPath(ClipPath::Circle {
                    radius: 4.0,
                    center: [1.0, 2.0],
                }),
            )]
        );
        let animation = Animation::to(100.0).clip_path(ClipPath::Inset {
            insets: [1.0, 2.0, 3.0, 4.0],
            radius: 5.0,
        });
        let frame = animation
            .keyframes
            .frames
            .iter()
            .find(|frame| frame.offset == 1.0)
            .expect("keyframe 100%");
        assert_eq!(
            frame.properties,
            vec![(
                AnimProp::ClipPath,
                AnimValue::ClipPath(ClipPath::Inset {
                    insets: [1.0, 2.0, 3.0, 4.0],
                    radius: 5.0,
                }),
            )]
        );
    }

    #[test]
    fn shadow_lists_interpolate_pairwise_when_lengths_match() {
        let from = BoxShadow::new([0.0, 0.0], 4.0, 0.0, [1.0, 0.0, 0.0, 1.0]);
        let to = BoxShadow::new([10.0, 20.0], 12.0, 4.0, [0.0, 0.0, 1.0, 1.0]);
        let list =
            shadows(AnimValue::Shadows(vec![from]).interpolate(AnimValue::Shadows(vec![to]), 0.5));
        assert_eq!(list.len(), 1);
        let shadow = list[0];
        assert!((shadow.offset[0] - 5.0).abs() < 1e-6);
        assert!((shadow.offset[1] - 10.0).abs() < 1e-6);
        assert!((shadow.blur - 8.0).abs() < 1e-6);
        assert!((shadow.spread - 2.0).abs() < 1e-6);
        assert!((shadow.color[0] - 0.5).abs() < 1e-6);
        assert!((shadow.color[2] - 0.5).abs() < 1e-6);
        assert!(!shadow.inset);
    }

    #[test]
    fn shorter_shadow_list_is_padded_with_transparent_same_inset() {
        let only = BoxShadow::new([0.0, 0.0], 4.0, 0.0, [0.0, 0.0, 0.0, 1.0]);
        let first = BoxShadow::new([0.0, 0.0], 0.0, 0.0, [1.0, 1.0, 1.0, 1.0]);
        let second = BoxShadow::new([8.0, 8.0], 10.0, 2.0, [0.0, 1.0, 0.0, 0.5]).inset();
        let list = shadows(
            AnimValue::Shadows(vec![only])
                .interpolate(AnimValue::Shadows(vec![first, second]), 0.5),
        );
        assert_eq!(list.len(), 2);
        assert!((list[0].blur - 2.0).abs() < 1e-6);
        assert!((list[0].color[0] - 0.5).abs() < 1e-6);
        assert!((list[0].color[3] - 1.0).abs() < 1e-6);
        // El relleno transparente hereda el `inset` de su pareja.
        assert!(list[1].inset);
        assert!((list[1].offset[0] - 4.0).abs() < 1e-6);
        assert!((list[1].blur - 5.0).abs() < 1e-6);
        assert!((list[1].spread - 1.0).abs() < 1e-6);
        assert!((list[1].color[1] - 0.5).abs() < 1e-6);
        assert!((list[1].color[3] - 0.25).abs() < 1e-6);
    }

    #[test]
    fn inset_mismatch_jumps_discretely_at_half() {
        let outer = BoxShadow::new([0.0, 0.0], 0.0, 0.0, [0.0, 0.0, 0.0, 1.0]);
        let inner = BoxShadow::new([0.0, 0.0], 0.0, 0.0, [1.0, 1.0, 1.0, 1.0]).inset();
        let at = |t: f32| {
            shadows(AnimValue::Shadows(vec![outer]).interpolate(AnimValue::Shadows(vec![inner]), t))
                [0]
        };
        assert_eq!(at(0.49), outer);
        assert_eq!(at(0.5), inner);
    }

    fn filters(value: AnimValue) -> Vec<FilterFn> {
        match value {
            AnimValue::Filters(list) => list,
            AnimValue::Px(_)
            | AnimValue::Number(_)
            | AnimValue::Color(_)
            | AnimValue::Shadows(_)
            | AnimValue::ClipPath(_) => panic!("se esperaba Filters"),
        }
    }

    #[test]
    fn filter_lists_interpolate_pairwise_when_functions_match() {
        let from = vec![
            FilterFn::Blur(2.0),
            FilterFn::Brightness(0.5),
            FilterFn::DropShadow {
                offset: [0.0, 0.0],
                blur: 2.0,
                color: [1.0, 0.0, 0.0, 1.0],
            },
        ];
        let to = vec![
            FilterFn::Blur(4.0),
            FilterFn::Brightness(1.5),
            FilterFn::DropShadow {
                offset: [10.0, 20.0],
                blur: 6.0,
                color: [0.0, 0.0, 1.0, 1.0],
            },
        ];
        let list = filters(AnimValue::Filters(from).interpolate(AnimValue::Filters(to), 0.5));
        assert_eq!(list.len(), 3);
        assert_eq!(list[0], FilterFn::Blur(3.0));
        assert_eq!(list[1], FilterFn::Brightness(1.0));
        match list[2] {
            FilterFn::DropShadow {
                offset,
                blur,
                color,
            } => {
                assert!((offset[0] - 5.0).abs() < 1e-6);
                assert!((offset[1] - 10.0).abs() < 1e-6);
                assert!((blur - 4.0).abs() < 1e-6);
                assert!((color[0] - 0.5).abs() < 1e-6);
                assert!((color[2] - 0.5).abs() < 1e-6);
            }
            other => panic!("se esperaba DropShadow: {other:?}"),
        }
    }

    #[test]
    fn shorter_filter_list_is_padded_with_identity_values() {
        let list = filters(AnimValue::Filters(vec![FilterFn::Blur(2.0)]).interpolate(
            AnimValue::Filters(vec![FilterFn::Blur(4.0), FilterFn::Opacity(0.5)]),
            0.5,
        ));
        assert_eq!(list, vec![FilterFn::Blur(3.0), FilterFn::Opacity(0.75)]);
    }

    #[test]
    fn incompatible_filter_lists_jump_discretely_at_half() {
        let from = vec![FilterFn::Blur(1.0)];
        let to = vec![FilterFn::Brightness(2.0)];
        let at = |t: f32| {
            filters(AnimValue::Filters(from.clone()).interpolate(AnimValue::Filters(to.clone()), t))
        };
        assert_eq!(at(0.49), from);
        assert_eq!(at(0.5), to);
    }

    #[test]
    fn empty_filter_lists_stay_empty() {
        assert_eq!(
            filters(
                AnimValue::Filters(Vec::new()).interpolate(AnimValue::Filters(Vec::new()), 0.5)
            ),
            Vec::<FilterFn>::new()
        );
    }
}
