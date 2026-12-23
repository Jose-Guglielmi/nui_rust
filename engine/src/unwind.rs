//! Terminar un trabajo hecho de partes independientes aunque falle alguna.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

/// (interno del motor) El primer pánico de varias unidades de trabajo independientes.
/// Corren todas y al final se propaga ese. Para el crate `ui`; no forma parte de la API
/// estable.
///
/// Cada pánico ya pasó por el panic hook del proceso cuando ocurrió: los que no se propagan
/// tampoco se ocultan.
///
/// Una unidad no debe dejar a medias algo que use otra. Con `panic = "abort"` no hay nada
/// que contener.
#[doc(hidden)]
#[derive(Default)]
#[must_use = "`resume` propaga el pánico; sin llamarla se pierde"]
pub struct FirstPanic(Option<Box<dyn Any + Send>>);

impl FirstPanic {
    pub const fn new() -> Self {
        Self(None)
    }

    /// Corre `unit`. Un pánico se guarda, si es el primero.
    pub fn run(&mut self, unit: impl FnOnce()) {
        if let Err(payload) = catch_unwind(AssertUnwindSafe(unit)) {
            self.keep(payload);
        }
    }

    pub(crate) fn keep(&mut self, payload: Box<dyn Any + Send>) {
        if self.0.is_none() {
            self.0 = Some(payload);
        } else {
            discard(payload);
        }
    }

    /// ¿Falló alguna?
    pub fn happened(&self) -> bool {
        self.0.is_some()
    }

    /// Propaga el primer pánico, si lo hubo.
    ///
    /// Si este hilo ya está propagando otro no lanza un segundo, que terminaría el proceso:
    /// se propaga aquel.
    pub fn resume(self) {
        match self.0 {
            Some(payload) if std::thread::panicking() => discard(payload),
            Some(payload) => resume_unwind(payload),
            None => {}
        }
    }
}

/// Destruye lo que llevaba un pánico. También es código de la aplicación.
fn discard(payload: Box<dyn Any + Send>) {
    if let Err(second) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
        // No se arriesga un tercero: se pierde su memoria.
        std::mem::forget(second);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mensaje(payload: Box<dyn Any + Send>) -> &'static str {
        payload.downcast_ref::<&str>().copied().unwrap_or("otro")
    }

    #[test]
    fn corren_todas_y_se_propaga_el_primero() {
        let mut corrieron = Vec::new();
        let salio = catch_unwind(AssertUnwindSafe(|| {
            let mut panics = FirstPanic::new();
            for n in 0..4 {
                panics.run(|| {
                    corrieron.push(n);
                    match n {
                        1 => panic!("primero"),
                        2 => panic!("segundo"),
                        _ => {}
                    }
                });
            }
            assert!(panics.happened());
            panics.resume();
        }));
        assert_eq!(corrieron, [0, 1, 2, 3]);
        assert_eq!(mensaje(salio.unwrap_err()), "primero");
    }

    #[test]
    fn sin_panicos_no_propaga_nada() {
        let mut panics = FirstPanic::new();
        panics.run(|| {});
        assert!(!panics.happened());
        panics.resume();
    }

    /// Lo que lleva un pánico también puede fallar al destruirse.
    #[test]
    fn un_payload_que_falla_al_destruirse_no_se_escapa() {
        struct Malo;
        impl Drop for Malo {
            fn drop(&mut self) {
                panic!("destructor");
            }
        }
        let mut panics = FirstPanic::new();
        panics.run(|| panic!("primero"));
        panics.run(|| std::panic::panic_any(Malo));
        let salio = catch_unwind(AssertUnwindSafe(|| panics.resume()));
        assert_eq!(mensaje(salio.unwrap_err()), "primero");
    }

    /// Dentro de un desenrollado no lanza otro: el proceso seguiría a un abort.
    #[test]
    fn durante_otro_panico_no_lanza_un_segundo() {
        struct AlSalir;
        impl Drop for AlSalir {
            fn drop(&mut self) {
                let mut panics = FirstPanic::new();
                panics.run(|| panic!("de la limpieza"));
                assert!(panics.happened());
                panics.resume();
            }
        }
        let salio = catch_unwind(|| {
            let _guarda = AlSalir;
            panic!("original");
        });
        assert_eq!(mensaje(salio.unwrap_err()), "original");
    }
}
