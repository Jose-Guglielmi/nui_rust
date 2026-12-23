//! Enlace entre el registro y el estado que guarda la plataforma (Android).
//!
//! El motor entrega bytes opacos ([`engine::saved_state`]); aquí se decide si
//! se cargan, se retienen o se descartan, y qué se entrega cuando la plataforma
//! guarda. También vive aquí la protección contra arranques que fallan siempre:
//!
//! 1. Antes de cargar una captura se anota su huella en un archivo de la app.
//! 2. Si el arranque presenta un frame ya restaurado, la nota se borra.
//! 3. Si el arranque siguiente encuentra la nota con la misma huella, aquel
//!    intento no llegó a la pantalla: la captura se descarta y la app empieza
//!    limpia, en vez de volver a fallar.
//!
//! La nota solo contiene una huella de 64 bits de los bytes, sin rutas,
//! parámetros ni valores. Se escribe sin `fsync`: la protege contra la muerte
//! del proceso, que no vacía la caché de páginas del sistema; un corte de
//! energía en ese instante solo puede perder la nota, no corromperla.

use std::path::{Path, PathBuf};

use engine::saved_state::{self, PlatformState};

use super::RestorationRegistry;

/// Nombre del archivo de la nota dentro del directorio de la app.
const MARKER: &str = ".nui-restore-attempt";
const MARKER_TAG: &str = "nra1 ";

/// Huella FNV-1a de 64 bits: distingue capturas, no las autentica.
pub(crate) fn fingerprint(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Nota de intento de restauración.
#[derive(Clone, Debug)]
pub(crate) struct AttemptMarker {
    path: PathBuf,
}

/// Qué dice la nota sobre una captura.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Previous {
    /// No hay nota, o es de otra captura.
    Clean,
    /// La misma captura ya se intentó y no llegó a la pantalla.
    Failed,
}

impl AttemptMarker {
    pub(crate) fn in_dir(dir: &Path) -> Self {
        Self {
            path: dir.join(MARKER),
        }
    }

    /// Nota de la app `app`. En Android, en el almacenamiento interno de la
    /// app; en el resto, donde las pruebas pueden crearla sin tocar datos de
    /// usuario (allí la plataforma nunca entrega capturas).
    pub(crate) fn for_app(app: &str) -> Option<Self> {
        #[cfg(target_os = "android")]
        let dir = engine::storage::storage_dir(app).ok()?;
        #[cfg(not(target_os = "android"))]
        let dir = {
            let safe: String = app
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            let dir = std::env::temp_dir().join("nui-restore-attempt").join(safe);
            std::fs::create_dir_all(&dir).ok()?;
            dir
        };
        Some(Self::in_dir(&dir))
    }

    pub(crate) fn previous(&self, print: u64) -> Previous {
        match std::fs::read_to_string(&self.path) {
            Ok(text) if text.trim() == format!("{MARKER_TAG}{print:016x}") => Previous::Failed,
            _ => Previous::Clean,
        }
    }

    pub(crate) fn begin(&self, print: u64) -> std::io::Result<()> {
        std::fs::write(&self.path, format!("{MARKER_TAG}{print:016x}\n"))
    }

    /// Borra la nota. Que no exista no es un error.
    pub(crate) fn clear(&self) {
        match std::fs::remove_file(&self.path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => eprintln!("[ui/restore] no se pudo borrar la nota de intento: {error}"),
        }
    }

    #[cfg(test)]
    pub(crate) fn exists(&self) -> bool {
        self.path.exists()
    }
}

/// Lado `ui` del estado de plataforma de una generación.
#[derive(Debug, Default)]
pub(crate) struct PlatformLink {
    /// El motor aún no dijo si hay captura.
    waiting: bool,
    /// Nota escrita para la captura cargada: se borra al confirmar.
    armed: Option<AttemptMarker>,
    /// Frames presentados cuando lo restaurado quedó montado y asentado.
    ready_at: Option<u64>,
}

impl PlatformLink {
    /// Recibe lo que restauró la plataforma e instala el guardado. Antes de
    /// montar nada de la app.
    pub(crate) fn start(registry: &RestorationRegistry) -> Self {
        let mut link = Self::default();
        link.poll_platform(registry);
        let weak = registry.downgrade();
        // Débil: el handler no prolonga la generación.
        let _ = saved_state::set_save_handler(move || {
            weak.upgrade()
                .map(|registry| registry.platform_bytes())
                .unwrap_or_default()
        });
        link.load_inbox(registry);
        link
    }

    fn poll_platform(&mut self, registry: &RestorationRegistry) {
        match saved_state::take_platform_state() {
            PlatformState::Bytes(bytes) => {
                self.waiting = false;
                registry.receive_platform(bytes);
            }
            PlatformState::Pending => self.waiting = true,
            _ => {
                self.waiting = false;
                // Sin captura no queda nada que proteger: una nota vieja sobra.
                #[cfg(target_os = "android")]
                if let Some(marker) = AttemptMarker::for_app(&registry.app_id()) {
                    marker.clear();
                }
            }
        }
    }

    /// Intenta cargar la captura pendiente, con la nota de intento.
    fn load_inbox(&mut self, registry: &RestorationRegistry) {
        let Some(bytes) = registry.take_inbox() else {
            return;
        };
        let marker = AttemptMarker::for_app(&registry.app_id());
        let print = fingerprint(&bytes);
        let Some(marker) = marker else {
            eprintln!("[ui/restore] sin lugar para anotar el intento: arranque limpio");
            registry.refuse_platform();
            return;
        };
        if marker.previous(print) == Previous::Failed {
            eprintln!(
                "[ui/restore] la captura no llegó a pintarse en el arranque anterior: \
                 arranque limpio"
            );
            marker.clear();
            registry.refuse_platform();
            return;
        }
        if let Err(error) = marker.begin(print) {
            eprintln!("[ui/restore] no se pudo anotar el intento ({error}): arranque limpio");
            registry.refuse_platform();
            return;
        }
        match registry.load_bytes(&bytes) {
            Ok(()) => {
                self.armed = Some(marker);
                self.ready_at = None;
            }
            Err(error) => {
                // Nada que proteger: no se cargó.
                marker.clear();
                eprintln!("[ui/restore] captura de la plataforma descartada: {error}");
            }
        }
    }

    /// Tras montar: si lo restaurado ya está en el árbol, el próximo frame
    /// presentado lo confirma.
    pub(crate) fn mounted(&mut self, registry: &RestorationRegistry, settling: bool) {
        if registry.is_restoring() && !settling && !registry.has_stack() {
            self.ready_at = saved_state::presented_frames();
        }
    }

    /// Trabajo de cada frame, después de navegar y asentar. Devuelve si hace
    /// falta otro frame.
    pub(crate) fn frame(&mut self, registry: &RestorationRegistry, settling: bool) -> bool {
        if self.waiting {
            self.poll_platform(registry);
        }
        let mut again = false;
        if registry.has_inbox() {
            self.load_inbox(registry);
            // La pila cargada entra en la pasada siguiente.
            again = true;
        }
        if registry.is_restoring() && !settling && !registry.has_stack() {
            match (saved_state::presented_frames(), self.ready_at) {
                // Sin motor (pruebas, runners propios): como antes.
                (None, _) => registry.confirm(),
                (Some(now), Some(at)) if now > at => registry.confirm(),
                (Some(_), Some(_)) => {}
                (Some(now), None) => {
                    // Montado en esta pasada: falta presentarlo una vez.
                    self.ready_at = Some(now);
                    again = true;
                }
            }
        }
        if !registry.is_restoring()
            && let Some(marker) = self.armed.take()
        {
            marker.clear();
            self.ready_at = None;
        }
        again
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join("nui-restore-attempt-tests")
            .join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn la_nota_distingue_capturas() {
        let marker = AttemptMarker::in_dir(&temp("distingue"));
        assert_eq!(marker.previous(1), Previous::Clean);
        marker.begin(fingerprint(b"a")).unwrap();
        assert_eq!(marker.previous(fingerprint(b"a")), Previous::Failed);
        assert_eq!(marker.previous(fingerprint(b"b")), Previous::Clean);
        marker.clear();
        marker.clear();
        assert!(!marker.exists());
    }

    #[test]
    fn la_nota_no_contiene_la_captura() {
        let dir = temp("contenido");
        let marker = AttemptMarker::in_dir(&dir);
        marker.begin(fingerprint(b"QA_PRIVATE_013F")).unwrap();
        let text = std::fs::read_to_string(dir.join(MARKER)).unwrap();
        assert!(!text.contains("QA_PRIVATE"));
        assert_eq!(text.len(), MARKER_TAG.len() + 16 + 1);
    }

    #[test]
    fn una_nota_ilegible_no_bloquea() {
        let dir = temp("ilegible");
        std::fs::write(dir.join(MARKER), [0xff, 0xfe, 0x00]).unwrap();
        assert_eq!(
            AttemptMarker::in_dir(&dir).previous(fingerprint(b"x")),
            Previous::Clean
        );
    }
}
