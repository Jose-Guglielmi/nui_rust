//! Pila de navegación dentro de una captura.

use std::collections::HashSet;

/// Mayor instancia que se guarda. Deja sitio para numerar las páginas nuevas
/// aunque una captura traiga la máxima.
pub(crate) const MAX_INSTANCE: u64 = u64::MAX / 2;

/// Una página: lo justo para volver a abrirla. Sus parámetros ya pasaron por la
/// política de su ruta.
#[derive(Clone)]
pub(crate) struct SavedPage {
    pub(crate) route: Box<str>,
    pub(crate) params: Box<str>,
    pub(crate) instance: u64,
}

/// El 0 está reservado.
pub(super) fn valid_instance(instance: u64) -> bool {
    (1..=MAX_INSTANCE).contains(&instance)
}

/// Primer segmento de las rutas de `pages`.
pub(super) fn segments<'a>(pages: impl IntoIterator<Item = &'a SavedPage>) -> HashSet<String> {
    (pages.into_iter())
        .map(|page| crate::identity::page_segment(page.instance))
        .collect()
}

/// Segmento de la página a la que pertenece `path`, si es de una.
pub(super) fn page_of(path: &str) -> Option<&str> {
    let first = path.split('/').next()?;
    first.starts_with("p:").then_some(first)
}

/// ¿Pertenece `path` a una de estas páginas?
pub(super) fn is_in(segments: &HashSet<String>, path: &str) -> bool {
    !segments.is_empty() && page_of(path).is_some_and(|page| segments.contains(page))
}

/// Por qué una página guardada no vuelve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// Su ruta no está registrada.
    Unknown,
    /// Su ruta no se restaura, o trae parámetros que nadie autorizó.
    Excluded,
    /// La app la rechazó.
    Denied,
}
