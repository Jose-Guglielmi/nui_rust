//! 014-B2.2 — pasos internos del cambio de dependencias que no se pueden detener desde
//! `compute`: lo que ocurre alrededor de la suscripción misma.

use super::dinamicas::Banco;
use super::*;

/// La dependencia que anota una lectura de `senal`. `alrededor` recibe el alta real y
/// decide qué pasa antes y después de ella.
fn leer_con<V: Clone + PartialEq + Send + Sync + 'static>(
    senal: &Signal<V>,
    alrededor: impl Fn(&dyn Fn() -> Subscription) -> Subscription + Send + Sync + 'static,
) -> Dependency {
    let guard = TrackingGuard::open();
    let _ = senal.get();
    let mut dep = guard.close().pop().expect("una lectura");
    let suscribir = Arc::clone(&dep.subscribe);
    dep.subscribe = Arc::new(move |callback| {
        let callback = Mutex::new(Some(callback));
        alrededor(&|| suscribir(lock(&callback).take().expect("un alta")))
    });
    dep
}

/// El cambio y su entrega caen justo antes del alta: solo lo nota una comprobación hecha
/// DESPUÉS de suscribir.
#[test]
fn cambia_y_se_entrega_justo_antes_del_alta() {
    let banco = Arc::new(Banco::nuevo());
    let b = banco.senal(10);
    let valor = Computed::new({
        let b = b.clone();
        move || b.get()
    });
    lock(&valor.inner.deps).clear();
    let dep = leer_con(&b, {
        let (b, hub) = (b.clone(), Arc::clone(&banco.hub));
        move |alta| {
            assert!(b.set(11));
            let _ = crate::state::runtime::StateRuntime::with_hub(Arc::clone(&hub)).drain();
            alta()
        }
    });
    assert!(valor.inner.adopt(vec![dep]), "hay que volver a evaluar");
    assert_eq!(valor.dependency_count(), 1);
}

/// El cambio cae justo después del alta: su aviso está en la cola y llega solo.
#[test]
fn cambia_justo_despues_del_alta() {
    let banco = Banco::nuevo();
    let b = banco.senal(10);
    let valor = Computed::new({
        let b = b.clone();
        move || b.get()
    });
    lock(&valor.inner.deps).clear();
    let dep = leer_con(&b, {
        let b = b.clone();
        move |alta| {
            let suscripcion = alta();
            assert!(b.set(11));
            suscripcion
        }
    });
    assert!(
        !valor.inner.adopt(vec![dep]),
        "no hace falta otra evaluación"
    );
    banco.drenar();
    assert_eq!(valor.get(), 11);
}

/// Las dependencias quedan guardadas en el orden en que se leen: así la evaluación
/// siguiente, si lee lo mismo, no tiene nada que comparar ni suscribir.
#[test]
fn las_dependencias_quedan_en_orden_de_lectura() {
    let banco = Banco::nuevo();
    let (al_reves, a, b) = (banco.senal(false), banco.senal(1), banco.senal(2));
    let valor = Computed::new({
        let (al_reves, a, b) = (al_reves.clone(), a.clone(), b.clone());
        move || {
            if al_reves.get() {
                b.get() - a.get()
            } else {
                a.get()
            }
        }
    });
    al_reves.set(true);
    banco.drenar();
    assert_eq!(valor.get(), 1);
    let token = |s: &Signal<i32>| {
        let guard = TrackingGuard::open();
        let _ = s.get();
        guard.close()[0].token
    };
    let guardadas: Vec<_> = lock(&valor.inner.deps)
        .iter()
        .map(|dep| dep.signal_token)
        .collect();
    assert_eq!(guardadas[1..], [token(&b), token(&a)]);
}
