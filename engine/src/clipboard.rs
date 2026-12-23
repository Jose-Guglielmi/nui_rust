//! Clipboard v1: fachada de texto plano sobre `arboard` en
//! macOS/Linux/Windows y sobre el backend JNI propio en Android.
//!
//! La dependencia `arboard` se compila solo en no-Android (gate
//! `cfg(not(target_os = "android"))` en `Cargo.toml`). En Android la fachada
//! delega en `crate::android_clipboard`, un puente JNI PRIVADO que instala
//! `run_android_with_options` cuando la `Activity` está viva.
//!
//! # Contrato Android
//!
//! * Las operaciones son SÍNCRONAS en el hilo UI y sólo ocurren en un Paste/
//!   Copy explícito: no hay polling, listeners ni caché de contenido.
//! * Sin backend instalado, toda operación devuelve
//!   [`ClipboardError::Unsupported`].
//! * Con backend instalado pero la app en background/sin foco, las
//!   operaciones fallan cerradas con [`ClipboardError::Backend`] (mensaje
//!   estático). [`Clipboard::is_supported`] sólo indica que el backend está
//!   instalado: no lee el clipboard, no garantiza que haya un clip ni que la
//!   ventana tenga foco ahora mismo.
//!
//! En desktop el comportamiento y los errores de `arboard` no cambian.

use std::fmt;

/// Errores de la fachada de clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardError {
    /// No hay backend disponible: plataforma sin soporte o, en Android, el
    /// puente JNI no está instalado.
    Unsupported,
    /// Fallo del backend nativo (detalle en el String) o gate de estado del
    /// backend Android (app fuera de primer plano). El detalle es estático y
    /// nunca incluye contenido del usuario ni mensajes de excepciones Java.
    Backend(String),
}

impl fmt::Display for ClipboardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClipboardError::Unsupported => {
                write!(f, "clipboard no soportado en esta plataforma")
            }
            ClipboardError::Backend(detail) => {
                write!(f, "error del backend de clipboard: {detail}")
            }
        }
    }
}

impl std::error::Error for ClipboardError {}

#[cfg(not(target_os = "android"))]
impl From<arboard::Error> for ClipboardError {
    fn from(error: arboard::Error) -> Self {
        ClipboardError::Backend(error.to_string())
    }
}

/// Clipboard de texto plano. Crea UNA instancia por app y compártela
/// (`Rc<RefCell<Clipboard>>`) entre los campos de texto.
///
/// En Android el handle es unitario y perezoso: no consulta el backend al
/// crearse. Cada operación resuelve la instalación vigente y falla cerrada si
/// no la hay o si la app no está en primer plano.
///
/// En desktop el handle puede ser perezoso ([`Clipboard::lazy`]): no abre
/// `arboard` hasta el primer `get_text`/`set_text`; si esa apertura falla, la
/// operación falla cerrada y el handle sigue sin inicializar.
pub struct Clipboard {
    #[cfg(not(target_os = "android"))]
    inner: Option<arboard::Clipboard>,
}

impl Clipboard {
    /// true si hay un backend utilizable.
    ///
    /// * Desktop: `arboard` está compilado, así que es `true`.
    /// * Android: refleja si `run_android_with_options` ya instaló el puente
    ///   JNI. NO lee el clipboard, NO comprueba que haya un clip y NO garantiza
    ///   foco/primer plano; el gate real se aplica en cada operación.
    #[must_use]
    pub fn is_supported() -> bool {
        #[cfg(not(target_os = "android"))]
        {
            true
        }
        #[cfg(target_os = "android")]
        {
            crate::android_clipboard::is_supported()
        }
    }

    /// Crea la instancia.
    ///
    /// En desktop abre el backend `arboard`. En Android devuelve un handle
    /// perezoso (`Ok`) aunque el puente aún no esté instalado: las operaciones
    /// devolverán [`ClipboardError::Unsupported`] hasta que exista backend.
    pub fn new() -> Result<Self, ClipboardError> {
        #[cfg(not(target_os = "android"))]
        {
            let inner = arboard::Clipboard::new().map_err(ClipboardError::from)?;
            Ok(Self { inner: Some(inner) })
        }
        #[cfg(target_os = "android")]
        {
            Ok(Self {})
        }
    }

    /// Handle perezoso del clipboard del sistema (solo desktop).
    ///
    /// No abre `arboard` al crearse: el backend se construye en el primer
    /// [`Clipboard::get_text`]/[`Clipboard::set_text`]. Si `arboard` falla al
    /// abrirse, la operación devuelve [`ClipboardError::Backend`] y el handle
    /// permanece sin inicializar, de modo que los siguientes usos lo reintentan
    /// y también fallan cerrados.
    #[cfg(not(target_os = "android"))]
    #[must_use]
    pub(crate) fn lazy() -> Self {
        Self { inner: None }
    }

    /// Backend desktop, abriéndolo en el primer uso real.
    #[cfg(not(target_os = "android"))]
    fn backend(&mut self) -> Result<&mut arboard::Clipboard, ClipboardError> {
        if self.inner.is_none() {
            self.inner = Some(arboard::Clipboard::new().map_err(ClipboardError::from)?);
        }
        match self.inner.as_mut() {
            Some(inner) => Ok(inner),
            None => Err(ClipboardError::Unsupported),
        }
    }

    /// true si el handle desktop ya abrió `arboard`. Solo para tests.
    #[cfg(all(not(target_os = "android"), test))]
    #[must_use]
    pub(crate) fn is_initialized(&self) -> bool {
        self.inner.is_some()
    }

    /// Handle por defecto de la plataforma.
    ///
    /// Disponible en Android (producción y tests) y en tests de host, donde
    /// verifica que desktop devuelve `None`. En producción desktop el método
    /// no se compila: no tiene consumidor (los controles lo usan solo bajo
    /// `cfg(target_os = "android")`) y no se deja un item sin uso.
    ///
    /// * Android: `Some(handle)` perezoso. Se puede construir ANTES de que
    ///   `run_android_with_options` instale el backend; no hay estado global
    ///   del handle (es unitario) y no se toca JNI aquí.
    /// * Desktop (solo tests): `None`; el default de producción desktop se
    ///   construye con [`Clipboard::lazy`] desde `text_editor_common`.
    #[cfg(any(target_os = "android", test))]
    #[must_use]
    pub(crate) fn platform_default() -> Option<Self> {
        #[cfg(target_os = "android")]
        {
            Some(Self {})
        }
        #[cfg(not(target_os = "android"))]
        {
            None
        }
    }

    /// Lee texto plano del portapapeles.
    ///
    /// En Android es una lectura explícita (Paste): el gate de primer plano y
    /// de instalación se evalúa antes de tocar la JVM. No se convierte un
    /// `Uri`/`Intent` a texto y no se cachea el resultado.
    pub fn get_text(&mut self) -> Result<String, ClipboardError> {
        #[cfg(not(target_os = "android"))]
        {
            self.backend()?.get_text().map_err(ClipboardError::from)
        }
        #[cfg(target_os = "android")]
        {
            crate::android_clipboard::get_text()
        }
    }

    /// Escribe texto plano al portapapeles.
    ///
    /// En Android usa `ClipData.newPlainText` + `setPrimaryClip` con el mismo
    /// gate de primer plano/instalación. El texto se limita antes de las
    /// conversiones Java y no se trunca.
    pub fn set_text(&mut self, text: String) -> Result<(), ClipboardError> {
        #[cfg(not(target_os = "android"))]
        {
            self.backend()?.set_text(text).map_err(ClipboardError::from)
        }
        #[cfg(target_os = "android")]
        {
            crate::android_clipboard::set_text(&text)
        }
    }
}

/// Serializa el uso del portapapeles REAL del host en los tests.
///
/// `arboard` (desktop) no es seguro para acceso concurrente: la suite de tests
/// corre en paralelo por defecto y varios tests comparten el mismo
/// portapapeles. Cada helper de test adquiere este guard y lo mantiene vivo
/// hasta terminar, de modo que solo un test toca el backend a la vez. Un
/// `Mutex` envenenado por un test que falló se recupera con `into_inner`.
#[cfg(test)]
pub(crate) fn host_clipboard_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    match LOCK.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

#[cfg(test)]
mod tests {
    use super::Clipboard;
    #[cfg(target_os = "android")]
    use super::ClipboardError;

    #[test]
    fn is_supported_matches_backend() {
        #[cfg(not(target_os = "android"))]
        assert!(Clipboard::is_supported());
        #[cfg(target_os = "android")]
        assert_eq!(
            Clipboard::is_supported(),
            crate::android_clipboard::is_supported()
        );
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn platform_default_es_none_en_desktop() {
        assert!(
            Clipboard::platform_default().is_none(),
            "desktop conserva arboard vía Clipboard::new"
        );
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn lazy_desktop_no_abre_backend_al_crearse() {
        let clipboard = Clipboard::lazy();
        assert!(
            !clipboard.is_initialized(),
            "el default perezoso no debe abrir arboard al montar"
        );
    }

    #[cfg(target_os = "android")]
    #[test]
    fn platform_default_android_es_handle_perezoso() {
        assert!(
            Clipboard::platform_default().is_some(),
            "el handle Android no depende de la instalación al construirse"
        );
    }

    #[cfg(target_os = "android")]
    #[test]
    fn android_sin_backend_falla_cerrado() {
        if Clipboard::is_supported() {
            // Una instalación real (si la hubiera) hace la prueba no
            // determinista; el contrato de ausencia se prueba sin ella.
            return;
        }
        let mut clipboard = Clipboard::new().expect("handle perezoso");
        assert_eq!(clipboard.get_text(), Err(ClipboardError::Unsupported));
        assert_eq!(
            clipboard.set_text("x".to_owned()),
            Err(ClipboardError::Unsupported)
        );
    }
}
