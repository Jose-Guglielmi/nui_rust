//! `L_write` de una señal: un candado que se le puede quitar a una escritura de la
//! aplicación sin esperarla.
//!
//! Una sección pasa por dos fases:
//!
//! * **App**: corre código de la aplicación (el reductor de `update`, `Clone` o
//!   `PartialEq` de `T`). Puede durar cualquier cosa. Trabaja sobre copias propias:
//!   nada de lo que hace se ve hasta publicar.
//! * **Motor**: solo código del motor, breve. Publicar es siempre esta fase; una
//!   escritura pasa a ella con [`WriteGate::commit`].
//!
//! Por eso `L_write` se le puede quitar a una sección en fase App
//! ([`WriteGate::seize`]): su `commit` va a fallar y no publica nada. A una en fase
//! Motor se la espera, y no hace esperar a nadie por código ajeno.
//!
//! Sin contención cada operación es un `compare_exchange`. La espera es con una
//! `Condvar`, que se crea la primera vez que hace falta: no hay sondeo.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock, PoisonError};

/// Fase de la sección en curso; el resto de la palabra numera las secciones.
const PHASE: u64 = 0b11;
const FREE: u64 = 0;
const APP: u64 = 1;
const ENGINE: u64 = 2;

/// La misma palabra, libre y con el número siguiente: ningún permiso anterior vuelve a
/// coincidir con ella.
fn next(word: u64) -> u64 {
    (word | PHASE).wrapping_add(1)
}

/// Permiso de la sección en curso. Vale mientras sea exactamente la palabra del candado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Permit(u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    App,
    Engine,
}

#[derive(Default)]
struct Parking {
    lock: Mutex<()>,
    /// Quien espera que quede libre.
    free: Condvar,
    /// Quien solo espera el fin de una fase Motor ([`WriteGate::seize`]). Va aparte: si
    /// el aviso lo consumiera otra escritura, esperaría a su reductor.
    engine_done: Condvar,
}

#[derive(Default)]
pub(crate) struct WriteGate {
    word: AtomicU64,
    /// Hilos en [`Self::wait`].
    waiting: AtomicUsize,
    parking: OnceLock<Box<Parking>>,
}

impl WriteGate {
    /// Entra si está libre.
    pub(crate) fn try_enter(&self, phase: Phase) -> Option<Permit> {
        let phase = match phase {
            Phase::App => APP,
            Phase::Engine => ENGINE,
        };
        self.replace(|word| (word & PHASE == FREE).then_some(word | phase))
    }

    /// Entra, esperando a quien esté dentro.
    pub(crate) fn enter(&self, phase: Phase) -> Permit {
        self.try_enter(phase)
            .unwrap_or_else(|| self.wait(|p| &p.free, || self.try_enter(phase)))
    }

    /// Entra en fase Motor sin esperar código de la aplicación: a una escritura en fase
    /// App le quita el candado.
    pub(crate) fn seize(&self) -> Permit {
        let attempt = || {
            self.replace(|word| match word & PHASE {
                FREE => Some(word | ENGINE),
                APP => Some(next(word) | ENGINE),
                _ => None,
            })
        };
        attempt().unwrap_or_else(|| self.wait(|p| &p.engine_done, attempt))
    }

    /// Pasa a publicar. `None` si le quitaron el candado: no debe publicar nada.
    pub(crate) fn commit(&self, permit: Permit) -> Option<Permit> {
        let engine = (permit.0 & !PHASE) | ENGINE;
        self.word
            .compare_exchange(permit.0, engine, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
            .then_some(Permit(engine))
    }

    /// Sale. `false` si ya no tenía el candado: no hay nada que soltar.
    pub(crate) fn leave(&self, permit: Permit) -> bool {
        // `SeqCst`, con la cuenta de `wait`: o quien espera encuentra el candado libre, o
        // esta lectura ve que espera.
        let left = self
            .word
            .compare_exchange(permit.0, next(permit.0), Ordering::SeqCst, Ordering::SeqCst)
            .is_ok();
        if left && self.waiting.load(Ordering::SeqCst) > 0 {
            self.notify();
        }
        left
    }

    fn replace(&self, to: impl Fn(u64) -> Option<u64>) -> Option<Permit> {
        let mut word = self.word.load(Ordering::SeqCst);
        loop {
            let next = to(word)?;
            match self
                .word
                .compare_exchange_weak(word, next, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => return Some(Permit(next)),
                Err(current) => word = current,
            }
        }
    }

    #[cold]
    fn wait(
        &self,
        which: impl Fn(&Parking) -> &Condvar,
        attempt: impl Fn() -> Option<Permit>,
    ) -> Permit {
        let parking = self.parking.get_or_init(Box::default);
        let mut guard = parking.lock.lock().unwrap_or_else(PoisonError::into_inner);
        self.waiting.fetch_add(1, Ordering::SeqCst);
        let permit = loop {
            if let Some(permit) = attempt() {
                break permit;
            }
            guard = which(parking)
                .wait(guard)
                .unwrap_or_else(PoisonError::into_inner);
        };
        self.waiting.fetch_sub(1, Ordering::SeqCst);
        permit
    }

    #[cold]
    fn notify(&self) {
        if let Some(parking) = self.parking.get() {
            // Con el lock: quien vio el candado tomado ya está dormido, y no se pierde.
            let _guard = parking.lock.lock().unwrap_or_else(PoisonError::into_inner);
            parking.engine_done.notify_all();
            parking.free.notify_one();
        }
    }

    /// (tests) Hilos esperando.
    #[cfg(test)]
    pub(crate) fn waiting(&self) -> usize {
        self.waiting.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    use super::*;

    const TOPE: Duration = Duration::from_secs(10);

    fn hasta(que: &str, f: impl Fn() -> bool) {
        let limite = Instant::now() + TOPE;
        while !f() {
            assert!(Instant::now() < limite, "no llegó: {que}");
            thread::yield_now();
        }
    }

    #[test]
    fn g01_solo_una_seccion_a_la_vez() {
        let gate = WriteGate::default();
        let permit = gate.try_enter(Phase::App).unwrap();
        assert!(gate.try_enter(Phase::App).is_none());
        assert!(gate.try_enter(Phase::Engine).is_none());
        assert!(gate.leave(permit));
        assert!(gate.try_enter(Phase::Engine).is_some());
    }

    #[test]
    fn g02_a_quien_le_quitan_el_candado_no_publica_ni_lo_suelta() {
        let gate = WriteGate::default();
        let writer = gate.enter(Phase::App);
        let thief = gate.seize();
        assert_ne!(writer, thief);
        assert!(gate.commit(writer).is_none());
        assert!(!gate.leave(writer), "ya no era suyo");
        assert!(
            gate.try_enter(Phase::App).is_none(),
            "lo sigue teniendo quien lo quitó"
        );
        assert!(gate.leave(thief));
    }

    #[test]
    fn g03_un_permiso_viejo_no_vuelve_a_valer() {
        let gate = WriteGate::default();
        let old = gate.enter(Phase::App);
        for _ in 0..100 {
            let permit = gate.seize();
            assert!(gate.leave(permit));
            let permit = gate.enter(Phase::App);
            assert_ne!(permit, old);
            assert!(gate.commit(old).is_none());
            assert!(!gate.leave(old));
            assert!(gate.leave(permit));
        }
    }

    #[test]
    fn g04_a_quien_publica_se_lo_espera() {
        let gate = Arc::new(WriteGate::default());
        let writer = gate.enter(Phase::App);
        let writer = gate.commit(writer).unwrap();
        let entered = Arc::new(AtomicBool::new(false));
        let thief = {
            let (gate, entered) = (Arc::clone(&gate), Arc::clone(&entered));
            thread::spawn(move || {
                let permit = gate.seize();
                entered.store(true, Ordering::SeqCst);
                assert!(gate.leave(permit));
            })
        };
        hasta("espera", || gate.waiting() == 1);
        assert!(!entered.load(Ordering::SeqCst));
        assert!(gate.leave(writer), "nadie se lo quitó mientras publicaba");
        thief.join().unwrap();
        assert!(entered.load(Ordering::SeqCst));
    }

    /// El aviso de que terminó una fase Motor llega a quien quita el candado aunque haya
    /// otras escrituras esperando y una de ellas se quede en su reductor.
    #[test]
    fn g05_quitar_no_espera_detras_de_otras_escrituras() {
        for _ in 0..200 {
            let gate = Arc::new(WriteGate::default());
            let engine = gate.enter(Phase::Engine);
            let (open, closed) = mpsc::channel::<()>();
            let writer = {
                let gate = Arc::clone(&gate);
                thread::spawn(move || {
                    let permit = gate.enter(Phase::App);
                    let _ = closed.recv_timeout(TOPE);
                    let _ = gate.leave(permit);
                })
            };
            hasta("la escritura espera", || gate.waiting() == 1);
            let (sent, seized) = mpsc::channel();
            let thief = {
                let gate = Arc::clone(&gate);
                thread::spawn(move || {
                    let permit = gate.seize();
                    sent.send(()).unwrap();
                    assert!(gate.leave(permit));
                })
            };
            hasta("quien quita espera", || gate.waiting() == 2);
            assert!(gate.leave(engine));
            seized
                .recv_timeout(TOPE)
                .expect("no espera al reductor de la otra");
            drop(open);
            thief.join().unwrap();
            writer.join().unwrap();
        }
    }

    /// Exclusión mutua y ningún aviso perdido, con hilos que entran, publican y quitan.
    #[test]
    fn g06_exclusion_con_contencion() {
        let gate = Arc::new(WriteGate::default());
        let inside = Arc::new(AtomicUsize::new(0));
        let published = Arc::new(AtomicUsize::new(0));
        let threads: Vec<_> = (0..6)
            .map(|n| {
                let (gate, inside) = (Arc::clone(&gate), Arc::clone(&inside));
                let published = Arc::clone(&published);
                thread::spawn(move || {
                    for i in 0..4_000 {
                        let permit = if n == 0 && i % 4 == 0 {
                            Some(gate.seize())
                        } else {
                            let permit = gate.enter(Phase::App);
                            if i % 16 == 0 {
                                thread::yield_now();
                            }
                            gate.commit(permit)
                        };
                        let Some(permit) = permit else { continue };
                        assert_eq!(inside.fetch_add(1, Ordering::SeqCst), 0);
                        published.fetch_add(1, Ordering::SeqCst);
                        assert_eq!(inside.fetch_sub(1, Ordering::SeqCst), 1);
                        assert!(gate.leave(permit));
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(gate.waiting(), 0);
        assert!(published.load(Ordering::SeqCst) >= 4_000);
        assert!(gate.try_enter(Phase::Engine).is_some(), "quedó libre");
    }
}
