//! View Transitions estilo CSS `startViewTransition` (Fase 9b).
//!
//! El motor captura el estado visual de una raíz (y de sus nodos con
//! `view-transition-name`) ANTES de ejecutar la mutación del consumidor y
//! compone, durante un periodo corto, el estado viejo con el árbol vivo:
//!
//! * la raíz vieja aparece como un fragmento de escena superpuesto;
//! * cada nombre se agrupa por `view-transition-name`, se interpola su rect
//!   (morph) y se cruzan las opacidades.
//!
//! Este módulo es CPU puro: no conoce el reloj global ni depende de `winit`.
//! El árbol inyecta el progreso temporal y la escena se compone con
//! [`crate::scene::Scene::append_fragment`].

use std::collections::HashMap;
use std::time::Instant;

use crate::animation::{AnimProp, AnimValue, Animation, Easing, sample_progress};
use crate::scene::{ClipRect, Scene};
use crate::tree::{Affine2, WidgetId};

/// Identificador de una View Transition. Nunca se reutiliza dentro de un
/// [`crate::tree::WidgetTree`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ViewTransitionId(pub(crate) u64);

/// Estilo de un nombre de View Transition.
///
/// `old`/`new` son animaciones opcionales; si faltan se usan las de la raíz
/// ([`ViewTransitionOptions::old_animation`] / `new_animation`) y, en última
/// instancia, el crossfade por defecto. `morph` (default `true`) interpola el
/// rect viejo y el nuevo; con `false` solo hay crossfade en el sitio.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewTransitionStyle {
    pub(crate) old: Option<Animation>,
    pub(crate) new: Option<Animation>,
    pub(crate) morph: bool,
}

impl Default for ViewTransitionStyle {
    fn default() -> Self {
        Self {
            old: None,
            new: None,
            morph: true,
        }
    }
}

impl ViewTransitionStyle {
    /// Estilo por defecto: sin animaciones propias y con morph activo.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Animación del estado viejo para este nombre.
    #[must_use]
    pub fn old_animation(mut self, animation: Animation) -> Self {
        self.old = Some(animation);
        self
    }

    /// Animación del estado nuevo para este nombre.
    #[must_use]
    pub fn new_animation(mut self, animation: Animation) -> Self {
        self.new = Some(animation);
        self
    }

    /// Activa/desactiva el morph geométrico (default `true`).
    #[must_use]
    pub fn morph(mut self, morph: bool) -> Self {
        self.morph = morph;
        self
    }
}

/// Opciones de una View Transition.
///
/// La duración y la curva del crossfade las fija el motor (250 ms y
/// `EaseInOut` por defecto). Las animaciones personalizadas se evalúan al
/// PROGRESO de la transición (su propia `duration` no participa); solo se
/// consumen sus keyframes de `opacity`, `translate`, `scale` y `rotate`.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewTransitionOptions {
    pub(crate) duration_ms: f32,
    pub(crate) easing: Easing,
    pub(crate) old_animation: Option<Animation>,
    pub(crate) new_animation: Option<Animation>,
    pub(crate) named: HashMap<String, ViewTransitionStyle>,
}

impl Default for ViewTransitionOptions {
    fn default() -> Self {
        Self {
            duration_ms: 250.0,
            easing: Easing::EaseInOut,
            old_animation: None,
            new_animation: None,
            named: HashMap::new(),
        }
    }
}

impl ViewTransitionOptions {
    /// Duración del crossfade en milisegundos (valores inválidos → 0).
    #[must_use]
    pub fn duration(mut self, duration_ms: f32) -> Self {
        self.duration_ms = if duration_ms.is_finite() {
            duration_ms.max(0.0)
        } else {
            0.0
        };
        self
    }

    /// Curva de interpolación del morph y del crossfade.
    #[must_use]
    pub fn easing(mut self, easing: Easing) -> Self {
        self.easing = easing;
        self
    }

    /// Animación del estado viejo para la raíz.
    #[must_use]
    pub fn old_animation(mut self, animation: Animation) -> Self {
        self.old_animation = Some(animation);
        self
    }

    /// Animación del estado nuevo para la raíz.
    #[must_use]
    pub fn new_animation(mut self, animation: Animation) -> Self {
        self.new_animation = Some(animation);
        self
    }

    /// Estilo para un `view-transition-name` concreto.
    #[must_use]
    pub fn named(mut self, name: impl Into<String>, style: ViewTransitionStyle) -> Self {
        self.named.insert(name.into(), style);
        self
    }

    /// Duración efectiva en milisegundos.
    #[must_use]
    pub fn duration_ms(&self) -> f32 {
        self.duration_ms
    }

    /// Curva efectiva.
    #[must_use]
    pub fn easing_value(&self) -> Easing {
        self.easing
    }
}

/// Efecto de una animación personalizada (o del crossfade por defecto):
/// opacidad más transform 2D alrededor del centro del rect.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Effect {
    pub(crate) opacity: f32,
    pub(crate) translate: [f32; 2],
    pub(crate) scale: [f32; 2],
    pub(crate) rotate: f32,
}

impl Effect {
    fn identity(opacity: f32) -> Self {
        Self {
            opacity,
            translate: [0.0; 2],
            scale: [1.0; 2],
            rotate: 0.0,
        }
    }

    /// Afín de la capa que aplica este efecto al `rect` dado (centro como
    /// `transform-origin`). `None` si el efecto es identidad.
    pub(crate) fn affine(&self, rect: [f32; 4]) -> Option<[f32; 6]> {
        if !rect.iter().all(|value| value.is_finite()) {
            return None;
        }
        let identity =
            self.translate == [0.0, 0.0] && self.scale == [1.0, 1.0] && self.rotate == 0.0;
        if identity {
            return None;
        }
        if !self
            .translate
            .iter()
            .chain(self.scale.iter())
            .chain([self.rotate].iter())
            .all(|value| value.is_finite())
        {
            return None;
        }
        let center = [rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5];
        Some(
            Affine2::from_transform(
                self.scale,
                self.rotate.to_radians(),
                [0.0, 0.0],
                self.translate,
                center,
            )
            .to_matrix(),
        )
    }
}

/// Muestrea una animación de View Transition al `progress` (0..=1).
///
/// `None` usa el crossfade por defecto (`opacity = default_opacity`). Una
/// animación personalizada parte de una base identidad (opacidad 1, sin
/// transform) y solo consume `Opacity`/`TranslateX`/`TranslateY`/`ScaleX`/
/// `ScaleY`/`Rotate` de sus keyframes.
pub(crate) fn sample_effect(
    animation: Option<&Animation>,
    default_opacity: f32,
    progress: f32,
) -> Effect {
    let default_opacity = if default_opacity.is_finite() {
        default_opacity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let Some(animation) = animation else {
        return Effect::identity(default_opacity);
    };
    let base = [
        (AnimProp::Opacity, AnimValue::Number(1.0)),
        (AnimProp::TranslateX, AnimValue::Px(0.0)),
        (AnimProp::TranslateY, AnimValue::Px(0.0)),
        (AnimProp::ScaleX, AnimValue::Number(1.0)),
        (AnimProp::ScaleY, AnimValue::Number(1.0)),
        (AnimProp::Rotate, AnimValue::Number(0.0)),
    ];
    let mut effect = Effect::identity(1.0);
    if let Some(values) = sample_progress(animation, progress, &base) {
        for (prop, value) in values {
            match (prop, value) {
                (AnimProp::Opacity, AnimValue::Number(value)) => {
                    effect.opacity = if value.is_finite() {
                        value.clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                }
                (AnimProp::TranslateX, AnimValue::Px(value)) => effect.translate[0] = value,
                (AnimProp::TranslateY, AnimValue::Px(value)) => effect.translate[1] = value,
                (AnimProp::ScaleX, AnimValue::Number(value)) => effect.scale[0] = value,
                (AnimProp::ScaleY, AnimValue::Number(value)) => effect.scale[1] = value,
                (AnimProp::Rotate, AnimValue::Number(value)) => effect.rotate = value,
                _ => {}
            }
        }
    }
    effect
}

/// Compone dos matrices `[a, b, c, d, tx, ty]` (outer ∘ inner).
pub(crate) fn compose_affines(
    outer: Option<[f32; 6]>,
    inner: Option<[f32; 6]>,
) -> Option<[f32; 6]> {
    match (outer, inner) {
        (None, None) => None,
        (Some(matrix), None) | (None, Some(matrix)) => Some(matrix),
        (Some(outer), Some(inner)) => Some(
            Affine2::from_matrix(outer)
                .then(Affine2::from_matrix(inner))
                .to_matrix(),
        ),
    }
}

/// Afín que lleva el rect `from` al rect `to` (traslación + escala).
pub(crate) fn rect_map(from: [f32; 4], to: [f32; 4]) -> [f32; 6] {
    let scale_axis = |from_extent: f32, to_extent: f32| {
        if from_extent.abs() > 1.0e-6 && from_extent.is_finite() && to_extent.is_finite() {
            to_extent / from_extent
        } else {
            1.0
        }
    };
    let sx = scale_axis(from[2], to[2]);
    let sy = scale_axis(from[3], to[3]);
    [sx, 0.0, 0.0, sy, to[0] - from[0] * sx, to[1] - from[1] * sy]
}

/// Interpola el rect viejo y el nuevo con el progreso ya easeado.
pub(crate) fn interpolate_rect(old: [f32; 4], new: [f32; 4], progress: f32) -> [f32; 4] {
    let lerp = |a: f32, b: f32| {
        if a.is_finite() && b.is_finite() {
            a + (b - a) * progress
        } else {
            b
        }
    };
    [
        lerp(old[0], new[0]),
        lerp(old[1], new[1]),
        lerp(old[2], new[2]),
        lerp(old[3], new[3]),
    ]
}

/// Override interno de emisión de un nodo vivo durante la transición.
///
/// La opacidad se MULTIPLICA por la del nodo (no toca props públicas) y la
/// afín se compone a la IZQUIERDA de su transform (espacio de escena).
#[derive(Clone, Copy, Debug)]
pub(crate) struct ViewTransitionOverride {
    pub(crate) opacity: f32,
    pub(crate) transform: Option<[f32; 6]>,
}

/// Fragmento viejo de un nombre capturado antes de la mutación.
#[derive(Debug)]
pub(crate) struct OldNamedFragment {
    pub(crate) name: String,
    pub(crate) fragment: Scene,
    pub(crate) rect: [f32; 4],
}

/// Rect nuevo resuelto de un nombre tras la mutación.
#[derive(Debug)]
pub(crate) struct NewNamedRect {
    pub(crate) name: String,
    pub(crate) id: WidgetId,
    pub(crate) rect: [f32; 4],
}

/// View Transition activa. Vive en [`crate::tree::WidgetTree`].
#[derive(Debug)]
pub(crate) struct ActiveViewTransition {
    pub(crate) id: ViewTransitionId,
    pub(crate) root: WidgetId,
    pub(crate) start: Instant,
    pub(crate) duration_ms: f32,
    pub(crate) easing: Easing,
    pub(crate) options: ViewTransitionOptions,
    pub(crate) old_root: Scene,
    pub(crate) old_root_rect: Option<[f32; 4]>,
    pub(crate) old_named: Vec<OldNamedFragment>,
    pub(crate) new_root_rect: Option<[f32; 4]>,
    pub(crate) new_named: Vec<NewNamedRect>,
    pub(crate) resolved: bool,
}

impl ActiveViewTransition {
    /// Progreso lineal `0..=1` con el reloj inyectado.
    pub(crate) fn progress(&self, now: Instant) -> f32 {
        if !self.duration_ms.is_finite() || self.duration_ms <= 0.0 {
            return 1.0;
        }
        let elapsed_ms = now.saturating_duration_since(self.start).as_secs_f32() * 1000.0;
        if elapsed_ms <= 0.0 {
            0.0
        } else if elapsed_ms >= self.duration_ms {
            1.0
        } else {
            elapsed_ms / self.duration_ms
        }
    }

    /// Progreso con la curva de la transición (morph y crossfade).
    pub(crate) fn eased_progress(&self, now: Instant) -> f32 {
        self.easing.sample(self.progress(now))
    }

    /// ¿La transición ya terminó en `now`?
    pub(crate) fn is_finished(&self, now: Instant) -> bool {
        self.progress(now) >= 1.0
    }

    /// Animaciones `(old, new, morph)` de un nombre, con fallback a la raíz.
    fn style_for(&self, name: &str) -> (Option<&Animation>, Option<&Animation>, bool) {
        match self.options.named.get(name) {
            Some(style) => (
                style.old.as_ref().or(self.options.old_animation.as_ref()),
                style.new.as_ref().or(self.options.new_animation.as_ref()),
                style.morph,
            ),
            None => (
                self.options.old_animation.as_ref(),
                self.options.new_animation.as_ref(),
                true,
            ),
        }
    }

    fn new_for_name(&self, name: &str) -> Option<&NewNamedRect> {
        self.new_named.iter().find(|new| new.name == name)
    }

    /// Overrides de los nodos VIVOS: la raíz y cada nombre con estado nuevo.
    pub(crate) fn live_overrides(&self, progress: f32) -> Vec<(WidgetId, ViewTransitionOverride)> {
        let mut overrides = Vec::new();
        if let Some(rect) = self.new_root_rect {
            let effect = sample_effect(self.options.new_animation.as_ref(), progress, progress);
            overrides.push((
                self.root,
                ViewTransitionOverride {
                    opacity: effect.opacity,
                    transform: effect.affine(rect),
                },
            ));
        }
        for new in &self.new_named {
            let (_, new_animation, morph) = self.style_for(&new.name);
            let effect = sample_effect(new_animation, progress, progress);
            let morph_map = if morph {
                self.old_named
                    .iter()
                    .find(|old| old.name == new.name)
                    .map(|old| rect_map(new.rect, interpolate_rect(old.rect, new.rect, progress)))
            } else {
                None
            };
            overrides.push((
                new.id,
                ViewTransitionOverride {
                    opacity: effect.opacity,
                    transform: compose_affines(effect.affine(new.rect), morph_map),
                },
            ));
        }
        overrides
    }

    /// Afín de ESCENA del efecto nuevo de la raíz, SIN su opacidad. Se compone
    /// sobre los fragmentos vivos de nombres anexados fuera de la capa de la
    /// raíz para que conserven su transform (p. ej. slide) sin heredar su
    /// opacidad. `None` si la raíz no tiene rect nuevo o el efecto no
    /// transforma.
    pub(crate) fn live_root_transform(&self, progress: f32) -> Option<[f32; 6]> {
        let rect = self.new_root_rect?;
        sample_effect(self.options.new_animation.as_ref(), progress, progress).affine(rect)
    }

    /// Fragmentos VIEJOS superpuestos al árbol vivo: primero la raíz, después
    /// cada nombre capturado (encima). `clip` es el clip de ESCENA del padre de
    /// la raíz de la transición: los fragmentos ya están en coordenadas de
    /// escena y se recortan como su raíz viva.
    pub(crate) fn append_old(&self, out: &mut Scene, progress: f32, clip: Option<ClipRect>) {
        let old_root_effect = sample_effect(
            self.options.old_animation.as_ref(),
            1.0 - progress,
            progress,
        );
        if old_root_effect.opacity > 0.0 {
            let transform = self
                .old_root_rect
                .and_then(|rect| old_root_effect.affine(rect));
            let _ = out.append_fragment(&self.old_root, old_root_effect.opacity, transform, clip);
        }
        for old in &self.old_named {
            let (old_animation, _, morph) = self.style_for(&old.name);
            let effect = sample_effect(old_animation, 1.0 - progress, progress);
            if effect.opacity <= 0.0 {
                continue;
            }
            let morph_map = if morph {
                self.new_for_name(&old.name)
                    .map(|new| rect_map(old.rect, interpolate_rect(old.rect, new.rect, progress)))
            } else {
                None
            };
            let transform = compose_affines(effect.affine(old.rect), morph_map);
            let _ = out.append_fragment(&old.fragment, effect.opacity, transform, clip);
        }
    }
}
