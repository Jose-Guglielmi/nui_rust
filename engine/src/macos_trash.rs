//! Movimiento genérico de archivos a la Papelera de macOS.

use std::io;
use std::path::Path;

use objc2_foundation::{NSFileManager, NSString, NSURL};

/// Mueve un archivo a la Papelera del usuario mediante `NSFileManager`.
///
/// No lo elimina de forma permanente. El sistema elige el volumen/papelera
/// adecuados y puede rechazar rutas inexistentes o sin permisos.
///
/// # Errors
///
/// Devuelve `InvalidInput` para rutas que no sean UTF-8 o un error `Other`
/// cuando Foundation no puede completar el traslado.
pub fn trash_file(path: impl AsRef<Path>) -> io::Result<()> {
    let path = path
        .as_ref()
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "la ruta no es UTF-8"))?;
    let ns_path = NSString::from_str(path);
    let url = NSURL::fileURLWithPath(&ns_path);
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|_| io::Error::other("NSFileManager no pudo mover el archivo a la Papelera"))
}
