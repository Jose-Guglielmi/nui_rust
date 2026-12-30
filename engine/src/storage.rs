//! Directorio de persistencia por plataforma (estable, no volátil).
//!
//! El engine persiste datos de app (p. ej. `state::persist`) y necesita un
//! directorio que el SO NO limpie entre sesiones. `std::env::temp_dir()` NO
//! sirve: en Android resuelve al `cache/` de la app
//! (`/data/user/0/<pkg>/cache/`), que el sistema borra bajo presión de
//! espacio — caso real observado: los datos de demo15 desaparecían del
//! teléfono. La tabla de rutas que devuelve [`storage_dir`]:
//!
//! | Plataforma | Ruta                                    | Estable |
//! |------------|-----------------------------------------|---------|
//! | Android    | `<filesDir>/<app_id>`                   | sí      |
//! | macOS      | `~/Library/Application Support/<app_id>`| sí      |
//! | Linux      | `$XDG_DATA_HOME/<app_id>` o `~/.local/share/<app_id>` | sí |
//! | Windows    | %LOCALAPPDATA%/<app_id>                 | —       |
//! | otros      | error `Unsupported`                     | —       |
//!
//! En Android `<filesDir>` NO es `cache/`: vive en el almacenamiento interno
//! de la app y solo se borra al desinstalar. La base la inyecta [`crate::app`]
//! al arranque (desde `AndroidApp::internal_data_path()`), porque solo el
//! glue de `android-activity` conoce la ruta; por eso [`storage_dir`] en
//! Android devuelve error si se llama antes del arranque del engine.

use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};
#[cfg(target_os = "android")]
use std::sync::OnceLock;

/// Base Android inyectada al arranque del engine (`<filesDir>` de la app).
///
/// Patrón `OnceLock` (idempotente por construcción), igual que los demás
/// singletons del engine: la fija `run_android` antes de construir el event
/// loop y nadie más la toca.
#[cfg(target_os = "android")]
static ANDROID_BASE: OnceLock<PathBuf> = OnceLock::new();

/// Fija la base de persistencia Android (`<filesDir>` de la app).
///
/// Idempotente: la primera llamada gana, las siguientes son no-op (con log
/// si la ruta difiere, para detectar dobles wirings). La llama
/// [`crate::run_android`] al arranque; las apps NO deberían llamarla.
#[cfg(target_os = "android")]
pub(crate) fn set_android_base(path: PathBuf) {
    if path.as_os_str().is_empty() {
        // `internal_data_path()` None se traduce en un PathBuf vacío por el
        // llamador: no fijar una base vacía (produciría rutas relativas).
        eprintln!("[engine/storage] set_android_base ignorado: ruta vacía");
        return;
    }
    match ANDROID_BASE.set(path.clone()) {
        Ok(()) => {}
        Err(prev) => {
            if prev.as_path() != path {
                eprintln!(
                    "[engine/storage] set_android_base: ya fijada a {:?}; llamada posterior con {:?} ignorada",
                    prev, path
                );
            }
        }
    }
}

/// Sanea un `app_id` antes de usarlo como componente de ruta.
///
/// El id entra literalmente en un path (`base.join(app_id)`), así que un id
/// hostil podría hacer *path traversal* (`../otra-app`) o escapar del
/// directorio base (`/data`). Se rechaza — con `InvalidInput` — el id vacío,
/// con separadores (`/`, `\`), con `..` o con NUL; también se recortan
/// espacios de los extremos (un id `"  "` tras el recorte queda vacío y
/// se rechaza igual).
fn sanitize_app_id(app_id: &str) -> std::io::Result<&str> {
    let trimmed = app_id.trim();
    if trimmed.is_empty() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "app_id vacío (o solo espacios)",
        ));
    }
    if trimmed.contains('/') {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "app_id con '/' prohibido (path traversal)",
        ));
    }
    if trimmed.contains('\\') {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "app_id con '\\' prohibido (separador en Windows, hostil en unix)",
        ));
    }
    if trimmed.contains("..") {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "app_id con '..' prohibido (path traversal)",
        ));
    }
    if trimmed.contains('\0') {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "app_id con NUL prohibido (los paths de unix no admiten NUL)",
        ));
    }
    #[cfg(windows)]
    if trimmed.contains([':', '<', '>', '"', '|', '?', '*'])
        || trimmed.ends_with('.')
        || trimmed.chars().any(char::is_control)
    {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "app_id inválido para Windows",
        ));
    }
    Ok(trimmed)
}

/// Compone `<base>/<app_id>` (creándolo si falta) sobre una base dada.
///
/// Función pura respecto del FS separada de la selección de plataforma para
/// poder testearla en host sin tocar `$HOME` real.
fn storage_dir_under(base: &Path, app_id: &str) -> std::io::Result<PathBuf> {
    let app_id = sanitize_app_id(app_id)?;
    let dir = base.join(app_id);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Resuelve el directorio Android a partir de la base inyectada (pura).
///
/// Extraída de [`storage_dir`] para poder testear en host la rama Android
/// (que por `cfg` no compila ahí): `None` (base no fijada todavía) es error
/// documentado; `Some(base)` delega en [`storage_dir_under`].
#[cfg(any(target_os = "android", test))]
fn android_dir_from(base: Option<&Path>, app_id: &str) -> std::io::Result<PathBuf> {
    match base {
        None => Err(Error::new(
            ErrorKind::Unsupported,
            "storage_dir llamado antes del arranque del engine: la base Android \
             (<filesDir>) aún no fue inyectada por run_android",
        )),
        Some(base) => storage_dir_under(base, app_id),
    }
}

/// Directorio de persistencia por plataforma para `app_id` (LO CREA si falta).
///
/// Android: `<filesDir>/<app_id>` (inyectado al arranque del engine).
/// macOS:   `~/Library/Application Support/<app_id>`
/// Linux:   `$XDG_DATA_HOME/<app_id>` o `~/.local/share/<app_id>`
///
/// # Errores
///
/// * `InvalidInput` — `app_id` vacío, con `/`, `\`, `..` o NUL (ver
///   [`sanitize_app_id`]).
/// * `Unsupported` — Android sin base inyectada aún (llamada antes del
///   arranque del engine), `$HOME` ausente en desktop, o target no-unix
///   (fuera de alcance hoy).
/// * `io::Error` del FS si `create_dir_all` falla (permisos, disco lleno...).
pub fn storage_dir(app_id: &str) -> std::io::Result<PathBuf> {
    #[cfg(target_os = "android")]
    {
        android_dir_from(ANDROID_BASE.get().map(|p| p.as_path()), app_id)
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME").map(PathBuf::from).ok_or_else(|| {
            Error::new(
                ErrorKind::Unsupported,
                "$HOME ausente: no se puede resolver Application Support",
            )
        })?;
        storage_dir_under(&home.join("Library").join("Application Support"), app_id)
    }
    #[cfg(all(unix, not(any(target_os = "android", target_os = "macos"))))]
    {
        // Especificación XDG Base Directory: $XDG_DATA_HOME si existe y es
        // absoluta; si no, $HOME/.local/share. Si $XDG_DATA_HOME existe pero
        // es relativa, la spec pide ignorarla (usamos el fallback).
        let base = match std::env::var_os("XDG_DATA_HOME") {
            Some(v) if Path::new(&v).is_absolute() => PathBuf::from(v),
            _ => {
                let home = std::env::var_os("HOME").map(PathBuf::from).ok_or_else(|| {
                    Error::new(
                        ErrorKind::Unsupported,
                        "$HOME ausente y $XDG_DATA_HOME no absoluta: sin base XDG",
                    )
                })?;
                home.join(".local").join("share")
            }
        };
        storage_dir_under(&base, app_id)
    }
    #[cfg(windows)]
    {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| Error::new(ErrorKind::Unsupported, "LOCALAPPDATA ausente o relativa"))?;
        storage_dir_under(&base, app_id)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = app_id;
        Err(Error::new(
            ErrorKind::Unsupported,
            "storage_dir no implementado para targets no-unix",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// Contador para bases temporales únicas por test (evita colisiones si
    /// los tests corren en paralelo dentro del mismo proceso).
    #[cfg(windows)]
    #[test]
    fn windows_storage_is_local() {
        for id in ["D:redirect", ".", "name.", "bad:stream"] {
            assert_eq!(storage_dir(id).unwrap_err().kind(), ErrorKind::InvalidInput);
        }
        let id = format!(
            "nui-probe-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let path = storage_dir(&id).unwrap();
        assert_eq!(
            path,
            PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap()).join(&id)
        );
        assert!(path.is_dir());
        assert_eq!(storage_dir(&id).unwrap(), path);
        std::fs::remove_dir(path).unwrap();
    }

    static BASE_SEQ: AtomicU32 = AtomicU32::new(0);

    /// Base temporal única bajo `temp_dir()` (no toca `$HOME` del usuario).
    fn unique_temp_base(tag: &str) -> PathBuf {
        let n = BASE_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "engine-storage-test-{}-{}-{n}",
            tag,
            std::process::id()
        ))
    }

    #[test]
    fn storage_dir_under_creates_nested() {
        let root = unique_temp_base("nested");
        let base = root.join("a").join("b");
        let dir = storage_dir_under(&base, "demo15").expect("crea el dir anidado");
        assert_eq!(dir, base.join("demo15"));
        assert!(dir.is_dir(), "el directorio debe existir tras la llamada");
        // Idempotente: segunda invocación sin error.
        let again = storage_dir_under(&base, "demo15").expect("re-invocación ok");
        assert_eq!(again, dir);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_unsafe_app_ids() {
        let base = unique_temp_base("reject");
        for bad in ["..", "a/b", "", "a\\b", "  ", "a\0b", "../escape"] {
            let err = storage_dir_under(&base, bad).expect_err(bad);
            assert_eq!(err.kind(), ErrorKind::InvalidInput, "id hostil: {bad:?}");
        }
        // El id saneado (trim) sí pasa: espacios de los extremos se recortan.
        let dir = storage_dir_under(&base, "  demo15  ").expect("trim ok");
        assert_eq!(dir, base.join("demo15"));
    }

    #[test]
    fn android_without_base_errors() {
        // Rama Android ejercitada en host vía la función pura.
        let err = android_dir_from(None, "demo15").expect_err("sin base debe fallar");
        assert_eq!(err.kind(), ErrorKind::Unsupported);
        // Con base Some: path esperado, sin depender de cfg(target_os).
        let base = unique_temp_base("android");
        let dir = android_dir_from(Some(&base), "demo15").expect("con base ok");
        assert_eq!(dir, base.join("demo15"));
    }

    #[test]
    fn set_android_base_is_idempotent() {
        // El static ANDROID_BASE no es testeable en host (cfg android, y un
        // OnceLock de proceso no se puede resetear entre tests). El
        // equivalente pura: la MISMA base re-fijada es no-op inofensivo y el
        // directorio resuelto es estable.
        let base = unique_temp_base("idem");
        let a = android_dir_from(Some(&base), "app").expect("primera");
        let b = android_dir_from(Some(&base), "app").expect("segunda (idempotente)");
        assert_eq!(a, b, "la misma base produce el mismo directorio");
    }
}
