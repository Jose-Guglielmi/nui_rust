//! Almacén cross-platform de insets de safe area (F14b).
//!
//! El lector JNI de Android (misión paralela) escribe aquí los insets **físicos**
//! (en px del dispositivo) junto con el scale factor; el frame handler del motor
//! los lee convertidos a px **lógicos** (`físico / scale`). En desktop el store
//! queda a cero (sin insets), por lo que la conversión es identidad trivial.
//!
//! ## Convención de orden
//!
//! En TODO el módulo los lados se ordenan como `[left, top, right, bottom]`.
//! Ese mismo orden lo consumen `FrameInfo::safe_area` y el lector JNI.
//!
//! ## Teclado virtual (IME): canal independiente
//!
//! La altura del teclado **no** forma parte de la safe area: si se sumara al
//! `bottom`, abrir un campo de texto empujaría toda la UI. El store la guarda
//! en un campo aparte ([`SafeAreaStore::set_keyboard_logical`] /
//! [`SafeAreaStore::keyboard_inset`]) para que los llamadores decidan qué
//! mover con el teclado sin alterar los insets del sistema.
//!
//! ## Safe area como padding de raíz (Android)
//!
//! En Android el motor aplica los insets lógicos de safe area como padding de
//! CONTENIDO de la raíz por defecto (`SafeArea`), de modo que el contenido
//! empieza debajo de las barras sin que la app tenga que duplicar el padding.
//! Esa decisión es de [`crate::config::AndroidWindowPolicy`]; el store sigue
//! siendo la única fuente de los valores y `FrameInfo::safe_area` sigue
//! siendo informativo para la app. El canal del teclado NO participa de ese
//! padding.
//!
//! ## Concurrencia
//!
//! El store es *thread-safe* sin locks: cada componente se guarda como los bits
//! de un `f32` en un [`AtomicU32`], y los físicos (`u32`) se convierten a `f32`
//! al escribir (`valor as f32`). Usar átomos de 32 bits (y no `Mutex`) permite
//! que el hilo JNI de Android publique insets mientras el hilo del event loop
//! los lee en cada frame, sin contención ni bloqueo. `Relaxed` es suficiente
//! porque cada campo es independiente y la publicación es un único store por
//! campo; no hay invariantes entre campos que requieran ordenación fuerte.

use std::sync::atomic::{AtomicU32, Ordering};

/// Escala un inset FÍSICO (`u32`, px del dispositivo) a px lógicos.
///
/// Es la MISMA conversión que usa [`SafeAreaStore::logical`] (un `scale <=
/// 0.0` se trata como `1.0` para evitar división por cero o por un factor
/// negativo). Se expone aparte para que otros canales de insets —el teclado
/// virtual, ver [`SafeAreaStore::set_keyboard_logical`]— apliquen exactamente
/// la misma política sin duplicarla.
///
/// (caller vivo solo en Android: poll de insets en app.rs)
#[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
pub(crate) fn scale_physical_inset(physical: u32, scale_factor: f32) -> f32 {
    let scale = if scale_factor <= 0.0 {
        1.0
    } else {
        scale_factor
    };
    physical as f32 / scale
}

/// Almacén interno del engine (thread-safe): insets físicos escritos por la
/// plataforma (Android) y leídos como lógicos por el frame handler.
///
/// Orden de lados en TODO el módulo: `[left, top, right, bottom]`.
pub(crate) struct SafeAreaStore {
    /// Inset izquierdo, guardado como bits de `f32` (físico `u32` → `f32`).
    left: AtomicU32,
    /// Inset superior, guardado como bits de `f32` (físico `u32` → `f32`).
    top: AtomicU32,
    /// Inset derecho, guardado como bits de `f32` (físico `u32` → `f32`).
    right: AtomicU32,
    /// Inset inferior, guardado como bits de `f32` (físico `u32` → `f32`).
    bottom: AtomicU32,
    /// Altura del teclado virtual (IME) en px **LÓGICOS**, guardada como bits
    /// de `f32`. Canal INDEPENDIENTE de `bottom`: la safe area no cambia
    /// cuando aparece el teclado (ver [`SafeAreaStore::keyboard_inset`]).
    keyboard: AtomicU32,
    /// Scale factor, guardado como bits de `f32`.
    scale: AtomicU32,
}

impl SafeAreaStore {
    /// Construye un store con todo a cero y scale `1.0`.
    ///
    /// `0.0f32` tiene representación de bits `0`, así que los insets a cero se
    /// guardan como `0u32`; `1.0f32` tiene bits `0x3f80_0000`.
    pub(crate) const fn new() -> Self {
        Self {
            left: AtomicU32::new(0),
            top: AtomicU32::new(0),
            right: AtomicU32::new(0),
            bottom: AtomicU32::new(0),
            keyboard: AtomicU32::new(0),
            scale: AtomicU32::new(0x3f80_0000),
        }
    }

    /// Publica unos insets físicos (en px del dispositivo) junto con el scale
    /// factor vigente.
    ///
    /// Los físicos (`u32`) se convierten a `f32` al guardar (`valor as f32`) y
    /// se almacenan como bits en los átomos; el scale se guarda igualmente como
    /// bits de `f32`. No hay locks: cada campo es un store atómico independiente.
    /// (caller vivo solo en Android: poll de insets en app.rs)
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub(crate) fn set_physical(&self, physical: [u32; 4], scale_factor: f32) {
        self.left
            .store((physical[0] as f32).to_bits(), Ordering::Relaxed);
        self.top
            .store((physical[1] as f32).to_bits(), Ordering::Relaxed);
        self.right
            .store((physical[2] as f32).to_bits(), Ordering::Relaxed);
        self.bottom
            .store((physical[3] as f32).to_bits(), Ordering::Relaxed);
        self.scale.store(scale_factor.to_bits(), Ordering::Relaxed);
    }

    /// Devuelve los insets en px **lógicos**: `físico / scale`.
    ///
    /// Un scale `<= 0.0` se trata como `1.0` para evitar división por cero o
    /// por un factor negativo sin sentido (los insets físicos se devuelven
    /// entonces sin escalar). El orden devuelto es `[left, top, right, bottom]`.
    pub(crate) fn logical(&self) -> [f32; 4] {
        let scale = match f32::from_bits(self.scale.load(Ordering::Relaxed)) {
            s if s <= 0.0 => 1.0,
            s => s,
        };
        [
            f32::from_bits(self.left.load(Ordering::Relaxed)) / scale,
            f32::from_bits(self.top.load(Ordering::Relaxed)) / scale,
            f32::from_bits(self.right.load(Ordering::Relaxed)) / scale,
            f32::from_bits(self.bottom.load(Ordering::Relaxed)) / scale,
        ]
    }

    /// Publica la altura del teclado virtual (IME) en px **LÓGICOS**.
    ///
    /// Canal SEPARADO de [`Self::set_physical`]: el teclado NO se suma al
    /// `bottom` de la safe area (si lo hiciera, abrir un `TextField` empujaría
    /// toda la UI). El motor lo publica aparte para que los llamadores decidan
    /// qué mover cuando aparece el teclado; la safe area permanece estable.
    ///
    /// El llamador convierte el físico del lector JNI
    /// (`android_insets::InsetsReading::ime_bottom`) a lógico con
    /// [`scale_physical_inset`] —la misma política de scale que
    /// [`Self::logical`]— antes de llamar aquí.
    ///
    /// (caller vivo solo en Android: poll de insets en app.rs)
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub(crate) fn set_keyboard_logical(&self, height: f32) {
        self.keyboard.store(height.to_bits(), Ordering::Relaxed);
    }

    /// Altura del teclado virtual (IME) en px lógicos (`0.0` = cerrado).
    ///
    /// Getter del canal independiente de la safe area. Lo consume el motor al
    /// construir `FrameInfo::keyboard_inset` en cada frame (desktop: siempre
    /// 0; Android: lo alimenta el *poll* JNI). NO forma parte de la safe area
    /// ni del padding de contenido de la raíz: abrir el teclado no debe
    /// empujar toda la UI.
    #[allow(dead_code)]
    pub(crate) fn keyboard_inset(&self) -> f32 {
        f32::from_bits(self.keyboard.load(Ordering::Relaxed))
    }

    /// Devuelve los insets físicos (en px del dispositivo) tal como se
    /// publicaron, reconstruyendo el `u32` desde los bits de `f32` guardados.
    /// (caller vivo solo en Android: poll de insets en app.rs)
    /// (sin caller aún: getter de diagnóstico para features futuras)
    #[allow(dead_code)]
    pub(crate) fn physical(&self) -> [u32; 4] {
        [
            f32::from_bits(self.left.load(Ordering::Relaxed)) as u32,
            f32::from_bits(self.top.load(Ordering::Relaxed)) as u32,
            f32::from_bits(self.right.load(Ordering::Relaxed)) as u32,
            f32::from_bits(self.bottom.load(Ordering::Relaxed)) as u32,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Comparación con tolerancia para escalas no enteras (la división en `f32`
    /// puede no ser bit-a-bit exacta aunque el scale sea representable).
    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() <= 1e-4
    }

    #[test]
    fn new_es_cero() {
        let s = SafeAreaStore::new();
        assert_eq!(s.physical(), [0, 0, 0, 0]);
        assert_eq!(s.logical(), [0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn scale_dos_exacto() {
        let s = SafeAreaStore::new();
        s.set_physical([80, 40, 80, 0], 2.0);
        assert_eq!(s.logical(), [40.0, 20.0, 40.0, 0.0]);
    }

    #[test]
    fn scale_uno_identidad() {
        let s = SafeAreaStore::new();
        s.set_physical([10, 20, 30, 40], 1.0);
        assert_eq!(s.logical(), [10.0, 20.0, 30.0, 40.0]);
    }

    #[test]
    fn scale_cero_sin_division_por_cero() {
        let s = SafeAreaStore::new();
        s.set_physical([80, 40, 80, 0], 0.0);
        assert_eq!(s.logical(), [80.0, 40.0, 80.0, 0.0]);
    }

    #[test]
    fn scale_negativo_tratado_como_uno() {
        let s = SafeAreaStore::new();
        s.set_physical([80, 40, 80, 0], -2.0);
        assert_eq!(s.logical(), [80.0, 40.0, 80.0, 0.0]);
    }

    #[test]
    fn reescritura_pisa() {
        let s = SafeAreaStore::new();
        s.set_physical([1, 2, 3, 4], 1.0);
        s.set_physical([5, 6, 7, 8], 2.0);
        assert_eq!(s.physical(), [5, 6, 7, 8]);
        assert_eq!(s.logical(), [2.5, 3.0, 3.5, 4.0]);
    }

    #[test]
    fn orden_de_lados_preservado() {
        let s = SafeAreaStore::new();
        s.set_physical([1, 2, 3, 4], 1.0);
        assert_eq!(s.physical(), [1, 2, 3, 4]);
        assert_eq!(s.logical(), [1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn scale_no_entero() {
        let s = SafeAreaStore::new();
        s.set_physical([80, 40, 80, 0], 2.625);
        let l = s.logical();
        assert!(approx(l[0], 80.0 / 2.625), "left: {}", l[0]);
        assert!(approx(l[1], 40.0 / 2.625), "top: {}", l[1]);
        assert!(approx(l[2], 80.0 / 2.625), "right: {}", l[2]);
        assert!(approx(l[3], 0.0), "bottom: {}", l[3]);
        // physical round-trip preserva los enteros originales.
        assert_eq!(s.physical(), [80, 40, 80, 0]);
    }

    #[test]
    fn teclado_empieza_cerrado_y_su_canal_es_independiente() {
        let s = SafeAreaStore::new();
        assert_eq!(s.keyboard_inset(), 0.0, "sin teclado: canal a cero");

        s.set_physical([10, 20, 30, 40], 1.0);
        s.set_keyboard_logical(312.0);
        // El teclado NO contamina la safe area (trade-off central).
        assert_eq!(s.logical(), [10.0, 20.0, 30.0, 40.0]);
        assert_eq!(s.keyboard_inset(), 312.0);

        // Cerrar el teclado no toca la safe area.
        s.set_keyboard_logical(0.0);
        assert_eq!(s.keyboard_inset(), 0.0);
        assert_eq!(s.logical(), [10.0, 20.0, 30.0, 40.0]);
    }

    #[test]
    fn scale_physical_inset_misma_politica_que_logical() {
        // Scale normal: físico / scale.
        assert!(approx(scale_physical_inset(600, 2.0), 300.0));
        // Scale 0 y negativo: se trata como 1.0 (sin división por cero).
        assert_eq!(scale_physical_inset(100, 0.0), 100.0);
        assert_eq!(scale_physical_inset(100, -3.0), 100.0);
        // Teclado cerrado.
        assert_eq!(scale_physical_inset(0, 2.5), 0.0);
    }
}
