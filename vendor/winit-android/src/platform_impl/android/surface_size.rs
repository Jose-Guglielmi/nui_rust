//! Seguimiento del tamaño de la superficie ya notificado a la aplicación.
//!
//! `android.app.NativeActivity` no avisa de todos los cambios de tamaño. Su
//! `onSurfaceChanged_native` compara el `ANativeWindow` con `lastWindowWidth` y
//! `lastWindowHeight`, que solo escribe cuando la ventana nativa es nueva: si la misma
//! ventana vuelve a ese tamaño, `onNativeWindowResized` no se llama. Tras `recreate()` la
//! superficie se conserva y la Activity nueva recibe solo `surfaceChanged`, que guarda el
//! tamaño de ese momento; cada vuelta a esa orientación queda sin notificar.
//!
//! El valor de referencia es siempre el tamaño vivo del `ANativeWindow`; aquí solo se decide
//! si hace falta un `Resized`. El módulo no depende de Android para poder probarse en
//! escritorio (`engine/src/lib.rs` lo incluye en sus tests).

/// Último tamaño físico, en píxeles, que la aplicación conoce de la ventana nativa actual.
#[derive(Debug, Default)]
pub(crate) struct SurfaceSizeTracker {
    known: Option<(u32, u32)>,
}

impl SurfaceSizeTracker {
    /// Ventana nativa nueva: la aplicación lee su tamaño al recibir `Resumed`.
    pub(crate) fn window_created(&mut self, live: Option<(u32, u32)>) {
        self.known = live.filter(is_usable);
    }

    /// La ventana nativa deja de existir.
    pub(crate) fn window_destroyed(&mut self) {
        self.known = None;
    }

    /// Tamaño que hay que notificar, si procede.
    ///
    /// Con `reported` (el sistema avisó de un resize) notifica siempre que haya un tamaño
    /// utilizable. Sin él, solo si el tamaño vivo difiere del último conocido. Los tamaños
    /// nulos son transitorios: ni se notifican ni se recuerdan.
    pub(crate) fn observe(
        &mut self,
        live: Option<(u32, u32)>,
        reported: bool,
    ) -> Option<(u32, u32)> {
        let live = live.filter(is_usable)?;
        if !reported && self.known == Some(live) {
            return None;
        }
        self.known = Some(live);
        Some(live)
    }
}

fn is_usable(size: &(u32, u32)) -> bool {
    size.0 > 0 && size.1 > 0
}

#[cfg(test)]
mod tests {
    use super::SurfaceSizeTracker;

    const PORT: Option<(u32, u32)> = Some((1080, 2400));
    const LAND: Option<(u32, u32)> = Some((2400, 1080));

    fn created(size: Option<(u32, u32)>) -> SurfaceSizeTracker {
        let mut tracker = SurfaceSizeTracker::default();
        tracker.window_created(size);
        tracker
    }

    /// Reproduce a `onSurfaceChanged_native` tras `recreate()`: solo hay aviso si el tamaño
    /// difiere del que tenía la ventana al crearse. Antes, la vuelta al tamaño inicial se perdía.
    #[test]
    fn rotaciones_tras_recrear_se_notifican_desde_ambas_orientaciones() {
        for (initial, other) in [(PORT, LAND), (LAND, PORT)] {
            let mut tracker = created(initial);
            for turn in 0..10 {
                let live = if turn % 2 == 0 { other } else { initial };
                let reported = live != initial;
                let mut delivered = Vec::new();
                if reported {
                    delivered.extend(tracker.observe(live, true));
                }
                // ContentRectChanged y RedrawNeeded llegan siempre.
                delivered.extend(tracker.observe(live, false));
                delivered.extend(tracker.observe(live, false));
                assert_eq!(delivered, [live.unwrap()], "giro {turn}");
            }
        }
    }

    #[test]
    fn eventos_sin_cambio_de_tamano_no_notifican() {
        // Densidad, teclado, content rect o redibujado con la superficie igual.
        let mut tracker = created(PORT);
        for _ in 0..5 {
            assert_eq!(tracker.observe(PORT, false), None);
        }
    }

    #[test]
    fn evento_previo_al_cambio_no_consume_el_aviso() {
        // `ConfigChanged` llega con el tamaño antiguo todavía vigente.
        let mut tracker = created(PORT);
        assert_eq!(tracker.observe(PORT, false), None);
        assert_eq!(tracker.observe(LAND, false), LAND);
    }

    #[test]
    fn resize_del_sistema_se_entrega_aunque_el_tamano_coincida() {
        let mut tracker = created(PORT);
        assert_eq!(tracker.observe(PORT, true), PORT);
    }

    #[test]
    fn tamanos_nulos_o_sin_ventana_no_notifican_ni_se_recuerdan() {
        let mut tracker = created(PORT);
        for live in [None, Some((0, 0)), Some((0, 2400)), Some((1080, 0))] {
            assert_eq!(tracker.observe(live, true), None);
            assert_eq!(tracker.observe(live, false), None);
        }
        assert_eq!(tracker.observe(PORT, false), None);
        assert_eq!(tracker.observe(LAND, false), LAND);
        // Ventana creada todavía sin tamaño: el primero válido se notifica.
        assert_eq!(created(Some((0, 0))).observe(PORT, false), PORT);
    }

    #[test]
    fn cambio_en_pausa_se_recupera_al_reanudar() {
        // En pausa el bucle no consulta el tracker; `Resume` lo hace.
        let mut tracker = created(PORT);
        assert_eq!(tracker.observe(LAND, false), LAND);
        assert_eq!(tracker.observe(LAND, false), None);
    }

    #[test]
    fn ventana_nueva_parte_de_su_propio_tamano() {
        let mut tracker = created(PORT);
        tracker.window_destroyed();
        // Evento tardío de la ventana anterior, ya sin ventana nativa.
        assert_eq!(tracker.observe(None, true), None);
        tracker.window_created(LAND);
        assert_eq!(tracker.observe(LAND, false), None);
        assert_eq!(tracker.observe(PORT, false), PORT);
    }
}
