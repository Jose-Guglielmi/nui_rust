//! Física y muestreo del FLING táctil v1 (módulo privado de [`crate::input`]).
//!
//! Este módulo es CPU puro: no conoce [`crate::tree::WidgetTree`], no lee
//! relojes globales y no depende de `winit`. El llamador inyecta el
//! [`Instant`] de cada muestra y el del poll; así los tests son deterministas
//! y el mismo tracker sirve en host y Android.
//!
//! # Contrato
//!
//! * Se conservan como máximo [`SAMPLE_CAP`] muestras, todas dentro de la
//!   ventana [`SAMPLE_WINDOW`] relativa a la muestra más reciente.
//! * Una muestra más antigua que [`SAMPLE_STALE`] respecto del instante de
//!   `Ended` impide lanzar: el dedo se quedó quieto y un "soltar tardío" no
//!   es un flick.
//! * Puntos `NaN`/infinitos y tiempos no estrictamente crecientes se
//!   rechazan de forma conservadora: un timestamp IGUAL al último se rechaza;
//!   un timestamp ANTERIOR limpia el historial y la muestra se acepta como
//!   nueva base.
//! * La velocidad es la media `oldest→newest` de la ventana reciente (100 ms;
//!   última muestra ≤ 40 ms), sin weighting.
//! * La velocidad del OFFSET es `−velocidad del dedo`: arrastrar hacia
//!   arriba produce offset positivo, igual que el pan 1:1 existente.
//! * El lanzamiento aplica un umbral por eje ([`LAUNCH_MIN_VELOCITY`]) y un
//!   tope por eje ([`MAX_VELOCITY`]).
//! * La integración del decaimiento es exacta:
//!   `Δ = v · (1 − e^(−K·dt)) / K` y `v' = v · e^(−K·dt)`.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Ventana de muestras usada para estimar la velocidad del flick.
pub(crate) const SAMPLE_WINDOW: Duration = Duration::from_millis(100);

/// Antigüedad máxima de la última muestra para que un `Ended` pueda lanzar.
pub(crate) const SAMPLE_STALE: Duration = Duration::from_millis(40);

/// Número máximo de muestras conservadas por gesto.
pub(crate) const SAMPLE_CAP: usize = 32;

/// Velocidad mínima de lanzamiento, en px lógicos/s, POR EJE.
pub(crate) const LAUNCH_MIN_VELOCITY: f32 = 80.0;

/// Tope de velocidad de fling por eje, en px lógicos/s.
pub(crate) const MAX_VELOCITY: f32 = 6000.0;

/// Constante de decaimiento exponencial (1/s).
pub(crate) const DECAY_K: f32 = 4.0;

/// Velocidad por debajo de la cual un eje deja de moverse (px lógicos/s).
pub(crate) const STOP_VELOCITY: f32 = 5.0;

/// Cadencia del scheduler del fling.
pub(crate) const TICK: Duration = Duration::from_millis(16);

/// `dt` máximo aceptado por tick: un despertar tardío no da un salto enorme.
pub(crate) const MAX_DT: Duration = Duration::from_millis(50);

/// Tolerancia para detectar clamp/sin-cambio efectivo.
pub(crate) const EPSILON: f32 = 0.01;

/// Una muestra del dedo: posición lógica y el instante inyectado.
#[derive(Debug, Clone, Copy)]
struct Sample {
    at: Instant,
    point: [f32; 2],
}

/// Tracker acotado del dedo activo.
///
/// `record` puede llamarse con libertad (Started/Moved); el lanzamiento solo
/// se intenta al cerrar el gesto con [`Self::launch_velocity`].
#[derive(Debug, Clone, Default)]
pub(crate) struct TouchTracker {
    samples: VecDeque<Sample>,
}

impl TouchTracker {
    /// Vacía el tracker (nuevo gesto/cancelación).
    pub(crate) fn reset(&mut self) {
        self.samples.clear();
    }

    /// Añade una muestra si el punto es finito y el tiempo es estrictamente
    /// posterior al de la última muestra. Devuelve si se aceptó.
    ///
    /// * Un timestamp IGUAL al último se rechaza: no aporta `dt` positivo.
    /// * Un timestamp ANTERIOR limpia el historial y la muestra se acepta
    ///   como nueva base (rechazo conservador de relojes no monotónicos: no
    ///   se fabrica una velocidad mezclando muestras de dos "eras").
    pub(crate) fn record(&mut self, point: [f32; 2], at: Instant) -> bool {
        if !point[0].is_finite() || !point[1].is_finite() {
            return false;
        }
        if let Some(last) = self.samples.back() {
            if at < last.at {
                self.samples.clear();
            } else if at == last.at {
                return false;
            }
        }
        self.samples.push_back(Sample { at, point });
        while self.samples.len() > SAMPLE_CAP {
            self.samples.pop_front();
        }
        // Conserva la ventana móvil respecto de la muestra MÁS RECIENTE. El
        // span se calcula en una expresión sin préstamos vivos y solo después
        // se poda, para no mantener `front`/`back` durante el `pop_front`.
        while self.samples.len() > 1 {
            let span = self
                .samples
                .front()
                .zip(self.samples.back())
                .map_or(Duration::ZERO, |(front, back)| {
                    back.at.saturating_duration_since(front.at)
                });
            if span <= SAMPLE_WINDOW {
                break;
            }
            self.samples.pop_front();
        }
        true
    }

    /// Velocidad del OFFSET (`−velocidad del dedo`) en px lógicos/s, o `None`
    /// si no hay al menos dos muestras en la ventana o la última está stale.
    ///
    /// `now` es el instante de `Ended` (inyectado). Una última muestra
    /// posterior a `now` también se rechaza: el resultado debe ser finito y
    /// con `dt > 0`.
    pub(crate) fn offset_velocity(&self, now: Instant) -> Option<[f32; 2]> {
        let newest = self.samples.back()?;
        if newest.at.saturating_duration_since(now) > Duration::ZERO
            || now.saturating_duration_since(newest.at) > SAMPLE_STALE
        {
            return None;
        }
        if self.samples.len() < 2 {
            return None;
        }
        // La muestra más ANTIGUA aún dentro de la ventana relativa a la más
        // reciente. `record` ya poda la ventana, pero se vuelve a comprobar
        // aquí para no depender de ese detalle: `find` sobre el orden
        // cronológico devuelve la primera que cumple, no la más nueva.
        let oldest = self
            .samples
            .iter()
            .find(|sample| newest.at.saturating_duration_since(sample.at) <= SAMPLE_WINDOW)?;
        let dt = newest.at.saturating_duration_since(oldest.at).as_secs_f32();
        if !dt.is_finite() || dt <= 0.0 {
            return None;
        }
        let velocity = [
            -(newest.point[0] - oldest.point[0]) / dt,
            -(newest.point[1] - oldest.point[1]) / dt,
        ];
        if velocity[0].is_finite() && velocity[1].is_finite() {
            Some(velocity)
        } else {
            None
        }
    }

    /// Velocidad de lanzamiento por eje: aplica umbral y tope.
    ///
    /// Devuelve `None` si NINGÚN eje supera el umbral. Un eje que no lo
    /// supera viaja como `0.0` (no se lanza en ese eje).
    pub(crate) fn launch_velocity(&self, now: Instant) -> Option<[f32; 2]> {
        let raw = self.offset_velocity(now)?;
        let clamp_axis = |value: f32| {
            if value.abs() < LAUNCH_MIN_VELOCITY {
                0.0
            } else {
                value.clamp(-MAX_VELOCITY, MAX_VELOCITY)
            }
        };
        let velocity = [clamp_axis(raw[0]), clamp_axis(raw[1])];
        if velocity == [0.0, 0.0] {
            None
        } else {
            Some(velocity)
        }
    }

    /// Número de muestras vivas (diagnóstico/tests del cap y la ventana).
    #[cfg(test)]
    pub(crate) fn sample_count(&self) -> usize {
        self.samples.len()
    }
}

/// Factor de decaimiento `e^(−K·dt)` (siempre finito para `dt` acotado).
pub(crate) fn decay_factor(dt: Duration) -> f32 {
    let factor = (-DECAY_K * dt.as_secs_f32()).exp();
    if factor.is_finite() { factor } else { 0.0 }
}

/// Velocidad tras `dt`: `v · e^(−K·dt)`.
pub(crate) fn decayed_velocity(velocity: f32, dt: Duration) -> f32 {
    let next = velocity * decay_factor(dt);
    if next.is_finite() { next } else { 0.0 }
}

/// Desplazamiento exacto del decaimiento en `dt`: `v · (1 − e^(−K·dt)) / K`.
pub(crate) fn integration_distance(velocity: f32, dt: Duration) -> f32 {
    let distance = velocity * (1.0 - decay_factor(dt)) / DECAY_K;
    if distance.is_finite() { distance } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Base arbitraria: el tracker no lee el reloj, así que el valor absoluto
    /// de `Instant::now()` no interviene en las aserciones.
    fn base() -> Instant {
        Instant::now()
    }

    fn ms(base: Instant, millis: u64) -> Instant {
        base + Duration::from_millis(millis)
    }

    #[test]
    fn window_uses_only_samples_inside_the_last_100ms() {
        let t0 = base();
        let mut tracker = TouchTracker::default();
        assert!(tracker.record([0.0, 0.0], t0));
        assert!(tracker.record([0.0, 60.0], ms(t0, 60)));
        assert!(tracker.record([0.0, 120.0], ms(t0, 120)));
        let velocity = tracker.offset_velocity(ms(t0, 120)).expect("muestras");
        // La muestra de t=0 queda FUERA (120 ms > 100): el cálculo usa
        // t=60→120 con 60 px en 60 ms → dedo +1000, offset −1000.
        assert!(
            (velocity[1] + 1000.0).abs() < 0.5,
            "ventana móvil: {velocity:?}"
        );
    }

    #[test]
    fn stale_last_sample_refuses_to_launch_until_40ms() {
        let t0 = base();
        let mut tracker = TouchTracker::default();
        assert!(tracker.record([0.0, 0.0], t0));
        assert!(tracker.record([0.0, -40.0], ms(t0, 16)));
        assert!(
            tracker.offset_velocity(ms(t0, 56)).is_some(),
            "40 ms exactos siguen siendo recientes"
        );
        assert!(
            tracker.offset_velocity(ms(t0, 57)).is_none(),
            "41 ms es stale"
        );
    }

    #[test]
    fn offset_velocity_uses_the_oldest_sample_not_the_newest() {
        let t0 = base();
        let mut tracker = TouchTracker::default();
        assert!(tracker.record([0.0, 0.0], t0));
        assert!(tracker.record([0.0, 10.0], ms(t0, 40)));
        assert!(tracker.record([0.0, 80.0], ms(t0, 80)));
        // Regresión directa de `.iter().rev().find(...)`: elegir la muestra
        // más nueva daría dt=0 y `None`; elegir t=40 daría −1750. El cálculo
        // correcto usa la más ANTIGUA de la ventana (t=0): −80/0.08 = −1000.
        let velocity = tracker
            .offset_velocity(ms(t0, 80))
            .expect("hay muestras antiguas dentro de la ventana");
        assert!(
            (velocity[1] + 1000.0).abs() < 0.5,
            "oldest != newest: {velocity:?}"
        );
    }

    #[test]
    fn sample_cap_is_bounded_to_32() {
        let t0 = base();
        let mut tracker = TouchTracker::default();
        for i in 0..64 {
            assert!(tracker.record([0.0, i as f32], ms(t0, i)));
        }
        assert!(tracker.sample_count() <= SAMPLE_CAP);
        assert_eq!(tracker.sample_count(), SAMPLE_CAP);
    }

    #[test]
    fn non_monotonic_time_resets_and_equal_time_is_ignored() {
        let t0 = base();
        let mut tracker = TouchTracker::default();
        assert!(tracker.record([0.0, 0.0], ms(t0, 10)));
        assert!(tracker.record([0.0, 10.0], ms(t0, 20)));
        assert!(!tracker.record([0.0, 20.0], ms(t0, 20)), "empate ignorado");
        assert_eq!(tracker.sample_count(), 2);
        // Retroceso: reinicia y acepta la muestra nueva (sin dt fabricado).
        assert!(tracker.record([0.0, 30.0], ms(t0, 5)));
        assert_eq!(tracker.sample_count(), 1);
        assert!(tracker.offset_velocity(ms(t0, 5)).is_none());
    }

    #[test]
    fn nan_and_infinite_points_are_rejected() {
        let t0 = base();
        let mut tracker = TouchTracker::default();
        assert!(!tracker.record([f32::NAN, 0.0], t0));
        assert!(!tracker.record([f32::INFINITY, 0.0], ms(t0, 1)));
        assert_eq!(tracker.sample_count(), 0);
        assert!(tracker.record([0.0, 0.0], ms(t0, 2)));
        assert_eq!(tracker.sample_count(), 1);
    }

    #[test]
    fn launch_applies_per_axis_threshold_and_cap() {
        let t0 = base();
        let mut tracker = TouchTracker::default();
        // 1 px en 16 ms → dedo 62.5 px/s; offset −62.5 < umbral 80.
        assert!(tracker.record([0.0, 0.0], t0));
        assert!(tracker.record([1.0, 1.0], ms(t0, 16)));
        assert!(
            tracker.launch_velocity(ms(t0, 16)).is_none(),
            "ningún eje supera 80 px/s"
        );

        // 2 px en 16 ms → 125 px/s por eje; offset −125 (supera umbral).
        let mut tracker = TouchTracker::default();
        assert!(tracker.record([0.0, 0.0], t0));
        assert!(tracker.record([2.0, 2.0], ms(t0, 16)));
        let velocity = tracker.launch_velocity(ms(t0, 16)).expect("lanza");
        assert!((velocity[0] + 125.0).abs() < 0.5);
        assert!((velocity[1] + 125.0).abs() < 0.5);

        // Salto enorme → tope 6000 por eje.
        let mut tracker = TouchTracker::default();
        assert!(tracker.record([0.0, 0.0], t0));
        assert!(tracker.record([500.0, -500.0], ms(t0, 16)));
        let velocity = tracker.launch_velocity(ms(t0, 16)).expect("lanza");
        assert_eq!(velocity, [-MAX_VELOCITY, MAX_VELOCITY]);
    }

    #[test]
    fn exact_decay_distance_and_velocity_are_finite_and_decreasing() {
        let dt = Duration::from_millis(16);
        let factor = decay_factor(dt);
        assert!(factor > 0.0 && factor < 1.0);
        let v0 = 1000.0;
        let v1 = decayed_velocity(v0, dt);
        assert!((v1 - v0 * factor).abs() < 0.001);
        assert!(v1 < v0);
        let d1 = integration_distance(v0, dt);
        let d2 = integration_distance(v1, dt);
        assert!(d1 > d2, "deltas decrecientes con velocidad decreciente");
        assert!(d1.is_finite() && d2.is_finite());
        // Caso límite dt 0: sin movimiento.
        assert_eq!(integration_distance(v0, Duration::ZERO), 0.0);
    }
}
