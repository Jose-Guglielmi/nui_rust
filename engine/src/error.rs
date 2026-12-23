//! Tipos de error del motor.

use std::error::Error;
use std::fmt;

/// Error que puede devolver cualquier operación pública del motor.
#[derive(Debug)]
pub enum EngineError {
    /// No se pudo crear el event loop de `winit`.
    EventLoop(winit::error::EventLoopError),
    /// No se pudo crear la ventana.
    WindowCreation(winit::error::OsError),
    /// No se pudo crear la superficie de `wgpu` a partir de la ventana.
    SurfaceCreation(wgpu::CreateSurfaceError),
    /// No hay ningún adaptador GPU compatible (p. ej. Metal en macOS).
    NoAdapter,
    /// No se pudo crear el device lógico de `wgpu`.
    RequestDevice(wgpu::RequestDeviceError),
    /// La superficie no soporta ningún formato de color.
    NoSurfaceFormat,
    /// La superficie no soporta ningún modo de alpha compositing.
    NoAlphaMode,
    /// La superficie se perdió; hay que recrear instance/surface.
    SurfaceLost,
    /// Hubo un error de validación de `wgpu` al pedir la textura de la superficie.
    SurfaceValidation,
    /// El device lógico de la GPU se perdió o reportó un error no capturado.
    ///
    /// A diferencia de [`EngineError::SurfaceLost`] (swapchain roto: basta
    /// re-crear la superficie) y de [`EngineError::SurfaceValidation`] (error
    /// de la aplicación: las re-creaciones NO lo curan), este fallo invalida
    /// el device entero. La única recuperación posible es recrear el renderer
    /// completo —instance, adapter, device y surface NUEVOS—, que es
    /// exactamente lo que hace el motor al detectarlo vía
    /// `Renderer::device_lost` (con el presupuesto acotado de recuperación).
    DeviceLost,
    /// El hub de estado está en uso: ligado a otra `App` viva o con un
    /// drenaje activo (D-R03-15, R03-A).
    ///
    /// Solo se admite una `App` por proceso a la vez (contrato R03 §A.7):
    /// `run`/`run_with_options` y `run_android*` ligan el hub por defecto en
    /// cuanto crean el event loop. Si ya hay una ligadura vigente, el arranque
    /// se rechaza antes de crear ventana y superficie.
    ///
    /// La ligadura NO espera a un drenaje en curso: si el hub tiene un drenaje
    /// activo, se rechaza de inmediato (un nuevo intento tras terminar el
    /// drenaje se acepta si no hay otra `App` ligada).
    StateHubInUse,
    /// Código de la app o del motor entró en pánico en Android (fase y mensaje
    /// originales). El motor lo contuvo y cerró la Activity.
    Panicked(String),
    /// wgpu rechazó con un error de validación los pipelines o recursos que
    /// el renderer crea al iniciarse (p. ej. un shader que pide una capacidad
    /// que el adaptador no tiene, P073). Se devuelve en vez de dejar un
    /// renderer inválido; las re-creaciones con el mismo adaptador no lo
    /// curan.
    GpuPipeline {
        /// Variante del shader de rects compilada (`f16` o `compatible`).
        rect_shader: &'static str,
        /// Primer error de validación que informó wgpu.
        message: String,
    },
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EventLoop(e) => write!(f, "no se pudo crear el event loop: {e}"),
            Self::WindowCreation(e) => write!(f, "no se pudo crear la ventana: {e}"),
            Self::SurfaceCreation(e) => write!(f, "no se pudo crear la superficie: {e}"),
            Self::NoAdapter => write!(f, "no se encontró ningún adaptador GPU compatible"),
            Self::RequestDevice(e) => write!(f, "no se pudo crear el device: {e}"),
            Self::NoSurfaceFormat => write!(f, "la superficie no soporta ningún formato de color"),
            Self::NoAlphaMode => write!(f, "la superficie no soporta ningún alpha mode"),
            Self::SurfaceLost => write!(f, "la superficie se perdió y hay que recrearla"),
            Self::SurfaceValidation => write!(f, "error de validación de wgpu en la superficie"),
            Self::DeviceLost => write!(
                f,
                "el device de la GPU se perdió (error no capturado); hay que recrear el renderer completo"
            ),
            Self::StateHubInUse => write!(
                f,
                "el hub de estado está en uso (ligado a otra App viva o con un drenaje activo); una App por proceso"
            ),
            Self::Panicked(detail) => write!(f, "pánico contenido en {detail}"),
            Self::GpuPipeline {
                rect_shader,
                message,
            } => write!(
                f,
                "el adaptador GPU rechazó los pipelines del renderer (shader de rects {rect_shader}): {message}"
            ),
        }
    }
}

impl Error for EngineError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::EventLoop(e) => Some(e),
            Self::WindowCreation(e) => Some(e),
            Self::SurfaceCreation(e) => Some(e),
            Self::RequestDevice(e) => Some(e),
            Self::NoAdapter
            | Self::NoSurfaceFormat
            | Self::NoAlphaMode
            | Self::SurfaceLost
            | Self::SurfaceValidation
            | Self::DeviceLost
            | Self::StateHubInUse
            | Self::Panicked(_)
            | Self::GpuPipeline { .. } => None,
        }
    }
}

impl From<winit::error::EventLoopError> for EngineError {
    fn from(e: winit::error::EventLoopError) -> Self {
        Self::EventLoop(e)
    }
}

impl From<winit::error::OsError> for EngineError {
    fn from(e: winit::error::OsError) -> Self {
        Self::WindowCreation(e)
    }
}

impl From<wgpu::CreateSurfaceError> for EngineError {
    fn from(e: wgpu::CreateSurfaceError) -> Self {
        Self::SurfaceCreation(e)
    }
}

impl From<wgpu::RequestDeviceError> for EngineError {
    fn from(e: wgpu::RequestDeviceError) -> Self {
        Self::RequestDevice(e)
    }
}

/// Error de persistencia de un [`Store`](crate::state::Store).
///
/// Se mantiene SEPARADO de [`EngineError`] a propósito: `EngineError` describe
/// fallos de arranque gráfico (event loop, ventana, superficie, device) y no
/// debe crecer con variantes de E/S que ningún `match` de la capa de ventana
/// necesita. Además, esta API es ADITIVA: las apps que usan
/// [`PersistCodec`](crate::state::persistence::PersistCodec) y
/// [`persist`](crate::state::persistence::persist) no cambian en nada.
///
/// # Ausencia vs error
///
/// El codec clásico devuelve `Option<S>`, donde `None` funde dos situaciones
/// distintas: "no hay datos" (primera ejecución) y "había datos y no se
/// pudieron leer" (archivo corrupto, E/S). Con [`PersistError`] y
/// [`FallibleCodec`](crate::state::persistence::FallibleCodec) el consumidor
/// puede distinguirlas:
///
/// * `Ok(None)` → no hay datos guardados (primera ejecución).
/// * `Ok(Some(s))` → había datos válidos y se restauran.
/// * `Err(e)` → había datos y fallaron; `e` dice si fue E/S o corrupción.
///
/// # Hilos y `Clone`
///
/// El tipo es `Send + Sync` (lo exigen los hooks de error, que cruzan el hilo
/// UI durante el drenaje), pero NO implementa `Clone`: `std::io::Error` no es
/// clonable. Si un consumidor necesita conservar el fallo, puede quedarse con
/// su `Display`/`Debug` en el hook.
#[derive(Debug)]
pub enum PersistError {
    /// Fallo de E/S leyendo o escribiendo el estado persistido.
    Io {
        /// Ruta del backend afectada, si se conoce (p. ej. el archivo).
        path: Option<String>,
        /// Error original de `std::io`.
        source: std::io::Error,
    },
    /// Había datos guardados, pero no se pudieron decodificar (formato
    /// corrupto, versión incompatible, parser del usuario que falla...).
    Corrupt {
        /// Ruta del backend afectada, si se conoce.
        path: Option<String>,
        /// Descripción del problema de decodificación, ya en texto.
        message: String,
    },
}

/// Clasificación de un [`PersistError`] (ver [`PersistError::kind`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PersistErrorKind {
    /// El destino no existe.
    NotFound,
    /// Se leyeron los datos y el decodificador los declaró corruptos.
    Corrupt,
    /// El sistema denegó el acceso.
    PermissionDenied,
    /// La ruta es un directorio, no un archivo.
    IsDirectory,
    /// La ruta no puede contener el archivo: falta el directorio padre, un
    /// componente no es directorio, enlace roto o archivo especial.
    InvalidPath,
    /// Error de E/S que puede desaparecer al reintentar.
    Transient,
    /// La decodificación falló por una causa que NO demuestra corrupción (el
    /// decodificador devolvió un [`PersistError::Io`]).
    Decode,
    /// Guardado rechazado: en el destino hay datos que no se pudieron
    /// recuperar y no se van a sobrescribir.
    Unrecovered,
    /// El codec entró en pánico al guardar.
    Panicked,
    /// Otro error de E/S.
    Other,
}

/// Marca interna que viaja dentro de un `io::Error` para conservar la
/// clasificación sin añadir variantes a [`PersistError`] (rompería los `match`
/// exhaustivos existentes).
#[derive(Debug)]
struct Classified {
    kind: PersistErrorKind,
    message: String,
}

impl fmt::Display for Classified {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl Error for Classified {}

/// `true` para errores de E/S que pueden desaparecer al reintentar.
pub(crate) fn is_transient(error: &std::io::Error) -> bool {
    use std::io::ErrorKind as K;
    // ENFILE (23) y EMFILE (24): descriptores agotados, sin `ErrorKind` propio.
    let out_of_descriptors = cfg!(unix) && matches!(error.raw_os_error(), Some(23 | 24));
    out_of_descriptors
        || matches!(
            error.kind(),
            K::Interrupted | K::WouldBlock | K::TimedOut | K::ResourceBusy
        )
}

impl PersistError {
    /// (crate) Error de E/S con clasificación explícita.
    pub(crate) fn classified(
        kind: PersistErrorKind,
        io: std::io::ErrorKind,
        message: String,
    ) -> Self {
        Self::from(std::io::Error::new(io, Classified { kind, message }))
    }

    /// Clasifica el fallo para decidir cómo actuar sin inspeccionar textos.
    #[must_use]
    pub fn kind(&self) -> PersistErrorKind {
        use std::io::ErrorKind as K;
        let source = match self {
            Self::Corrupt { .. } => return PersistErrorKind::Corrupt,
            Self::Io { source, .. } => source,
        };
        if let Some(classified) = source
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<Classified>())
        {
            return classified.kind;
        }
        match source.kind() {
            K::NotFound => PersistErrorKind::NotFound,
            K::PermissionDenied => PersistErrorKind::PermissionDenied,
            K::IsADirectory => PersistErrorKind::IsDirectory,
            K::NotADirectory | K::InvalidFilename => PersistErrorKind::InvalidPath,
            _ if is_transient(source) => PersistErrorKind::Transient,
            _ => PersistErrorKind::Other,
        }
    }

    /// Construye un error de datos corruptos sin ruta conocida.
    ///
    /// Encadena [`PersistError::with_path`] para adjuntar el backend afectado.
    pub fn corrupt(message: impl Into<String>) -> Self {
        Self::Corrupt {
            path: None,
            message: message.into(),
        }
    }

    /// Adjunta (o reemplaza) la ruta del backend afectada.
    ///
    /// Aplica a ambas variantes, de modo que un `From<std::io::Error>` (que no
    /// conoce la ruta) se puede completar en el sitio que sí la conoce:
    ///
    /// ```ignore
    /// let error = PersistError::from(io_error).with_path("estado.json");
    /// ```
    #[must_use]
    pub fn with_path(mut self, path: impl Into<String>) -> Self {
        let path = Some(path.into());
        match &mut self {
            Self::Io { path: slot, .. } | Self::Corrupt { path: slot, .. } => *slot = path,
        }
        self
    }

    /// Ruta del backend afectada, si se conoce.
    #[must_use]
    pub fn path(&self) -> Option<&str> {
        match self {
            Self::Io { path, .. } | Self::Corrupt { path, .. } => path.as_deref(),
        }
    }
}

impl fmt::Display for PersistError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io {
                path: Some(path),
                source,
            } => write!(
                f,
                "fallo de E/S al persistir el estado en `{path}`: {source}"
            ),
            Self::Io { path: None, source } => {
                write!(f, "fallo de E/S al persistir el estado: {source}")
            }
            Self::Corrupt {
                path: Some(path),
                message,
            } => write!(
                f,
                "datos persistidos ilegibles en `{path}` (corruptos o de formato incompatible): {message}"
            ),
            Self::Corrupt {
                path: None,
                message,
            } => write!(
                f,
                "datos persistidos ilegibles (corruptos o de formato incompatible): {message}"
            ),
        }
    }
}

impl Error for PersistError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Corrupt { .. } => None,
        }
    }
}

impl From<std::io::Error> for PersistError {
    /// Envuelve un error de E/S SIN ruta (el `From` no la conoce); usar
    /// [`PersistError::with_path`] para adjuntarla.
    fn from(source: std::io::Error) -> Self {
        Self::Io { path: None, source }
    }
}

#[cfg(test)]
mod tests {
    use super::{EngineError, PersistError};

    /// `StateHubInUse` describe la exclusividad del hub (ligadura o drenaje
    /// activo) y no encadena causa.
    #[test]
    fn state_hub_in_use_display_and_source() {
        let error = EngineError::StateHubInUse;
        let text = error.to_string();
        assert!(
            text.contains("hub de estado está en uso"),
            "describe el uso del hub: {text}"
        );
        assert!(
            text.contains("otra App viva"),
            "describe la ligadura vigente: {text}"
        );
        assert!(
            text.contains("drenaje activo"),
            "describe el drenaje activo: {text}"
        );
        assert!(
            text.contains("una App por proceso"),
            "explica la restricción: {text}"
        );
        assert!(
            std::error::Error::source(&error).is_none(),
            "StateHubInUse no encadena causa"
        );
    }

    /// `Io` describe la ruta y expone el error de E/S como `source`.
    #[test]
    fn persist_error_io_display_and_source() {
        let error = PersistError::from(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "permiso denegado",
        ))
        .with_path("estado.json");

        let text = error.to_string();
        assert!(text.contains("E/S"), "describe el fallo de E/S: {text}");
        assert!(text.contains("estado.json"), "incluye la ruta: {text}");
        assert!(
            text.contains("permiso denegado"),
            "incluye la causa: {text}"
        );
        assert_eq!(error.path(), Some("estado.json"));

        let source = std::error::Error::source(&error).expect("Io expone su causa");
        assert!(source.to_string().contains("permiso denegado"));
    }

    /// `From<std::io::Error>` deja la ruta sin fijar hasta `with_path`.
    #[test]
    fn persist_error_from_io_has_no_path() {
        let error = PersistError::from(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no existe",
        ));

        assert_eq!(error.path(), None);
        assert!(error.to_string().contains("no existe"));
        assert!(std::error::Error::source(&error).is_some());
    }

    /// `Corrupt` describe el problema, no tiene causa encadenada y conserva la
    /// ruta cuando se adjunta.
    #[test]
    fn persist_error_corrupt_display_without_source() {
        let error = PersistError::corrupt("json inválido").with_path("estado.json");

        let text = error.to_string();
        assert!(text.contains("json inválido"), "incluye el mensaje: {text}");
        assert!(text.contains("estado.json"), "incluye la ruta: {text}");
        assert!(
            std::error::Error::source(&error).is_none(),
            "Corrupt no encadena causa"
        );
    }
}
