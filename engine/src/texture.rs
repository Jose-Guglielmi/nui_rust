//! Texturas (Fase 12): almacén CPU de imágenes RGBA. Las apps suben píxeles
//! (frames de video decodificados, thumbnails, imágenes) y el renderer los
//! sube a GPU cuando la generación cambia. Los widgets referencian por
//! [`TextureId`] a través de `Paint::Texture`.
//!
//! Este módulo es deliberadamente CPU-only y sin dependencias: no toca `wgpu`
//! ni conoce formatos de archivo. La app decodifica (video, PNG, lo que sea) y
//! entrega bytes `RGBA8` en orden fila-por-fila desde arriba-izquierda, que es
//! exactamente lo que `wgpu` espera para `Rgba8UnormSrgb`.
//!
//! ## Modelo
//!
//! * [`TextureStore`] es el dueño de los píxeles (igual que
//!   [`crate::text::TextSystem`] es dueño del texto). Vive DENTRO del
//!   `WidgetTree`; el renderer lo consulta en draw time.
//! * Cada textura tiene una **generación** que arranca en 1 al reservarla y se
//!   incrementa en cada [`TextureStore::upload`]. El renderer guarda su propia
//!   copia por `TextureId` y re-sube a GPU solo si difiere.
//! * Los handles son **monotónicos y no reutilizables**: tras
//!   [`TextureStore::remove`], un `TextureId` viejo jamás apunta a una textura
//!   nueva. Un handle obsoleto se comporta como inexistente
//!   ([`TextureStore::get`] → `None`, [`TextureStore::generation`] → 0), y
//!   subirle píxeles es un error de contrato (panic, como los ids obsoletos de
//!   `tree`).
//!
//! ## Uso típico
//!
//! ```no_run
//! use engine::texture::TextureStore;
//!
//! let mut store = TextureStore::new();
//! let id = store.create(); // handle con 1×1 transparente
//! // ... la app decodifica un frame de 640×360 ...
//! store.upload(id, 640, 360, vec![0u8; 640 * 360 * 4]);
//! // El renderer ve generation(id) == 2 y re-sube a GPU.
//! ```

use std::collections::HashMap;

/// Handle de textura, único por almacén. `Copy`/`Hash` para usar en `Paint` y
/// escena.
///
/// El constructor es privado: solo [`TextureStore`] emite handles, lo que
/// garantiza que un id no puede inventarse ni "colarse" en otro almacén de
/// forma accidental (comparar ids de almacenes distintos no tiene sentido,
/// pero tampoco rompe nada: simplemente no existirán allí).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TextureId {
    /// Contador interno del almacén que lo emitió. Monotónico: nunca se
    /// reutiliza, ni siquiera tras `remove`.
    id: u64,
}

impl TextureId {
    /// Constructor para tests y uso interno del crate (fuera de TextureStore).
    #[cfg_attr(not(test), allow(dead_code))] // usado por tests de scene.rs
    pub(crate) fn new(id: u64) -> Self {
        Self { id }
    }
}

/// Píxeles RGBA8 (un byte por canal, orden fila-por-fila desde
/// arriba-izquierda), con dimensiones. El formato es el que `wgpu` espera para
/// `Rgba8UnormSrgb`.
///
/// Invariante: `rgba.len() == width as usize * height as usize * 4`.
/// [`TextureStore::upload`] lo verifica y hace panic si no se cumple; el
/// `Default` (1×1 transparente) también lo cumple.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CpuTexture {
    /// Ancho en píxeles.
    pub width: u32,
    /// Alto en píxeles.
    pub height: u32,
    /// Píxeles en RGBA8, `width * height * 4` bytes, fila por fila desde
    /// arriba-izquierda.
    pub rgba: Vec<u8>,
}

impl Default for CpuTexture {
    /// Textura 1×1 completamente transparente (`rgba == [0, 0, 0, 0]`): el
    /// contenido de un handle recién reservado, antes del primer `upload`.
    fn default() -> Self {
        Self {
            width: 1,
            height: 1,
            rgba: vec![0, 0, 0, 0],
        }
    }
}

/// Estadísticas de CPU del almacén de texturas (diagnóstico).
///
/// Las llena [`TextureStore::stats`] recorriendo las texturas vivas.
///
/// # Alcance
///
/// * Solo cuentan los PÍXELES propiedad del almacén. NO incluyen la memoria
///   total del proceso, la estructura del `HashMap` ni las copias en GPU del
///   renderer.
/// * [`Self::payload_bytes`] es la longitud LÓGICA de los píxeles
///   (`rgba.len()`); [`Self::reserved_bytes`] es la capacidad RESERVADA de sus
///   `Vec` (`rgba.capacity()`), que puede ser mayor por crecimiento
///   amortizado o por un `Vec::with_capacity` del llamador.
///
/// Calcularlo es O(n) sobre las texturas vivas: es una operación EXPLÍCITA de
/// diagnóstico, no pensada para llamarse en cada frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextureStoreStats {
    /// Número de texturas vivas (mismo valor que [`TextureStore::len`]).
    pub len: usize,
    /// Suma de bytes lógicos de píxeles RGBA8 de las texturas vivas.
    pub payload_bytes: usize,
    /// Suma de bytes reservados por los `Vec` de píxeles de las texturas
    /// vivas (≥ [`Self::payload_bytes`]).
    pub reserved_bytes: usize,
}

/// Almacén CPU de texturas. Propiedad del `WidgetTree` (como `TextSystem`); el
/// renderer lo consulta en draw time.
///
/// Cada entrada guarda los píxeles y la generación. `next_id` es monotónico:
/// los ids no se reutilizan nunca, así que un handle eliminado no puede
/// "revivir" apuntando a una textura posterior.
#[derive(Debug)]
pub struct TextureStore {
    /// Textura + generación por handle. `HashMap` porque los ids son densos
    /// pero pueden eliminarse en cualquier orden (no vale un `Vec` indexado).
    textures: HashMap<TextureId, (CpuTexture, u32)>,
    /// Siguiente id a emitir. Nunca decrece ni se reutiliza.
    next_id: u64,
}

impl TextureStore {
    /// Crea un almacén vacío.
    pub fn new() -> Self {
        Self {
            textures: HashMap::new(),
            next_id: 0,
        }
    }

    /// Reserva un handle con textura vacía (1×1 transparente). El primer
    /// upload la llena.
    ///
    /// La generación inicial es 1; el primer [`Self::upload`] la deja en 2.
    pub fn create(&mut self) -> TextureId {
        let id = TextureId { id: self.next_id };
        self.next_id += 1;
        self.textures.insert(id, (CpuTexture::default(), 1));
        id
    }

    /// Sube/REEMPLAZA píxeles (frame nuevo de video, imagen). Verifica
    /// `len(rgba) == w*h*4` (panics con mensaje si no — contrato del tipo).
    /// Bump de generación.
    ///
    /// # Panics
    ///
    /// * Si `rgba.len()` no es exactamente `width * height * 4`.
    /// * Si `id` no existe en este almacén (handle nunca emitido, o emitido y
    ///   luego eliminado): los handles obsoletos no resucitan texturas.
    pub fn upload(&mut self, id: TextureId, width: u32, height: u32, rgba: Vec<u8>) {
        let expected = (width as usize) * (height as usize) * 4;
        assert_eq!(
            rgba.len(),
            expected,
            "upload de textura {id:?}: rgba.len() = {} no coincide con width*height*4 = {expected} ({width}x{height} px, RGBA8)",
            rgba.len()
        );
        let Some((texture, generation)) = self.textures.get_mut(&id) else {
            panic!("upload sobre TextureId inexistente o eliminado: {id:?}");
        };
        *texture = CpuTexture {
            width,
            height,
            rgba,
        };
        *generation += 1;
    }

    /// Generación de la textura (bump por upload). El renderer compara su
    /// copia para decidir re-subida a GPU. 0 para ids inexistentes.
    pub fn generation(&self, id: TextureId) -> u32 {
        self.textures
            .get(&id)
            .map_or(0, |(_, generation)| *generation)
    }

    /// Píxeles actuales de la textura, o `None` si el handle no existe (nunca
    /// emitido o eliminado).
    pub fn get(&self, id: TextureId) -> Option<&CpuTexture> {
        self.textures.get(&id).map(|(texture, _)| texture)
    }

    /// Elimina la textura y devuelve sus píxeles (para reutilizar buffers, por
    /// ejemplo). El handle queda muerto para siempre: no se reasigna.
    pub fn remove(&mut self, id: TextureId) -> Option<CpuTexture> {
        self.textures.remove(&id).map(|(texture, _)| texture)
    }

    /// Número de texturas vivas.
    pub fn len(&self) -> usize {
        self.textures.len()
    }

    /// `true` si no hay ninguna textura viva.
    pub fn is_empty(&self) -> bool {
        self.textures.is_empty()
    }

    /// Estadísticas de CPU del almacén (ver [`TextureStoreStats`]).
    ///
    /// Recorre todas las texturas vivas para sumar el payload (`rgba.len()`) y
    /// la capacidad reservada (`rgba.capacity()`): O(n) con n = [`Self::len`].
    /// Es una operación EXPLÍCITA de diagnóstico, no debe llamarse en cada
    /// frame. NO mide memoria total del proceso ni copias GPU.
    #[must_use]
    pub fn stats(&self) -> TextureStoreStats {
        let mut payload_bytes = 0;
        let mut reserved_bytes = 0;
        for (texture, _) in self.textures.values() {
            payload_bytes += texture.rgba.len();
            reserved_bytes += texture.rgba.capacity();
        }
        TextureStoreStats {
            len: self.textures.len(),
            payload_bytes,
            reserved_bytes,
        }
    }
}

impl Default for TextureStore {
    /// Almacén vacío, equivalente a [`TextureStore::new`].
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn create_da_textura_1x1_transparente() {
        let mut store = TextureStore::new();
        let id = store.create();

        let texture = store.get(id).expect("la textura recién creada existe");
        assert_eq!(texture.width, 1);
        assert_eq!(texture.height, 1);
        assert_eq!(texture.rgba, vec![0, 0, 0, 0]);
        assert_eq!(store.generation(id), 1);
        assert_eq!(store.len(), 1);
        assert!(!store.is_empty());
    }

    #[test]
    fn default_del_almacen_es_vacio() {
        let store = TextureStore::default();
        assert!(store.is_empty());
        assert_eq!(store.len(), 0);
    }

    #[test]
    fn default_de_cpu_texture_es_1x1_transparente() {
        let texture = CpuTexture::default();
        assert_eq!(texture.width, 1);
        assert_eq!(texture.height, 1);
        assert_eq!(texture.rgba.len(), 4);
        assert_eq!(texture.rgba, vec![0, 0, 0, 0]);
    }

    #[test]
    fn upload_valido_refleja_dims_pixeles_y_bump_de_generacion() {
        let mut store = TextureStore::new();
        let id = store.create();
        assert_eq!(store.generation(id), 1);

        // 2×2 px, RGBA8 = 16 bytes. Patrón distinguible para verificar orden.
        let mut rgba = Vec::with_capacity(16);
        for i in 0..16u8 {
            rgba.push(i * 10);
        }
        store.upload(id, 2, 2, rgba.clone());

        let texture = store.get(id).expect("la textura sigue existiendo");
        assert_eq!(texture.width, 2);
        assert_eq!(texture.height, 2);
        assert_eq!(texture.rgba, rgba);
        assert_eq!(store.generation(id), 2);
        assert_eq!(store.len(), 1);

        // Un segundo upload reemplaza y vuelve a bumpear.
        store.upload(id, 1, 1, vec![255, 0, 0, 255]);
        let texture = store.get(id).expect("la textura sigue existiendo");
        assert_eq!(texture.width, 1);
        assert_eq!(texture.height, 1);
        assert_eq!(texture.rgba, vec![255, 0, 0, 255]);
        assert_eq!(store.generation(id), 3);
    }

    #[test]
    #[should_panic(expected = "no coincide con width*height*4")]
    fn upload_con_tamano_incorrecto_hace_panic() {
        let mut store = TextureStore::new();
        let id = store.create();
        // 2×2 necesita 16 bytes; pasamos 15.
        store.upload(id, 2, 2, vec![0u8; 15]);
    }

    #[test]
    #[should_panic(expected = "no coincide con width*height*4")]
    fn upload_con_dimensiones_cero_y_bytes_hace_panic() {
        let mut store = TextureStore::new();
        let id = store.create();
        store.upload(id, 0, 0, vec![0u8; 4]);
    }

    #[test]
    #[should_panic(expected = "inexistente o eliminado")]
    fn upload_sobre_handle_eliminado_hace_panic() {
        let mut store = TextureStore::new();
        let id = store.create();
        let removed = store.remove(id);
        assert!(removed.is_some());
        // El handle está muerto: no debe resucitar la textura.
        store.upload(id, 1, 1, vec![0, 0, 0, 0]);
    }

    #[test]
    fn remove_elimina_y_el_handle_no_se_reutiliza() {
        let mut store = TextureStore::new();
        let first = store.create();
        store.upload(first, 2, 2, vec![1u8; 16]);

        let removed = store.remove(first).expect("existía");
        assert_eq!(removed.width, 2);
        assert_eq!(removed.height, 2);
        assert_eq!(removed.rgba.len(), 16);

        assert!(store.get(first).is_none());
        assert_eq!(store.generation(first), 0);
        assert!(store.is_empty());

        // remove de un id ya muerto: None, sin efectos.
        assert!(store.remove(first).is_none());
        assert!(store.is_empty());

        // create() posterior emite un id NUEVO, distinto del removido.
        let second = store.create();
        assert_ne!(second, first);
        assert_eq!(store.generation(second), 1);
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn len_y_is_empty_siguen_altas_y_bajas() {
        let mut store = TextureStore::new();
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
    fn cien_creates_dan_ids_distintos() {
        let mut store = TextureStore::new();
        let mut seen = HashSet::new();
        for _ in 0..100 {
            let id = store.create();
            assert!(seen.insert(id), "id duplicado: {id:?}");
        }
        assert_eq!(seen.len(), 100);
        assert_eq!(store.len(), 100);
    }

    #[test]
    fn texture_id_es_copy_y_hash_para_lookup() {
        let mut store = TextureStore::new();
        let id = store.create();

        // Copy: usar el id tras pasarlo por valor no lo mueve.
        let copied = id;
        assert_eq!(copied, id);

        // Hash: sirve como clave de un HashMap externo.
        let mut map: HashMap<TextureId, &str> = HashMap::new();
        map.insert(id, "preview");
        assert_eq!(map.get(&copied), Some(&"preview"));

        // Ord derivado (útil para ordenar draws): mismo id == mismo orden.
        assert_eq!(id.cmp(&copied), std::cmp::Ordering::Equal);
    }

    #[test]
    fn stats_de_almacen_vacio_son_cero() {
        let store = TextureStore::new();
        let stats = store.stats();
        assert_eq!(stats.len, 0);
        assert_eq!(stats.payload_bytes, 0);
        assert_eq!(stats.reserved_bytes, 0);
        assert_eq!(stats, TextureStoreStats::default());
    }

    #[test]
    fn stats_siguen_altas_reemplazos_y_remove() {
        let mut store = TextureStore::new();
        let a = store.create(); // 1×1 transparente: 4 bytes de payload.
        let b = store.create();
        let c = store.create();
        store.upload(b, 2, 3, vec![7u8; 2 * 3 * 4]); // 24 bytes.
        store.upload(c, 4, 5, vec![9u8; 4 * 5 * 4]); // 80 bytes.

        let stats = store.stats();
        assert_eq!(stats.len, 3);
        assert_eq!(stats.payload_bytes, 4 + 24 + 80);
        assert!(
            stats.reserved_bytes >= stats.payload_bytes,
            "la capacidad reservada nunca es menor que el payload"
        );

        // Reemplazo a MENOS bytes: las stats reflejan el estado VIGENTE, no
        // un acumulado histórico.
        store.upload(c, 1, 1, vec![0, 0, 0, 0]);
        let stats = store.stats();
        assert_eq!(stats.len, 3);
        assert_eq!(stats.payload_bytes, 4 + 24 + 4);
        assert!(stats.reserved_bytes >= stats.payload_bytes);

        // Remove: cae el conteo y el payload de la textura eliminada.
        let removed = store.remove(b).expect("existía");
        assert_eq!(removed.rgba.len(), 24);
        let stats = store.stats();
        assert_eq!(stats.len, 2);
        assert_eq!(stats.payload_bytes, 4 + 4);
        assert!(stats.reserved_bytes >= stats.payload_bytes);

        store.remove(a);
        store.remove(c);
        assert_eq!(store.stats(), TextureStoreStats::default());
    }

    #[test]
    fn stats_distinguen_payload_de_capacidad_reservada() {
        let mut store = TextureStore::new();
        let id = store.create();
        // Vec con capacidad de sobra: `upload` guarda el Vec tal cual, así que
        // la capacidad reservada sobrevive aunque el payload sea de 4 bytes.
        let mut rgba = Vec::with_capacity(64);
        rgba.extend_from_slice(&[1, 2, 3, 4]);
        store.upload(id, 1, 1, rgba);

        let stats = store.stats();
        assert_eq!(stats.len, 1);
        assert_eq!(stats.payload_bytes, 4, "la capacidad NO es payload");
        assert!(
            stats.reserved_bytes >= 64,
            "las stats exponen la capacidad reservada del Vec: {}",
            stats.reserved_bytes
        );
    }
}
