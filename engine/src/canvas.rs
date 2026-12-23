//! Canvas (Fase 13): buffers de segmentos de línea dibujados dentro de un
//! widget. La app escribe líneas (coords locales del canvas en px) y el
//! renderer las escala al rect del widget y las sube a GPU cuando la
//! generación cambia. Caso de uso: waveforms de audio, grillas, marcadores.
//!
//! Este módulo es deliberadamente CPU-only y sin dependencias: no toca `wgpu`
//! ni conoce el rect final del widget. Las líneas viven en **coordenadas
//! locales** de un espacio lógico de `width`×`height` px; el renderer aplica
//! el mismo mapeo lineal que usa para los píxeles de una textura
//! ([`crate::texture`]) para llevarlas al rect del widget. Así, un canvas de
//! `1000`×`200` dibujado en un widget de `500`×`100` se ve exactamente igual
//! que si se hubiera dibujado a la mitad de resolución.
//!
//! ## Modelo
//!
//! * [`CanvasStore`] es el dueño de los buffers (igual que
//!   [`crate::texture::TextureStore`] lo es de los píxeles). Vive DENTRO del
//!   `WidgetTree`; el renderer lo consulta en draw time.
//! * Cada canvas tiene una **generación** que arranca en 1 al reservarlo y se
//!   incrementa en cada [`CanvasStore::set_lines`]. El renderer guarda su
//!   propia copia por [`CanvasHandle`] y re-sube a GPU solo si difiere.
//! * Los handles son **monotónicos y no reutilizables**: tras
//!   [`CanvasStore::remove`], un `CanvasHandle` viejo jamás apunta a un canvas
//!   nuevo. Un handle obsoleto se comporta como inexistente
//!   ([`CanvasStore::buffer`] → `None`, [`CanvasStore::generation`] → 0), y
//!   escribirle líneas es un error de contrato (panic, coherente con el
//!   `upload` de texturas y con los ids obsoletos de `tree`).
//!
//! ## Uso típico
//!
//! ```no_run
//! use engine::canvas::{CanvasBuffer, CanvasLine, CanvasStore};
//!
//! let mut store = CanvasStore::new();
//! let handle = store.create(); // buffer 0×0, sin líneas
//!
//! // ... la app decodifica audio y arma la waveform ...
//! let mut lines = Vec::with_capacity(100);
//! for i in 0..100 {
//!     let x = i as f32 * 2.0 + 1.0;
//!     let amplitude = 10.0 + (i % 7) as f32 * 5.0;
//!     lines.push(CanvasLine {
//!         x1: x,
//!         y1: 100.0,
//!         x2: x,
//!         y2: 100.0 - amplitude,
//!         width: 1.0,
//!         color: [0.2, 0.9, 0.6, 1.0],
//!     });
//! }
//! store.set_lines(
//!     handle,
//!     CanvasBuffer {
//!         width: 200.0,
//!         height: 100.0,
//!         lines,
//!     },
//! );
//! // El renderer ve generation(handle) == 2 y re-sube el canvas a GPU.
//! ```

use std::collections::HashMap;

/// Handle de canvas, único por almacén, NO reutilizable tras
/// [`CanvasStore::remove`].
///
/// `Copy`/`Hash` para poder guardarlo en `Paint`/escena y consultarlo en draw
/// time sin clonar. El constructor es privado: solo [`CanvasStore`] emite
/// handles, lo que garantiza que un id no puede inventarse ni "colarse" en
/// otro almacén de forma accidental (comparar ids de almacenes distintos no
/// tiene sentido, pero tampoco rompe nada: simplemente no existirán allí).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CanvasHandle {
    /// Contador interno del almacén que lo emitió. Monotónico: nunca se
    /// reutiliza, ni siquiera tras `remove`.
    id: u64,
}

impl CanvasHandle {
    /// Constructor para tests y uso interno del crate (fuera de CanvasStore).
    #[cfg_attr(not(test), allow(dead_code))] // usado por tests de scene.rs
    pub(crate) fn new(id: u64) -> Self {
        Self { id }
    }
}

/// Un segmento de línea en coords locales del canvas (px).
///
/// El renderer expande el segmento perpendicularmente según `width`, de modo
/// que `width` es el grosor final en px lógicos (no un radio). Un segmento
/// degenerado (`x1 == x2 && y1 == y2`) no dibuja nada.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CanvasLine {
    /// X del extremo inicial, en px locales del canvas.
    pub x1: f32,
    /// Y del extremo inicial, en px locales del canvas (Y crece hacia abajo).
    pub y1: f32,
    /// X del extremo final, en px locales del canvas.
    pub x2: f32,
    /// Y del extremo final, en px locales del canvas (Y crece hacia abajo).
    pub y2: f32,
    /// Grosor en px (el renderer expande perpendicular al segmento).
    pub width: f32,
    /// RGBA sRGB (0.0..=1.0 por canal).
    pub color: [f32; 4],
}

/// Buffer de un canvas: dimensiones lógicas + líneas. Las dimensiones definen
/// el mapeo buffer→rect del widget (el renderer escala linealmente).
///
/// El `Default` es un canvas `0`×`0` sin líneas: el contenido de un handle
/// recién reservado, antes del primer [`CanvasStore::set_lines`]. No se valida
/// que las líneas caigan dentro de `width`×`height`: el renderer recorta al
/// rect del widget, y permitir coordenadas fuera facilita overlays y
/// animaciones que entran/salen del área visible.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CanvasBuffer {
    /// Ancho lógico del canvas en px. `0.0` mientras no se haya fijado.
    pub width: f32,
    /// Alto lógico del canvas en px. `0.0` mientras no se haya fijado.
    pub height: f32,
    /// Segmentos de línea en coords locales del canvas.
    pub lines: Vec<CanvasLine>,
}

/// Estadísticas de CPU del almacén de canvases (diagnóstico).
///
/// Las llena [`CanvasStore::stats`] recorriendo los canvases vivos.
///
/// # Alcance
///
/// * Solo cuentan los SEGMENTOS propiedad del almacén (`Vec<CanvasLine>`):
///   NO incluyen la memoria total del proceso, la estructura del `HashMap`,
///   las dimensiones `f32` del buffer ni las copias en GPU del renderer.
/// * [`Self::payload_bytes`] usa la longitud LÓGICA de las líneas
///   (`lines.len() * size_of::<CanvasLine>()`); [`Self::reserved_bytes`] usa la
///   capacidad RESERVADA de sus `Vec` (`lines.capacity() *
///   size_of::<CanvasLine>()`), que puede ser mayor por crecimiento
///   amortizado o por un `Vec::with_capacity` del llamador.
///
/// Calcularlo es O(c) sobre los canvases vivos (la longitud/capacidad de cada
/// `Vec` es O(1)): es una operación EXPLÍCITA de diagnóstico, no pensada para
/// llamarse en cada frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CanvasStoreStats {
    /// Número de canvases vivos (mismo valor que [`CanvasStore::len`]).
    pub len: usize,
    /// Suma de segmentos de línea de los canvases vivos.
    pub line_count: usize,
    /// Suma de bytes lógicos ocupados por los segmentos
    /// (`lines.len() * size_of::<CanvasLine>()`).
    pub payload_bytes: usize,
    /// Suma de bytes reservados por los `Vec` de líneas
    /// (`lines.capacity() * size_of::<CanvasLine>()`), ≥
    /// [`Self::payload_bytes`].
    pub reserved_bytes: usize,
}

/// Almacén CPU de canvases. Propiedad del `WidgetTree` (como
/// [`crate::texture::TextureStore`]); el renderer lo consulta en draw time.
///
/// Cada entrada guarda el buffer y la generación. `next_id` es monotónico: los
/// ids no se reutilizan nunca, así que un handle eliminado no puede "revivir"
/// apuntando a un canvas posterior.
#[derive(Debug)]
pub struct CanvasStore {
    /// Buffer + generación por handle. `HashMap` porque los ids son densos
    /// pero pueden eliminarse en cualquier orden (no vale un `Vec` indexado).
    canvases: HashMap<CanvasHandle, (CanvasBuffer, u32)>,
    /// Siguiente id a emitir. Nunca decrece ni se reutiliza.
    next_id: u64,
}

impl CanvasStore {
    /// Crea un almacén vacío.
    pub fn new() -> Self {
        Self {
            canvases: HashMap::new(),
            next_id: 0,
        }
    }

    /// Reserva un handle con buffer vacío (0×0). El primer
    /// [`Self::set_lines`] lo llena.
    ///
    /// La generación inicial es 1; el primer [`Self::set_lines`] la deja en 2.
    pub fn create(&mut self) -> CanvasHandle {
        let handle = CanvasHandle { id: self.next_id };
        self.next_id += 1;
        self.canvases.insert(handle, (CanvasBuffer::default(), 1));
        handle
    }

    /// Reemplaza el buffer completo (líneas y dimensiones). Bump de generación.
    ///
    /// # Panics
    ///
    /// Si `handle` no existe en este almacén (nunca emitido, o emitido y luego
    /// eliminado): los handles obsoletos no resucitan canvases.
    pub fn set_lines(&mut self, handle: CanvasHandle, buffer: CanvasBuffer) {
        let Some((slot, generation)) = self.canvases.get_mut(&handle) else {
            panic!("set_lines sobre CanvasHandle inexistente o eliminado: {handle:?}");
        };
        *slot = buffer;
        *generation += 1;
    }

    /// Generación del canvas (bump por [`Self::set_lines`]). El renderer
    /// compara su copia para decidir re-subida a GPU. 0 para handles
    /// inexistentes.
    pub fn generation(&self, handle: CanvasHandle) -> u32 {
        self.canvases
            .get(&handle)
            .map_or(0, |(_, generation)| *generation)
    }

    /// Líneas actuales del canvas, o `None` si el handle no existe (nunca
    /// emitido o eliminado).
    pub fn lines(&self, handle: CanvasHandle) -> Option<&[CanvasLine]> {
        self.canvases
            .get(&handle)
            .map(|(buffer, _)| buffer.lines.as_slice())
    }

    /// Buffer completo (dimensiones + líneas) del canvas, o `None` si el
    /// handle no existe (nunca emitido o eliminado).
    pub fn buffer(&self, handle: CanvasHandle) -> Option<&CanvasBuffer> {
        self.canvases.get(&handle).map(|(buffer, _)| buffer)
    }

    /// Elimina el canvas y devuelve su buffer (para reutilizar las líneas, por
    /// ejemplo). El handle queda muerto para siempre: no se reasigna.
    pub fn remove(&mut self, handle: CanvasHandle) -> Option<CanvasBuffer> {
        self.canvases.remove(&handle).map(|(buffer, _)| buffer)
    }

    /// Número de canvases vivos.
    pub fn len(&self) -> usize {
        self.canvases.len()
    }

    /// `true` si no hay ningún canvas vivo.
    pub fn is_empty(&self) -> bool {
        self.canvases.is_empty()
    }

    /// Estadísticas de CPU del almacén (ver [`CanvasStoreStats`]).
    ///
    /// Recorre los canvases vivos sumando segmentos y bytes de sus
    /// `Vec<CanvasLine>` (longitud lógica y capacidad reservada). Es O(c) con
    /// c = [`Self::len`] (no recorre las líneas una a una): operación
    /// EXPLÍCITA de diagnóstico, no debe llamarse en cada frame. NO mide
    /// memoria total del proceso ni copias GPU.
    #[must_use]
    pub fn stats(&self) -> CanvasStoreStats {
        let line_bytes = std::mem::size_of::<CanvasLine>();
        let mut line_count = 0;
        let mut payload_bytes = 0;
        let mut reserved_bytes = 0;
        for (buffer, _) in self.canvases.values() {
            line_count += buffer.lines.len();
            payload_bytes += buffer.lines.len() * line_bytes;
            reserved_bytes += buffer.lines.capacity() * line_bytes;
        }
        CanvasStoreStats {
            len: self.canvases.len(),
            line_count,
            payload_bytes,
            reserved_bytes,
        }
    }
}

impl Default for CanvasStore {
    /// Almacén vacío, equivalente a [`CanvasStore::new`].
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// Línea vertical de prueba: de `(x, y_base)` hacia arriba `amplitude` px.
    fn barra_vertical(x: f32, y_base: f32, amplitude: f32) -> CanvasLine {
        CanvasLine {
            x1: x,
            y1: y_base,
            x2: x,
            y2: y_base - amplitude,
            width: 1.0,
            color: [0.2, 0.9, 0.6, 1.0],
        }
    }

    #[test]
    fn create_da_buffer_0x0_vacio() {
        let mut store = CanvasStore::new();
        let handle = store.create();

        let buffer = store
            .buffer(handle)
            .expect("el canvas recién creado existe");
        assert_eq!(buffer.width, 0.0);
        assert_eq!(buffer.height, 0.0);
        assert!(buffer.lines.is_empty());
        assert_eq!(store.lines(handle).map(|lines| lines.len()), Some(0));
        assert_eq!(store.generation(handle), 1);
        assert_eq!(store.len(), 1);
        assert!(!store.is_empty());
    }

    #[test]
    fn default_del_almacen_es_vacio() {
        let store = CanvasStore::default();
        assert!(store.is_empty());
        assert_eq!(store.len(), 0);
    }

    #[test]
    fn default_de_canvas_buffer_es_0x0_vacio() {
        let buffer = CanvasBuffer::default();
        assert_eq!(buffer.width, 0.0);
        assert_eq!(buffer.height, 0.0);
        assert!(buffer.lines.is_empty());
        assert_eq!(buffer, CanvasBuffer::default());
    }

    #[test]
    fn set_lines_refleja_lineas_y_bump_de_generacion() {
        let mut store = CanvasStore::new();
        let handle = store.create();
        assert_eq!(store.generation(handle), 1);

        let primera = CanvasLine {
            x1: 0.0,
            y1: 10.0,
            x2: 100.0,
            y2: 10.0,
            width: 2.0,
            color: [1.0, 0.0, 0.0, 1.0],
        };
        let segunda = CanvasLine {
            x1: 5.0,
            y1: 0.0,
            x2: 5.0,
            y2: 40.0,
            width: 1.5,
            color: [0.0, 1.0, 0.0, 0.5],
        };
        store.set_lines(
            handle,
            CanvasBuffer {
                width: 100.0,
                height: 40.0,
                lines: vec![primera, segunda],
            },
        );

        assert_eq!(store.generation(handle), 2);
        let buffer = store.buffer(handle).expect("el canvas sigue existiendo");
        assert_eq!(buffer.width, 100.0);
        assert_eq!(buffer.height, 40.0);
        assert_eq!(buffer.lines.len(), 2);
        assert_eq!(buffer.lines[0], primera);
        assert_eq!(buffer.lines[1], segunda);
        assert_eq!(store.lines(handle).map(|lines| lines.len()), Some(2));
        assert_eq!(store.len(), 1);

        // Un segundo set_lines reemplaza y vuelve a bumpear.
        store.set_lines(
            handle,
            CanvasBuffer {
                width: 10.0,
                height: 10.0,
                lines: vec![barra_vertical(1.0, 10.0, 4.0)],
            },
        );
        let buffer = store.buffer(handle).expect("el canvas sigue existiendo");
        assert_eq!(buffer.width, 10.0);
        assert_eq!(buffer.height, 10.0);
        assert_eq!(buffer.lines.len(), 1);
        assert_eq!(store.generation(handle), 3);
    }

    #[test]
    #[should_panic(expected = "inexistente o eliminado")]
    fn set_lines_sobre_handle_eliminado_hace_panic() {
        let mut store = CanvasStore::new();
        let handle = store.create();
        let removed = store.remove(handle);
        assert!(removed.is_some());
        // El handle está muerto: no debe resucitar el canvas.
        store.set_lines(handle, CanvasBuffer::default());
    }

    #[test]
    fn remove_elimina_y_el_handle_no_se_reutiliza() {
        let mut store = CanvasStore::new();
        let first = store.create();
        store.set_lines(
            first,
            CanvasBuffer {
                width: 80.0,
                height: 20.0,
                lines: vec![
                    barra_vertical(0.0, 20.0, 10.0),
                    barra_vertical(1.0, 20.0, 5.0),
                ],
            },
        );

        let removed = store.remove(first).expect("existía");
        assert_eq!(removed.width, 80.0);
        assert_eq!(removed.height, 20.0);
        assert_eq!(removed.lines.len(), 2);

        assert!(store.buffer(first).is_none());
        assert!(store.lines(first).is_none());
        assert_eq!(store.generation(first), 0);
        assert!(store.is_empty());

        // remove de un handle ya muerto: None, sin efectos.
        assert!(store.remove(first).is_none());
        assert!(store.is_empty());

        // create() posterior emite un handle NUEVO, distinto del removido.
        let second = store.create();
        assert_ne!(second, first);
        assert_eq!(store.generation(second), 1);
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn len_y_is_empty_siguen_altas_y_bajas() {
        let mut store = CanvasStore::new();
        assert!(store.is_empty());

        let a = store.create();
        let b = store.create();
        assert_eq!(store.len(), 2);
        assert!(!store.is_empty());

        store.remove(a);
        assert_eq!(store.len(), 1);
        assert!(!store.is_empty());

        store.remove(b);
        assert_eq!(store.len(), 0);
        assert!(store.is_empty());
    }

    #[test]
    fn cien_creates_dan_handles_distintos() {
        let mut store = CanvasStore::new();
        let mut seen = HashSet::new();
        for _ in 0..100 {
            let handle = store.create();
            assert!(seen.insert(handle), "handle duplicado: {handle:?}");
        }
        assert_eq!(seen.len(), 100);
        assert_eq!(store.len(), 100);
    }

    #[test]
    fn canvas_line_es_copy_y_partial_eq() {
        let line = barra_vertical(3.0, 50.0, 12.0);

        // Copy: usar la línea tras pasarla por valor no la mueve.
        let copied = line;
        assert_eq!(copied, line);

        // PartialEq: misma geometría y color == misma línea.
        assert_eq!(copied.color, line.color);
        assert_ne!(
            copied,
            barra_vertical(4.0, 50.0, 12.0),
            "distinta x => distinta línea"
        );

        // CanvasBuffer también es Clone/PartialEq (útil para diffs en tests).
        let buffer = CanvasBuffer {
            width: 10.0,
            height: 10.0,
            lines: vec![line],
        };
        assert_eq!(buffer.clone(), buffer);
    }

    #[test]
    fn waveform_de_cien_barras_verticales() {
        let mut store = CanvasStore::new();
        let handle = store.create();

        // 100 barras de 2 px de paso, base en y=100, amplitud variable 10..=64.
        let lines: Vec<CanvasLine> = (0..100)
            .map(|i| {
                let x = i as f32 * 2.0 + 1.0;
                let amplitude = 10.0 + (i % 7) as f32 * 9.0;
                barra_vertical(x, 100.0, amplitude)
            })
            .collect();

        store.set_lines(
            handle,
            CanvasBuffer {
                width: 200.0,
                height: 100.0,
                lines,
            },
        );

        let lines = store.lines(handle).expect("el canvas existe");
        assert_eq!(lines.len(), 100);
        assert_eq!(store.generation(handle), 2);

        // Cada barra es vertical (x1 == x2) y sube desde la base.
        for (i, line) in lines.iter().enumerate() {
            assert_eq!(line.x1, line.x2);
            assert_eq!(line.y1, 100.0);
            assert!(line.y2 < line.y1, "la barra {i} debe subir desde la base");
            assert_eq!(line.x1, i as f32 * 2.0 + 1.0);
        }
    }

    #[test]
    fn stats_de_almacen_vacio_son_cero() {
        let store = CanvasStore::new();
        let stats = store.stats();
        assert_eq!(stats.len, 0);
        assert_eq!(stats.line_count, 0);
        assert_eq!(stats.payload_bytes, 0);
        assert_eq!(stats.reserved_bytes, 0);
        assert_eq!(stats, CanvasStoreStats::default());
    }

    #[test]
    fn stats_siguen_altas_reemplazos_y_remove() {
        let mut store = CanvasStore::new();
        let line_bytes = std::mem::size_of::<CanvasLine>();
        let a = store.create(); // 0 líneas.
        let b = store.create();
        let c = store.create();
        store.set_lines(
            b,
            CanvasBuffer {
                width: 10.0,
                height: 10.0,
                lines: vec![barra_vertical(1.0, 10.0, 2.0); 3],
            },
        );
        store.set_lines(
            c,
            CanvasBuffer {
                width: 20.0,
                height: 20.0,
                lines: vec![barra_vertical(2.0, 20.0, 4.0); 5],
            },
        );

        let stats = store.stats();
        assert_eq!(stats.len, 3);
        assert_eq!(stats.line_count, 8);
        assert_eq!(stats.payload_bytes, 8 * line_bytes);
        assert!(
            stats.reserved_bytes >= stats.payload_bytes,
            "la capacidad reservada nunca es menor que el payload"
        );

        // Reemplazo a MENOS líneas: las stats reflejan el estado VIGENTE, no
        // un acumulado histórico.
        store.set_lines(
            c,
            CanvasBuffer {
                width: 10.0,
                height: 10.0,
                lines: vec![barra_vertical(0.0, 10.0, 1.0)],
            },
        );
        let stats = store.stats();
        assert_eq!(stats.len, 3);
        assert_eq!(stats.line_count, 4);
        assert_eq!(stats.payload_bytes, 4 * line_bytes);
        assert!(stats.reserved_bytes >= stats.payload_bytes);

        // Remove: cae el conteo y las líneas del canvas eliminado.
        let removed = store.remove(b).expect("existía");
        assert_eq!(removed.lines.len(), 3);
        let stats = store.stats();
        assert_eq!(stats.len, 2);
        assert_eq!(stats.line_count, 1);
        assert_eq!(stats.payload_bytes, line_bytes);

        store.remove(a);
        store.remove(c);
        assert_eq!(store.stats(), CanvasStoreStats::default());
    }

    #[test]
    fn stats_distinguen_payload_de_capacidad_reservada() {
        let mut store = CanvasStore::new();
        let handle = store.create();
        let line_bytes = std::mem::size_of::<CanvasLine>();
        // Vec con capacidad de sobra: `set_lines` guarda el buffer tal cual,
        // así que la capacidad reservada sobrevive con una sola línea.
        let mut lines = Vec::with_capacity(32);
        lines.push(barra_vertical(0.0, 10.0, 4.0));
        store.set_lines(
            handle,
            CanvasBuffer {
                width: 10.0,
                height: 10.0,
                lines,
            },
        );

        let stats = store.stats();
        assert_eq!(stats.len, 1);
        assert_eq!(stats.line_count, 1);
        assert_eq!(stats.payload_bytes, line_bytes);
        assert!(
            stats.reserved_bytes >= 32 * line_bytes,
            "las stats exponen la capacidad reservada del Vec: {}",
            stats.reserved_bytes
        );
    }
}
