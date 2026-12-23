//! R03-A / A-U5: aceptación de selectores y lectura sin clon (contrato
//! rev. 4, §A.6 y §A.9 «Selectores»).
//!
//! Para `n = 0, 1, 10, 100` selectores sobre un estado `S` con contador de
//! `Clone` manual y un campo grande (`Vec<u64>` de 10 000):
//!
//! * (a) `dispatch` que cambia lo observado → 1 clon de `S` y `n`
//!   notificaciones;
//! * (b) `dispatch` de un campo NO observado → 1 clon y 0 notificaciones;
//! * (c) `set(S nuevo)` → 0 clones (el valor se mueve) y notificaciones según
//!   cambie;
//! * (d) `Store::with` / `Signal::with` → 0 clones y mismo valor que `get()`.
//!
//! Los tests comparten el hub por defecto del binario, así que un mutex
//! estático los serializa. Los drenajes son acotados (máx. 16 lotes, cortando
//! en el primero vacío) y el contador de clones se resetea justo antes de la
//! operación medida.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use engine::state::{Computed, StateRuntime, Store, Subscription};

/// Cantidad de campos proyectables (uno por selector como máximo).
const CAMPOS: usize = 100;

/// Tamaño del campo grande del estado.
const GRANDE: usize = 10_000;

/// Serializa los tests de este binario: comparten el hub por defecto.
static TEST_LOCK: Mutex<()> = Mutex::new(());

/// Clones de `Estado` desde el último reset (impl `Clone` manual).
static CLONES: AtomicUsize = AtomicUsize::new(0);

fn lock_tests() -> MutexGuard<'static, ()> {
    TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

/// Estado de prueba: `n` campos observables + un campo no observado + un
/// `Vec<u64>` grande (así un clon accidental se nota en el contador).
#[derive(PartialEq, Debug)]
struct Estado {
    campos: [u64; CAMPOS],
    no_observado: u64,
    grande: Vec<u64>,
}

impl Clone for Estado {
    fn clone(&self) -> Self {
        CLONES.fetch_add(1, Ordering::SeqCst);
        Self {
            campos: self.campos,
            no_observado: self.no_observado,
            grande: self.grande.clone(),
        }
    }
}

fn estado_inicial() -> Estado {
    Estado {
        campos: [0; CAMPOS],
        no_observado: 0,
        grande: vec![7_u64; GRANDE],
    }
}

/// Drenaje acotado: máximo 16 lotes y corta en el primero vacío.
fn drenar(runtime: &StateRuntime) {
    for _ in 0..16 {
        if !runtime.drain() {
            break;
        }
    }
}

/// Store + runtime + selectores vivos (`Computed`) + suscripciones (`n`
/// contadores que suman en `notificaciones`).
struct Banco {
    store: Store<Estado>,
    runtime: StateRuntime,
    notificaciones: Arc<AtomicUsize>,
    _handles: Vec<Subscription>,
    _selectors: Vec<Computed<u64>>,
}

/// Construye el banco con `n` selectores; cada selector `i` proyecta
/// `campos[i]`. Drena cualquier residuo de la creación antes de medir.
fn banco(n: usize) -> Banco {
    let store = Store::new(estado_inicial());
    let runtime = StateRuntime::new();
    let notificaciones = Arc::new(AtomicUsize::new(0));
    let mut selectors = Vec::with_capacity(n);
    let mut handles = Vec::with_capacity(n);

    for i in 0..n {
        let selector = store.select(move |s: &Estado| s.campos[i]);
        let contador = Arc::clone(&notificaciones);
        handles.push(selector.subscribe(move |_valor: &u64| {
            contador.fetch_add(1, Ordering::SeqCst);
        }));
        selectors.push(selector);
    }

    drenar(&runtime);
    Banco {
        store,
        runtime,
        notificaciones,
        _handles: handles,
        _selectors: selectors,
    }
}

/// (a) `dispatch` que cambia el campo observado por cada selector:
/// exactamente 1 clon de `S` en total y `n` notificaciones.
#[test]
fn a_dispatch_campo_observado_clona_una_vez_y_notifica_n() {
    let _serial = lock_tests();

    for n in [0_usize, 1, 10, 100] {
        let banco = banco(n);
        CLONES.store(0, Ordering::SeqCst);
        banco.notificaciones.store(0, Ordering::SeqCst);

        let cambio = banco.store.dispatch(|s| {
            if n == 0 {
                // Sin selectores no hay campo observado: cambia el estado para
                // que el dispatch sea real y el conteo de clones tenga sentido.
                s.no_observado = s.no_observado.wrapping_add(1);
            } else {
                for campo in s.campos.iter_mut().take(n) {
                    *campo = campo.wrapping_add(1);
                }
            }
        });
        assert!(cambio, "el dispatch de (a) debe cambiar el estado (n={n})");

        drenar(&banco.runtime);

        let clones = CLONES.load(Ordering::SeqCst);
        let notificaciones = banco.notificaciones.load(Ordering::SeqCst);
        assert_eq!(
            clones, 1,
            "(a) n={n}: dispatch clona el candidato UNA vez y los selectores no clonan S"
        );
        assert_eq!(
            notificaciones, n,
            "(a) n={n}: cada selector observado notifica exactamente una vez"
        );
    }
}

/// (b) `dispatch` que cambia un campo NO observado: 1 clon y 0
/// notificaciones (skip por igualdad de la proyección).
#[test]
fn b_dispatch_campo_no_observado_clona_una_vez_y_no_notifica() {
    let _serial = lock_tests();

    for n in [0_usize, 1, 10, 100] {
        let banco = banco(n);
        CLONES.store(0, Ordering::SeqCst);
        banco.notificaciones.store(0, Ordering::SeqCst);

        let cambio = banco
            .store
            .dispatch(|s| s.no_observado = s.no_observado.wrapping_add(1));
        assert!(cambio, "el dispatch de (b) debe cambiar el estado (n={n})");

        drenar(&banco.runtime);

        let clones = CLONES.load(Ordering::SeqCst);
        let notificaciones = banco.notificaciones.load(Ordering::SeqCst);
        assert_eq!(clones, 1, "(b) n={n}: solo el clon del candidato de update");
        assert_eq!(
            notificaciones, 0,
            "(b) n={n}: ninguna proyección cambió, ningún selector notifica"
        );
    }
}

/// (c) `set(S nuevo)`: 0 clones (el valor se MUEVE al `Arc` nuevo) y las
/// notificaciones corresponden a si la proyección cambió o no.
#[test]
fn c_set_mueve_el_estado_sin_clonar() {
    let _serial = lock_tests();

    for n in [0_usize, 1, 10, 100] {
        let banco = banco(n);

        // Primer set: cambia el campo que observa cada selector.
        let mut nuevo = estado_inicial();
        if n == 0 {
            nuevo.no_observado = 1;
        } else {
            for campo in nuevo.campos.iter_mut().take(n) {
                *campo = 1;
            }
        }

        CLONES.store(0, Ordering::SeqCst);
        banco.notificaciones.store(0, Ordering::SeqCst);

        let cambio = banco.store.signal().set(nuevo);
        assert!(cambio, "(c) n={n}: el primer set debe cambiar el estado");
        drenar(&banco.runtime);

        assert_eq!(
            CLONES.load(Ordering::SeqCst),
            0,
            "(c) n={n}: set mueve el valor, no clona S"
        );
        assert_eq!(
            banco.notificaciones.load(Ordering::SeqCst),
            n,
            "(c) n={n}: notifican los selectores cuya proyección cambió"
        );

        // Segundo set con el MISMO valor: 0 clones y 0 notificaciones.
        // El `get` previo (fuera de la medición) sí clona, por eso se resetea
        // después de obtenerlo.
        let igual = banco.store.get();
        CLONES.store(0, Ordering::SeqCst);
        banco.notificaciones.store(0, Ordering::SeqCst);

        let cambio = banco.store.signal().set(igual);
        assert!(!cambio, "(c) n={n}: set al mismo valor no cambia nada");
        drenar(&banco.runtime);

        assert_eq!(
            CLONES.load(Ordering::SeqCst),
            0,
            "(c) n={n}: set sin cambio tampoco clona S"
        );
        assert_eq!(
            banco.notificaciones.load(Ordering::SeqCst),
            0,
            "(c) n={n}: sin cambio de proyección no hay notificaciones"
        );
    }
}

/// (d) `Store::with` y `Signal::with` no clonan `S` y devuelven lo mismo que
/// `get()`.
#[test]
fn d_with_no_clona_y_coincide_con_get() {
    let _serial = lock_tests();

    for n in [0_usize, 1, 10, 100] {
        let banco = banco(n);

        CLONES.store(0, Ordering::SeqCst);
        let via_store = banco
            .store
            .with(|s| (s.campos[0], s.no_observado, s.grande.len()));
        assert_eq!(
            CLONES.load(Ordering::SeqCst),
            0,
            "(d) n={n}: Store::with no clona S"
        );

        CLONES.store(0, Ordering::SeqCst);
        let via_signal = banco
            .store
            .signal()
            .with(|s| (s.campos[0], s.no_observado, s.grande.len()));
        assert_eq!(
            CLONES.load(Ordering::SeqCst),
            0,
            "(d) n={n}: Signal::with no clona S"
        );

        // `get()` sí clona (firma conservada): la comparación se hace al final.
        let via_get = banco.store.get();
        let desde_get = (
            via_get.campos[0],
            via_get.no_observado,
            via_get.grande.len(),
        );
        assert_eq!(
            via_store, desde_get,
            "(d) n={n}: Store::with devuelve lo mismo que get()"
        );
        assert_eq!(
            via_signal, desde_get,
            "(d) n={n}: Signal::with devuelve lo mismo que get()"
        );
    }
}
