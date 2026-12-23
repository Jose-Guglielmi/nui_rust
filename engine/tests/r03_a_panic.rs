//! R03-A / A-U4: aceptación de panic aislado (contrato rev. 4, §A.5 y §A.9).
//!
//! Cubre E9 (un callback que paniquea no desenrolla el drenaje: el resto del
//! lote se entrega y la suscripción queda cancelada), A6 (un `Computed` cuyo
//! compute paniquea en una entrega automática se desecha completo conservando
//! el último valor) y los escenarios P-* (Effect, `refresh()` y ausencia de
//! locks envenenados).
//!
//! Todos los tests comparten el hub por defecto del binario: un `Mutex`
//! estático los serializa y un guard RAII drena antes y después con un bucle
//! acotado. Los panics deliberados se ejecutan con un hook silencioso temporal
//! (restaurado por RAII) para no ensuciar la salida; las pruebas siguen
//! fallando con normalidad si una aserción rompe.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use engine::state::{Computed, Effect, Signal, StateRuntime};

/// Serializa los tests de este binario: comparten el hub por defecto.
static TEST_LOCK: Mutex<()> = Mutex::new(());

fn lock_tests() -> MutexGuard<'static, ()> {
    TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

/// Drenaje acotado: máximo 16 lotes, cortando en el primer lote sin trabajo.
fn drenar(runtime: &StateRuntime) {
    for _ in 0..16 {
        if !runtime.drain() {
            break;
        }
    }
}

/// Vacía cola y cursor con un bucle acotado.
fn vaciar(runtime: &StateRuntime) {
    for _ in 0..1000 {
        if !runtime.has_pending() {
            break;
        }
        let _ = runtime.drain();
    }
}

/// Deja el hub por defecto sin trabajo pendiente antes y después del test.
struct HubGuard;

impl HubGuard {
    fn new() -> Self {
        vaciar(&StateRuntime::new());
        Self
    }
}

impl Drop for HubGuard {
    fn drop(&mut self) {
        vaciar(&StateRuntime::new());
    }
}

/// Hook de panic temporal que silencia la salida estándar de diagnóstico.
/// Los tests están serializados, así que tomar y restaurar el hook global es
/// seguro.
type Hook = Box<dyn Fn(&std::panic::PanicHookInfo<'_>) + Send + Sync + 'static>;

struct HookSilencioso(Option<Hook>);

impl HookSilencioso {
    fn new() -> Self {
        let previo = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        Self(Some(previo))
    }
}

impl Drop for HookSilencioso {
    fn drop(&mut self) {
        if let Some(previo) = self.0.take() {
            std::panic::set_hook(previo);
        }
    }
}

// ---------------------------------------------------------------------------
// E9 — dos señales en el mismo lote; la primera paniquea en un callback.
// ---------------------------------------------------------------------------

#[test]
fn e9_panic_en_callback_no_desploma_el_lote() {
    let _serial = lock_tests();
    let _hub = HubGuard::new();
    let runtime = StateRuntime::new();

    let a = Signal::new(0_u64);
    let b = Signal::new(0_u64);
    let panicos = Arc::new(AtomicUsize::new(0));
    let a_resto = Arc::new(AtomicUsize::new(0));
    let b_entregas = Arc::new(AtomicUsize::new(0));

    let panicos_cb = Arc::clone(&panicos);
    let _keep_panico = a.subscribe(move |_: &u64| {
        panicos_cb.fetch_add(1, Ordering::SeqCst);
        panic!("E9: panic deliberado en callback");
    });

    let a_resto_cb = Arc::clone(&a_resto);
    let _keep_resto = a.subscribe(move |_: &u64| {
        a_resto_cb.fetch_add(1, Ordering::SeqCst);
    });

    let b_cb = Arc::clone(&b_entregas);
    let _keep_b = b.subscribe(move |_: &u64| {
        b_cb.fetch_add(1, Ordering::SeqCst);
    });

    // Mismo lote: ambos sets antes del drenaje.
    assert!(a.set(1), "0 → 1 en a debe notificar");
    assert!(b.set(1), "0 → 1 en b debe notificar");
    {
        let _hook = HookSilencioso::new();
        assert!(
            runtime.drain(),
            "el drenaje retorna normalmente aun con un panic de usuario"
        );
    }

    assert_eq!(
        panicos.load(Ordering::SeqCst),
        1,
        "el callback paniqueó una vez"
    );
    assert_eq!(
        a_resto.load(Ordering::SeqCst),
        1,
        "el resto de la instantánea de a se entrega"
    );
    assert_eq!(
        b_entregas.load(Ordering::SeqCst),
        1,
        "la segunda señal del lote se entrega"
    );

    // La entrada que paniqueó quedó cancelada: un set posterior no la invoca.
    assert!(a.set(2), "1 → 2 en a debe notificar");
    drenar(&runtime);
    assert_eq!(
        panicos.load(Ordering::SeqCst),
        1,
        "la suscripción que paniqueó no se reintenta"
    );
    assert_eq!(
        a_resto.load(Ordering::SeqCst),
        2,
        "los otros suscriptores de a siguen recibiendo"
    );

    // Suscribir/cancelar sobre la misma señal funciona después del panic (sin
    // locks envenenados).
    let nuevo = Arc::new(AtomicUsize::new(0));
    let nuevo_cb = Arc::clone(&nuevo);
    let mut sub_nuevo = a.subscribe(move |_: &u64| {
        nuevo_cb.fetch_add(1, Ordering::SeqCst);
    });
    assert!(a.set(3), "2 → 3 en a debe notificar");
    drenar(&runtime);
    assert_eq!(
        nuevo.load(Ordering::SeqCst),
        1,
        "la suscripción nueva recibe"
    );
    assert!(sub_nuevo.cancel(), "cancelar tras el panic funciona");
    assert!(a.set(4), "3 → 4 en a debe notificar");
    drenar(&runtime);
    assert_eq!(
        nuevo.load(Ordering::SeqCst),
        1,
        "la suscripción cancelada ya no recibe"
    );
    assert_eq!(a_resto.load(Ordering::SeqCst), 4);
}

// ---------------------------------------------------------------------------
// A6 — Computed cuyo compute paniquea en una entrega automática.
// ---------------------------------------------------------------------------

#[test]
fn a6_computed_con_panic_queda_desechado_con_ultimo_valor() {
    let _serial = lock_tests();
    let _hub = HubGuard::new();
    let runtime = StateRuntime::new();

    let s = Signal::new(1_i32);
    let s_cb = s.clone();
    let c = Computed::new(move || {
        let valor = s_cb.get();
        if valor == 2 {
            panic!("A6: panic deliberado en compute");
        }
        valor * 10
    });
    assert_eq!(c.get(), 10, "evaluación eager");

    let entregas = Arc::new(AtomicUsize::new(0));
    let entregas_cb = Arc::clone(&entregas);
    let _keep = c.signal().subscribe(move |_: &i32| {
        entregas_cb.fetch_add(1, Ordering::SeqCst);
    });

    assert!(s.set(2), "1 → 2 debe notificar");
    {
        let _hook = HookSilencioso::new();
        assert!(
            runtime.drain(),
            "el panic del compute no desenrolla el drenaje"
        );
    }
    assert_eq!(
        c.get(),
        10,
        "conserva el último valor publicado antes del panic"
    );
    assert_eq!(
        c.dependency_count(),
        0,
        "el computed se desechó completo (sin dependencias)"
    );

    // Un cambio posterior ya no recalcula (el computed está desechado).
    assert!(s.set(3), "2 → 3 debe notificar");
    drenar(&runtime);
    assert_eq!(c.get(), 10, "no se recalcula tras el desecho");
    assert_eq!(
        entregas.load(Ordering::SeqCst),
        0,
        "un suscriptor de c.signal() no recibe nada nuevo"
    );
}

// ---------------------------------------------------------------------------
// P-effect — Effect que paniquea en su segunda ejecución.
// ---------------------------------------------------------------------------

#[test]
fn p_effect_con_panic_queda_desechado() {
    let _serial = lock_tests();
    let _hub = HubGuard::new();
    let runtime = StateRuntime::new();

    let s = Signal::new(1_i32);
    let llamadas = Arc::new(AtomicUsize::new(0));
    let s_cb = s.clone();
    let llamadas_cb = Arc::clone(&llamadas);
    let effect = Effect::new(move || {
        llamadas_cb.fetch_add(1, Ordering::SeqCst);
        let valor = s_cb.get();
        if valor == 2 {
            panic!("P-effect: panic deliberado");
        }
    });
    assert_eq!(llamadas.load(Ordering::SeqCst), 1, "corre al crearse");

    assert!(s.set(2), "1 → 2 debe notificar");
    {
        let _hook = HookSilencioso::new();
        assert!(
            runtime.drain(),
            "el panic del efecto no desenrolla el drenaje"
        );
    }
    assert_eq!(
        llamadas.load(Ordering::SeqCst),
        2,
        "la segunda ejecución paniqueó"
    );
    assert_eq!(
        effect.dependency_count(),
        0,
        "el efecto se desechó completo"
    );

    assert!(s.set(3), "2 → 3 debe notificar");
    drenar(&runtime);
    assert_eq!(
        llamadas.load(Ordering::SeqCst),
        2,
        "cambios posteriores no re-ejecutan el efecto desechado"
    );
}

// ---------------------------------------------------------------------------
// P-refresh — refresh() deja escapar el panic pero NO desecha el Computed.
// ---------------------------------------------------------------------------

#[test]
fn p_refresh_propaga_panic_y_no_desecha() {
    let _serial = lock_tests();
    let _hub = HubGuard::new();
    let runtime = StateRuntime::new();

    let s = Signal::new(1_i32);
    let explotar = Arc::new(AtomicBool::new(false));
    let s_cb = s.clone();
    let explotar_cb = Arc::clone(&explotar);
    let c = Computed::new(move || {
        let valor = s_cb.get();
        if explotar_cb.load(Ordering::SeqCst) {
            panic!("P-refresh: panic deliberado en compute");
        }
        valor * 10
    });
    assert_eq!(c.get(), 10);

    explotar.store(true, Ordering::SeqCst);
    {
        let _hook = HookSilencioso::new();
        let resultado = catch_unwind(AssertUnwindSafe(|| c.refresh()));
        assert!(
            resultado.is_err(),
            "refresh() llamado por el usuario no captura el panic"
        );
    }

    // El computed NO quedó desechado: tras corregir la condición, un cambio
    // real de la fuente dispara una reevaluación correcta.
    explotar.store(false, Ordering::SeqCst);
    assert!(
        c.dependency_count() >= 1,
        "refresh() con panic no retira las dependencias"
    );
    assert!(s.set(2), "1 → 2 debe notificar");
    drenar(&runtime);
    assert_eq!(c.get(), 20, "un cambio posterior sí recalcula el computed");
}

// ---------------------------------------------------------------------------
// P-no-poison — la misma señal sigue operativa tras un panic de callback.
// ---------------------------------------------------------------------------

#[test]
fn p_no_poison_set_subscribe_cancel_tras_panic() {
    let _serial = lock_tests();
    let _hub = HubGuard::new();
    let runtime = StateRuntime::new();

    let s = Signal::new(0_u64);
    let panicos = Arc::new(AtomicUsize::new(0));
    let otros = Arc::new(AtomicUsize::new(0));

    let panicos_cb = Arc::clone(&panicos);
    let _keep_panico = s.subscribe(move |_: &u64| {
        panicos_cb.fetch_add(1, Ordering::SeqCst);
        panic!("P-no-poison: panic deliberado");
    });
    let otros_cb = Arc::clone(&otros);
    let _keep_otros = s.subscribe(move |_: &u64| {
        otros_cb.fetch_add(1, Ordering::SeqCst);
    });

    assert!(s.set(1), "0 → 1 debe notificar");
    {
        let _hook = HookSilencioso::new();
        assert!(runtime.drain());
    }
    assert_eq!(panicos.load(Ordering::SeqCst), 1);
    assert_eq!(otros.load(Ordering::SeqCst), 1);

    // set posterior: el resto sigue recibiendo y el paniqueó no se reintenta.
    assert!(s.set(2), "1 → 2 debe notificar");
    drenar(&runtime);
    assert_eq!(panicos.load(Ordering::SeqCst), 1);
    assert_eq!(otros.load(Ordering::SeqCst), 2);

    // subscribe/cancel sobre la misma señal funcionan (sin poison).
    let nuevo = Arc::new(AtomicUsize::new(0));
    let nuevo_cb = Arc::clone(&nuevo);
    let mut sub = s.subscribe(move |_: &u64| {
        nuevo_cb.fetch_add(1, Ordering::SeqCst);
    });
    assert!(s.set(3), "2 → 3 debe notificar");
    drenar(&runtime);
    assert_eq!(nuevo.load(Ordering::SeqCst), 1);
    assert_eq!(otros.load(Ordering::SeqCst), 3);

    assert!(sub.cancel(), "cancel tras panic retorna true");
    assert!(s.set(4), "3 → 4 debe notificar");
    drenar(&runtime);
    assert_eq!(nuevo.load(Ordering::SeqCst), 1);
    assert_eq!(otros.load(Ordering::SeqCst), 4);
}
