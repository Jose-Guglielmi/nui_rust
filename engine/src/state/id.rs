//! Identificadores únicos del sistema reactivo.
//!
//! # Decisión de diseño: token monótono global vs. ids generacionales
//!
//! Los motores reactivos clásicos (patrón *slot-map*) identifican sus entradas
//! con un par `(índice, generación)`: el índice apunta a un slot de un pool que
//! **sí se reutiliza**, y la generación sirve para detectar cuando un handle
//! viejo cayó sobre un slot reciclado y ahora representa otro valor (el
//! clásico problema ABA).
//!
//! Aquí no hay slots reciclables: cada suscripción recibe un token nuevo tomado
//! de un contador global monótono (`u64` atómico). Como el contador nunca
//! retrocede ni se reinicia, **un valor de token jamás se emite dos veces**,
//! de modo que una suscripción vieja no puede —ni por error ni por carrera de
//! hilos— confundirse con o apuntar a una suscripción nueva. El objetivo de
//! seguridad que persiguen los ids generacionales se cumple por construcción,
//! sin necesidad de llevar ninguna generación.
//!
//! Notas complementarias:
//!
//! - Desbordamiento impráctico: a ritmo de mil millones de tokens por segundo,
//!   un `u64` alcanza para unos 584 años sin repetir un valor.
//! - `Ordering::Relaxed` es suficiente: `fetch_add` es atómico como operación
//!   de lectura-modificación-escritura y solo necesitamos que los valores
//!   entregados sean únicos; no requerimos sincronizar la memoria de otros
//!   datos del sistema a través de este contador.

use std::sync::atomic::{AtomicU64, Ordering};

/// Contador global monótono (arranca en 1; 0 queda reservado como posible sentinel).
static NEXT: AtomicU64 = AtomicU64::new(1);

/// Identificador único global de una suscripción a un `Signal`.
///
/// Monótono y JAMÁS reutilizado: una suscripción vieja no puede confundirse
/// con una nueva (equivalente en seguridad a los ids generacionales, sin
/// posibilidad de aliasing de slots).
///
/// Los tokens son baratos (8 bytes, `Copy`) y comparables: el orden total
/// (`Ord`) refleja el orden de creación, útil para diagnóstico y para
/// desempates deterministas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SubToken(u64);

impl SubToken {
    /// Reserva el siguiente token global (atómico, seguro entre hilos).
    ///
    /// Dos llamadas —desde el mismo hilo o desde hilos distintos— nunca
    /// devuelven el mismo token.
    #[must_use]
    pub fn next() -> Self {
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }

    /// Valor interno (diagnóstico/tests).
    #[must_use]
    pub fn raw(self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::SubToken;
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex};

    /// 1. Tokens consecutivos: todos distintos y estrictamente crecientes.
    #[test]
    fn tokens_sequential_are_unique_and_ordered() {
        let tokens: Vec<SubToken> = (0..100).map(|_| SubToken::next()).collect();

        // Todos distintos.
        let set: HashSet<u64> = tokens.iter().map(|t| t.raw()).collect();
        assert_eq!(set.len(), 100);

        // Estrictamente crecientes: el contador es monótono global y nunca
        // entrega un valor igual o menor que uno anterior.
        for par in tokens.windows(2) {
            assert!(
                par[0].raw() < par[1].raw(),
                "raw() debe ser estrictamente creciente: {} !< {}",
                par[0].raw(),
                par[1].raw()
            );
        }
    }

    /// 2. Unicidad real entre hilos: 4 hilos × 250 tokens → 1000 `raw()` únicos.
    #[test]
    fn tokens_across_threads_are_unique() {
        // Arc<Mutex<HashSet>> porque los hilos requieren Send + Sync (Rc no lo es).
        let set = Arc::new(Mutex::new(HashSet::<u64>::new()));
        let mut handles = Vec::new();

        for _ in 0..4 {
            let set = Arc::clone(&set);
            handles.push(std::thread::spawn(move || {
                for _ in 0..250 {
                    let raw = SubToken::next().raw();
                    set.lock().unwrap().insert(raw);
                }
            }));
        }

        for handle in handles {
            handle.join().expect("el hilo no debe entrar en pánico");
        }

        let set = set.lock().unwrap();
        assert_eq!(set.len(), 1000, "cada raw() debe ser único entre hilos");
    }

    /// 3. Comportamiento como clave de `HashSet` y semántica `Clone`/`Copy`.
    #[test]
    fn token_hash_eq_and_copy() {
        let token = SubToken::next();

        let mut set = HashSet::new();
        set.insert(token);
        assert!(set.contains(&token));

        // Clone conserva el valor y la igualdad (mismo hash, misma clave).
        let cloned = token;
        assert_eq!(token, cloned);
        assert_eq!(token.raw(), cloned.raw());
        assert!(set.contains(&cloned));

        // Copy: la asignación duplica el valor y el original sigue utilizable.
        let copied = token;
        assert_eq!(token, copied);
        assert_eq!(token.raw(), copied.raw());
        assert!(set.contains(&copied));
    }
}
