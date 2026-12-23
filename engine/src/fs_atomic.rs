//! Escritura atómica de archivos pequeños (solo `std`).
//!
//! El motor no tenía utilidades de IO y las demos escribían con
//! `std::fs::write` directo. Eso deja una ventana peligrosa: si el proceso se
//! interrumpe (crash, cierre forzado, corte de energía) **a mitad** del
//! `write`, el archivo de destino queda TRUNCADO o con contenido parcial. Un
//! lector que fusiona "error de lectura" con "no hay datos" (el clásico
//! `read_to_string(path).ok()`) interpreta ese archivo roto como ausencia de
//! datos y resetea el estado en silencio.
//!
//! Este módulo elimina esa ventana con el patrón **tmp + fsync + rename**:
//!
//! 1. **Archivo temporal HERMANO** ([`temp_path`]): mismo directorio que el
//!    destino (mismo filesystem), con nombre único (nombre del destino +
//!    `.tmp.<pid>.<nanos>`) para que dos procesos/escrituras concurrentes no
//!    colisionen. El "hermano" es requisito del paso 3: `rename` solo es
//!    atómico dentro del mismo filesystem.
//! 2. **`File::create` + `write_all` + `sync_all`**: se escribe el contenido
//!    completo en el tmp y se fuerza a disco (`fsync` del archivo). Si algo
//!    falla aquí, el destino NI SE TOCA: sigue con el contenido anterior
//!    (o inexistente).
//! 3. **`fs::rename(tmp, path)`**: reemplazo atómico en POSIX (Linux/Android)
//!    y en macOS/APFS. Un lector concurrente ve el archivo VIEJO o el NUEVO
//!    completos — jamás un híbrido truncado. El truncado tras el rename es
//!    imposible por construcción: el contenido ya estaba entero en el tmp.
//! 4. **`fsync` del directorio padre** (best-effort, [`sync_parent_dir`]):
//!    el rename en sí es atómico pero no necesariamente DURABLE hasta que se
//!    sincroniza la entrada de directorio. Es best-effort porque algunos
//!    filesystems/plataformas devuelven "no soportado" al abrir un directorio
//!    como archivo: ese error se ignora a propósito (el rename ya ocurrió y la
//!    atomicidad se mantiene; solo se renuncia a la garantía extra de
//!    durabilidad).
//! 5. **Limpieza**: si cualquier paso anterior al rename falla, el tmp se
//!    elimina best-effort ([`write_atomic`]) para no dejar basura `.tmp.*`.
//!
//! # Limitaciones documentadas
//!
//! * La atomicidad es del **rename**, no del contenido en caché del FS: sin el
//!   `fsync` del directorio (cuando el FS no lo soporta) un corte de energía
//!   podría perder el rename recién hecho. La ventana de datos truncados
//!   desaparece igual; la de "archivo antiguo restaurado tras un corte" no se
//!   puede cerrar sin soporte del FS.
//! * No se puede probar la interrupción real de energía a mitad de `fsync` en
//!   un test de proceso normal (haría falta matar el proceso / inyectar
//!   fallos del FS). Los tests cubren el contrato observable: roundtrip,
//!   reemplazo, `NotFound` distinguible y error de path inválido.
//! * No crea directorios padre: un path en un directorio inexistente devuelve
//!   `Err` (el llamador decide si crea la jerarquía).
//! * **El destino nunca se modifica si el tmp no llega a crearse o a
//!   escribirse completo**: un fallo de permisos (p. ej. directorio de solo
//!   lectura) devuelve `Err` y deja intacto el archivo previo; no se trunca ni
//!   se publica a medias. Cubierto por
//!   `failed_write_preserves_existing_file`.
//! * Pensado para archivos pequeños (estado de UI): el contenido se mantiene
//!   en memoria del llamador y se copia una vez al tmp.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Escribe `bytes` en `path` de forma atómica: el destino contiene el
/// contenido ANTERIOR o el NUEVO completo, nunca una mezcla truncada.
///
/// Pasos (ver docs del módulo):
///
/// 1. Calcula un tmp hermano único con [`temp_path`].
/// 2. Crea/escribe/sincroniza el tmp (`write_all` + `sync_all`).
/// 3. `rename` del tmp sobre el destino (atómico en mismo filesystem).
/// 4. `fsync` best-effort del directorio padre.
///
/// Si falla cualquier paso previo al rename, el tmp se elimina best-effort y
/// se propaga el [`io::Error`] original. El destino previo no se modifica en
/// ese caso.
///
/// # Errors
///
/// Propaga el error de `create`/`write`/`sync`/`rename` (p. ej. directorio
/// inexistente, permisos, disco lleno).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = temp_path(path);

    // Todo el trabajo "antes del commit" vive aquí para centralizar el
    // contrato: cualquier `?` significa "el destino sigue intacto".
    let staged: io::Result<()> = (|| {
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        // fsync del ARCHIVO: el contenido del tmp está en disco antes de
        // publicarlo con el rename.
        file.sync_all()?;
        // Cerrar explícitamente antes del rename (relevante en plataformas
        // que no permiten renombrar archivos abiertos; en macOS/Android es
        // inocuo y hace el contrato explícito).
        drop(file);
        fs::rename(&tmp, path)?;
        Ok(())
    })();

    if staged.is_err() {
        // Best-effort: el tmp es nuestro y todavía no se publicó.
        let _ = fs::remove_file(&tmp);
    }
    staged?;

    // Ya publicado el rename: solo falta la durabilidad de la entrada de
    // directorio (best-effort, nunca convierte un éxito en error).
    sync_parent_dir(path);
    Ok(())
}

/// Como [`write_atomic`], pero **nunca reemplaza** un destino existente.
///
/// Publica con `hard_link(tmp, path)`, que falla con
/// [`io::ErrorKind::AlreadyExists`] si el destino apareció en cualquier momento
/// (incluso entre una comprobación previa y esta llamada): no hay ventana de
/// carrera. Si el filesystem no admite enlaces duros devuelve el error del SO y
/// no publica nada (falla cerrado).
///
/// # Errors
///
/// `AlreadyExists` si el destino existe; el resto, como [`write_atomic`].
pub(crate) fn write_atomic_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = temp_path(path);
    let staged: io::Result<()> = (|| {
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::hard_link(&tmp, path)
    })();
    // El tmp siempre sobra: o falló, o ya hay un enlace con el contenido.
    let _ = fs::remove_file(&tmp);
    staged?;
    sync_parent_dir(path);
    Ok(())
}

/// Lee el archivo completo como bytes.
///
/// Helper fino sobre [`fs::read`] que **propaga** el error tal cual: un
/// archivo ausente llega como [`io::ErrorKind::NotFound`] y NO se fusiona con
/// "contenido inválido". La política de parseo/valores por defecto es del
/// llamador (p. ej. primera ejecución = `NotFound` silencioso, error real =
/// log).
///
/// # Errors
///
/// Propaga el error del sistema de archivos (ausente, permisos, IO).
pub fn read_file(path: &Path) -> io::Result<Vec<u8>> {
    fs::read(path)
}

/// Ruta del tmp hermano: `<nombre-destino>.tmp.<pid>.<nanos>` en el MISMO
/// directorio que `path`.
///
/// El sufijo pid+nanos hace el nombre único entre procesos y entre escrituras
/// concurrentes del mismo proceso. Se conserva el nombre original completo
/// (incluida su extensión) para que el archivo sea identificable como
/// "temporal de X" al inspeccionar el directorio.
fn temp_path(path: &Path) -> PathBuf {
    let original = path
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    path.with_file_name(format!("{original}.tmp.{pid}.{nanos}"))
}

/// `fsync` best-effort del directorio que contiene `path`.
///
/// Abrir un directorio como [`File`] y llamar `sync_all` no está soportado en
/// todos los filesystems (algunos devuelven error "unsupported"/`EINVAL`). Se
/// ignora deliberadamente: el rename ya se publicó y este paso solo añade la
/// garantía de durabilidad de la entrada de directorio. Un fallo aquí NO debe
/// convertir una escritura exitosa en `Err`.
fn sync_parent_dir(path: &Path) {
    let Some(parent) = path.parent() else {
        return;
    };
    // `Path::parent` devuelve `Some("")` para paths sin directorio explícito
    // (p. ej. "archivo.txt"): el directorio real es ".".
    let dir = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    if let Ok(handle) = File::open(dir) {
        let _ = handle.sync_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    /// Path único en `temp_dir` para aislar cada test (pid + nanos).
    fn unique_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        std::env::temp_dir().join(format!(
            "ui_rust_fs_atomic_{tag}_{}_{nanos}.txt",
            std::process::id()
        ))
    }

    /// Tmp hermanos que quedaron en el directorio de `path` (prefijo
    /// `<nombre>.tmp.`). Vacío = limpieza correcta.
    fn tmp_leftovers(path: &Path) -> Vec<PathBuf> {
        let Some(parent) = path.parent() else {
            return Vec::new();
        };
        let Some(name) = path.file_name() else {
            return Vec::new();
        };
        let prefix = format!("{}.tmp.", name.to_string_lossy());
        let Ok(entries) = fs::read_dir(parent) else {
            return Vec::new();
        };
        entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|candidate| {
                candidate
                    .file_name()
                    .is_some_and(|file_name| file_name.to_string_lossy().starts_with(&prefix))
            })
            .collect()
    }

    /// Limpieza best-effort de destino y tmp residuales.
    fn cleanup(path: &Path) {
        let _ = fs::remove_file(path);
        for leftover in tmp_leftovers(path) {
            let _ = fs::remove_file(leftover);
        }
    }

    /// Directorio temporal único (pid + nanos) con restauración GARANTIZADA de
    /// permisos en [`Drop`].
    ///
    /// Los tests del camino de error ponen el directorio o sus archivos en modo
    /// sin escritura / sin lectura. Si un `assert!` hace panic antes de la
    /// limpieza manual, el `Drop` igualmente restaura `0o755`/`0o644` y borra el
    /// árbol: un `remove_dir_all` sobre un directorio sin permiso de escritura
    /// fallaría y ensuciaría `temp_dir` para el resto de tests.
    #[cfg(unix)]
    struct TempDirGuard {
        dir: PathBuf,
    }

    #[cfg(unix)]
    impl TempDirGuard {
        /// Crea el directorio aislado del test.
        fn new(tag: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos());
            let dir = std::env::temp_dir().join(format!(
                "ui_rust_fs_atomic_{tag}_{}_{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).expect("crear el directorio temporal del test");
            Self { dir }
        }

        /// Raíz del directorio del test.
        fn path(&self) -> &Path {
            &self.dir
        }

        /// Path de una entrada dentro del directorio del test.
        fn entry(&self, name: &str) -> PathBuf {
            self.dir.join(name)
        }

        /// Aplica un modo POSIX al directorio (`0o555` = solo lectura, `0o755`
        /// = normal). Los errores se propagan como panic del test.
        fn set_dir_mode(&self, mode: u32) {
            fs::set_permissions(&self.dir, fs::Permissions::from_mode(mode))
                .expect("cambiar el modo del directorio de test");
        }
    }

    #[cfg(unix)]
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            // Restaurar SIEMPRE antes de borrar: chmod no exige permiso de
            // escritura sobre el directorio, así que funciona aunque esté en
            // 0o555.
            let _ = fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o755));
            // Restaurar también archivos que un test pudo dejar en 0o000.
            if let Ok(entries) = fs::read_dir(&self.dir) {
                for entry in entries.flatten() {
                    let _ = fs::set_permissions(entry.path(), fs::Permissions::from_mode(0o644));
                }
            }
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    /// Ida y vuelta: escribe, lee lo mismo y no deja `.tmp` residual.
    #[test]
    fn atomic_write_roundtrip() {
        let path = unique_path("roundtrip");
        let bytes = b"contador: 42\n";

        write_atomic(&path, bytes).expect("escritura válida en temp_dir");
        assert_eq!(
            read_file(&path).expect("lectura del archivo publicado"),
            bytes.to_vec()
        );
        assert!(
            tmp_leftovers(&path).is_empty(),
            "tras un rename exitoso no debe quedar ningún archivo .tmp"
        );

        cleanup(&path);
        assert!(!path.exists(), "la limpieza del test elimina el destino");
    }

    /// `write_atomic_new` publica si no existe y se niega a pisar un destino
    /// existente, sin dejar temporales.
    #[test]
    fn write_atomic_new_never_clobbers() {
        let path = unique_path("no_clobber");
        write_atomic_new(&path, b"nuevo").expect("destino libre");
        assert_eq!(read_file(&path).unwrap(), b"nuevo".to_vec());
        let err = write_atomic_new(&path, b"otro").expect_err("destino ocupado");
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(read_file(&path).unwrap(), b"nuevo".to_vec());
        assert!(tmp_leftovers(&path).is_empty());
        cleanup(&path);
    }

    /// Reemplazo: un archivo previo con contenido viejo queda sustituido por
    /// el nuevo contenido completo.
    #[test]
    fn atomic_write_replaces_existing() {
        let path = unique_path("replace");
        fs::write(&path, b"viejo").expect("semilla del test");

        write_atomic(&path, b"nuevo").expect("reemplazo atómico");
        assert_eq!(
            read_file(&path).expect("lectura tras reemplazo"),
            b"nuevo".to_vec()
        );
        assert!(
            tmp_leftovers(&path).is_empty(),
            "sin tmp residual tras reemplazar"
        );

        cleanup(&path);
    }

    /// `read_file` distingue archivo ausente: el error es `NotFound` (el
    /// llamador decide que es "primera ejecución"), no un error genérico.
    #[test]
    fn read_missing_is_not_found() {
        let path = unique_path("missing");
        assert!(!path.exists(), "el path del test no debe existir");

        let err = read_file(&path).expect_err("leer un archivo ausente debe fallar");
        assert_eq!(
            err.kind(),
            io::ErrorKind::NotFound,
            "ausencia distinguible de corrupción"
        );

        cleanup(&path);
    }

    /// Path en un directorio inexistente: `Err` limpio, sin pánico y sin
    /// publicar nada.
    #[test]
    fn write_to_invalid_path_errors() {
        let base = unique_path("invalid");
        let missing_dir = base.with_extension("no_such_dir");
        let path = missing_dir.join("archivo.txt");
        assert!(
            !missing_dir.exists(),
            "el directorio del test no debe existir"
        );

        let result = write_atomic(&path, b"x");
        assert!(
            result.is_err(),
            "escribir en un directorio inexistente debe fallar"
        );
        assert!(!path.exists(), "no se publica ningún destino");

        cleanup(&path);
    }

    /// Directorio de solo lectura: `write_atomic` propaga `PermissionDenied`
    /// (no pánico) y no deja ningún tmp residual.
    #[cfg(unix)]
    #[test]
    fn write_to_readonly_dir_errors_and_cleans_up() {
        let guard = TempDirGuard::new("readonly_write");
        let path = guard.entry("estado.txt");
        guard.set_dir_mode(0o555);

        let err = write_atomic(&path, b"x")
            .expect_err("escribir en un directorio de solo lectura debe fallar");
        assert_eq!(
            err.kind(),
            io::ErrorKind::PermissionDenied,
            "el SO debe reportar permisos insuficientes (error real: {err:?})"
        );
        assert!(
            !path.exists(),
            "un fallo de escritura no debe publicar el destino"
        );
        assert!(
            tmp_leftovers(&path).is_empty(),
            "no debe quedar ningún archivo .tmp residual (el tmp ni se creó)"
        );
    }

    /// Atomicidad observable: si el pipeline falla antes del rename, el destino
    /// preexistente conserva su contenido VIEJO intacto (nunca se trunca).
    #[cfg(unix)]
    #[test]
    fn failed_write_preserves_existing_file() {
        let guard = TempDirGuard::new("preserve_existing");
        let path = guard.entry("estado.txt");
        // Semilla ANTES de quitar la escritura: el destino existe con contenido
        // viejo y el tmp posterior no podrá crearse en el mismo directorio.
        fs::write(&path, b"viejo-intacto").expect("semilla del destino preexistente");
        guard.set_dir_mode(0o555);

        let err = write_atomic(&path, b"nuevo")
            .expect_err("con el directorio de solo lectura el tmp no se puede crear");
        assert_eq!(
            err.kind(),
            io::ErrorKind::PermissionDenied,
            "el fallo debe ser de permisos, no otro (error real: {err:?})"
        );
        assert_eq!(
            read_file(&path).expect("el destino sigue siendo legible (dir en r-x)"),
            b"viejo-intacto".to_vec(),
            "un fallo previo al rename NO debe truncar ni reemplazar el destino"
        );
        assert!(
            tmp_leftovers(&path).is_empty(),
            "el tmp no llegó a crearse; no debe quedar residual"
        );
    }

    /// Error de LECTURA: un archivo sin permiso de lectura se distingue por su
    /// `kind`, sin fusionarse con "no hay datos".
    #[cfg(unix)]
    #[test]
    fn readonly_load_reports_error_kind() {
        let guard = TempDirGuard::new("readonly_load");
        let path = guard.entry("estado.txt");
        fs::write(&path, b"datos").expect("semilla del archivo a leer");
        // El directorio queda en 0o755: el fallo es del ARCHIVO, no del dir
        // (con 0o555 en el dir un archivo existente seguiría siendo legible).
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000))
            .expect("quitar el permiso de lectura al archivo");

        let err = read_file(&path).expect_err("leer un archivo sin permiso de lectura debe fallar");
        assert_eq!(
            err.kind(),
            io::ErrorKind::PermissionDenied,
            "un error de permisos no debe confundirse con ausencia de datos (error real: {err:?})"
        );
        assert!(
            guard.path().exists(),
            "el directorio sigue existiendo: el error es del archivo, no del árbol"
        );
    }
}
