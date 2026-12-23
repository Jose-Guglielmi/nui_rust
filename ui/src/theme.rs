//! F-05 — Tema, tokens semánticos y estados interactivos.
//!
//! Este módulo es **puro cálculo de tokens**: no conoce `WidgetTree`, taffy ni
//! el árbol visual. Solo define colores, una tabla de tokens ([`Theme`]) y la
//! resolución de estilo de un control ([`StyleResolver`]). Los controles
//! consumen el resultado y lo aplican con `WidgetTree::set_paint` (paint-only,
//! contrato M-04): el tema NUNCA crea nodos ni toca el layout.
//!
//! # Precedencia de resolución (5 niveles, CONTRACTUAL)
//!
//! Un control resuelve su estilo combinando cinco niveles, de menor a mayor
//! prioridad:
//!
//! 1. **Defaults del componente** — p. ej. un botón arranca en
//!    [`Variant::Neutral`] y [`ControlState::Normal`]. Es la elección inicial
//!    del control, no del tema.
//! 2. **Tema** — los tokens de [`Theme`] (`primary`, `surface`, `on_surface`,
//!    `hover_overlay`, …) aportan los colores base y las métricas.
//! 3. **Variante** — [`Variant`] selecciona QUÉ token del tema es el base:
//!    `Primary → primary`, `Secondary → secondary`, `Neutral → surface`.
//! 4. **Estado interactivo** — [`ControlState`] modula el base elegido:
//!    `Hover`/`Pressed`/`Disabled` aplican su overlay, `FocusVisible` deja el
//!    base intacto y aporta el anillo de foco ([`StyleResolver::resolve_focus_ring`]).
//!    `Disabled` tiene **precedencia sobre `Hover` y `Pressed`**: un control
//!    deshabilitado no se resalta por hover ni por press (ver
//!    [`ControlState::from_flags`]).
//! 5. **Override explícito del usuario** — si el llamador pasa un color
//!    explícito para el control, ESE gana sobre todo lo anterior. El resolver
//!    no guarda overrides (no forman parte de su estado): el control aplica el
//!    nivel 5 como último paso, p. ej.
//!    `explicit.unwrap_or_else(|| resolver.resolve_background())`.
//!
//! # Ejemplo numérico
//!
//! Botón `Variant::Primary` en [`Theme::light`], en hover:
//!
//! * Nivel 2/3: base = `primary` = `#2563EB` → `(0.1451, 0.3882, 0.9216)`.
//! * Nivel 4: `hover_overlay` = negro con alfa `0.08`; `t = 0.08` y la mezcla
//!   es `base + (overlay − base)·t` ≈ `(0.1335, 0.3572, 0.8479)`, con la misma
//!   opacidad del base (el tinte no vuelve translúcido al control).
//! * Nivel 5: si el usuario pidió `Color::new(0.9, 0.1, 0.1, 1.0)`, ese color
//!   sustituye por completo al resultado anterior.

use std::fmt;

/// Color RGBA en la convención del motor: canales **sRGB** `0.0..=1.0`.
///
/// Se usa sRGB (no lineal) porque es lo que [`engine::tree::Paint`] espera:
/// `Paint::Solid` y `Paint::Text` documentan colores sRGB `0.0..=1.0` y la
/// conversión a lineal premultiplicado ocurre al empaquetar la escena. Por eso
/// [`Color::to_array`] se puede pasar tal cual a `set_paint` sin retoques.
///
/// El tipo es `Copy` y barato: compararlo/derivarlo no toca el árbol.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    /// Canal rojo `0.0..=1.0`.
    pub r: f32,
    /// Canal verde `0.0..=1.0`.
    pub g: f32,
    /// Canal azul `0.0..=1.0`.
    pub b: f32,
    /// Opacidad `0.0..=1.0` (`1.0` = opaco).
    pub a: f32,
}

impl Color {
    /// Construye un color a partir de sus cuatro canales sin transformarlos.
    #[must_use]
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// Construye un color **opaco** (`a = 1.0`).
    #[must_use]
    pub const fn opaque(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    /// Decodifica un RGB hex `0xRRGGBB` a sRGB con la opacidad dada.
    ///
    /// Misma convención que `engine::color::srgb_rgba_from_hex`: cada byte se
    /// divide entre `255.0` y `alpha` se clampa a `0.0..=1.0`.
    #[must_use]
    pub fn from_hex(rgb: u32, alpha: f32) -> Self {
        Self {
            r: f32::from(((rgb >> 16) & 0xFF) as u8) / 255.0,
            g: f32::from(((rgb >> 8) & 0xFF) as u8) / 255.0,
            b: f32::from((rgb & 0xFF) as u8) / 255.0,
            a: alpha.clamp(0.0, 1.0),
        }
    }

    /// Devuelve los canales como `[r, g, b, a]`, listos para un `Paint`.
    #[must_use]
    pub const fn to_array(self) -> [f32; 4] {
        [self.r, self.g, self.b, self.a]
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "rgba({:.3}, {:.3}, {:.3}, {:.3})",
            self.r, self.g, self.b, self.a
        )
    }
}

/// Tokens semánticos del tema (v1: sin elevación; transiciones fuera de alcance).
///
/// Los `Color` de superficie/acento son OPACOS; los `*_overlay` llevan un alfa
/// bajo que expresa la INTENSIDAD de la mezcla del estado (no la opacidad final
/// del control, ver [`StyleResolver::overlay`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    /// Fondo de la aplicación.
    pub background: Color,
    /// Fondo de controles y tarjetas apoyados sobre el fondo.
    pub surface: Color,
    /// Texto/ícono sobre [`Self::surface`].
    pub on_surface: Color,
    /// Color de acento principal (acción primaria).
    pub primary: Color,
    /// Texto/ícono sobre [`Self::primary`].
    pub on_primary: Color,
    /// Acento secundario (acciones de menor peso).
    pub secondary: Color,
    /// Texto/ícono sobre [`Self::secondary`].
    pub on_secondary: Color,
    /// Color de error/destructivo.
    pub error: Color,
    /// Anillo de foco visible (teclado/accesibilidad).
    pub focus_ring: Color,
    /// Overlay de hover (alfa = intensidad del tinte).
    pub hover_overlay: Color,
    /// Overlay de pressed (alfa = intensidad del tinte).
    pub pressed_overlay: Color,
    /// Overlay de deshabilitado (alfa = intensidad del tinte).
    pub disabled_overlay: Color,
    /// Tamaño de fuente base, px lógicos.
    pub font_size: f32,
    /// Familia tipográfica base.
    pub font_family: String,
    /// Espaciado pequeño, px lógicos.
    pub spacing_small: f32,
    /// Espaciado medio, px lógicos.
    pub spacing_medium: f32,
    /// Espaciado grande, px lógicos.
    pub spacing_large: f32,
    /// Radio de esquina pequeño, px lógicos.
    pub radius_small: f32,
    /// Radio de esquina medio, px lógicos.
    pub radius_medium: f32,
    /// Altura estándar de un control, px lógicos.
    pub control_height: f32,
}

/// Valor resuelto para una referencia tipada escrita en `view!`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ViewTokenValue {
    /// Token cromático RGBA.
    Color(Color),
    /// Token métrico en píxeles lógicos.
    Number(f32),
}

impl Theme {
    /// Tema claro: superficies blancas sobre un fondo gris muy suave y acento
    /// azul.
    #[must_use]
    pub fn light() -> Theme {
        Theme {
            background: Color::from_hex(0xF5_F5F7, 1.0),
            surface: Color::from_hex(0xFF_FFFF, 1.0),
            on_surface: Color::from_hex(0x1A_1A1E, 1.0),
            primary: Color::from_hex(0x25_63EB, 1.0),
            on_primary: Color::from_hex(0xFF_FFFF, 1.0),
            secondary: Color::from_hex(0xE2_E8F0, 1.0),
            on_secondary: Color::from_hex(0x1E_293B, 1.0),
            error: Color::from_hex(0xDC_2626, 1.0),
            focus_ring: Color::from_hex(0x25_63EB, 1.0),
            hover_overlay: Color::new(0.0, 0.0, 0.0, 0.08),
            pressed_overlay: Color::new(0.0, 0.0, 0.0, 0.16),
            disabled_overlay: Color::new(1.0, 1.0, 1.0, 0.55),
            font_size: 14.0,
            font_family: String::from("system-ui"),
            spacing_small: 4.0,
            spacing_medium: 8.0,
            spacing_large: 16.0,
            radius_small: 4.0,
            radius_medium: 8.0,
            control_height: 32.0,
        }
    }

    /// Tema oscuro: superficies casi negras y acento azul claro (contraste
    /// suficiente sobre el fondo oscuro).
    #[must_use]
    pub fn dark() -> Theme {
        Theme {
            background: Color::from_hex(0x12_1214, 1.0),
            surface: Color::from_hex(0x1E_1E24, 1.0),
            on_surface: Color::from_hex(0xE8_E8F0, 1.0),
            primary: Color::from_hex(0x4E_A8DE, 1.0),
            on_primary: Color::from_hex(0x0B_1220, 1.0),
            secondary: Color::from_hex(0x2A_2A33, 1.0),
            on_secondary: Color::from_hex(0xE8_E8F0, 1.0),
            error: Color::from_hex(0xF8_7171, 1.0),
            focus_ring: Color::from_hex(0x4E_A8DE, 1.0),
            hover_overlay: Color::new(1.0, 1.0, 1.0, 0.08),
            pressed_overlay: Color::new(1.0, 1.0, 1.0, 0.16),
            disabled_overlay: Color::new(1.0, 1.0, 1.0, 0.30),
            font_size: 14.0,
            font_family: String::from("system-ui"),
            spacing_small: 4.0,
            spacing_medium: 8.0,
            spacing_large: 16.0,
            radius_small: 4.0,
            radius_medium: 8.0,
            control_height: 32.0,
        }
    }

    /// Resuelve los nombres públicos de token usados por `view!`.
    ///
    /// Los nombres cortos (`space_lg`, `radius_md`) son parte de la sintaxis
    /// estable de la DSL y apuntan a los campos descriptivos de `Theme`.
    #[must_use]
    pub(crate) fn view_token(&self, name: &str) -> Option<ViewTokenValue> {
        let value = match name {
            "background" => ViewTokenValue::Color(self.background),
            "surface" => ViewTokenValue::Color(self.surface),
            "on_surface" => ViewTokenValue::Color(self.on_surface),
            "primary" => ViewTokenValue::Color(self.primary),
            "on_primary" => ViewTokenValue::Color(self.on_primary),
            "secondary" => ViewTokenValue::Color(self.secondary),
            "on_secondary" => ViewTokenValue::Color(self.on_secondary),
            "error" => ViewTokenValue::Color(self.error),
            "focus_ring" => ViewTokenValue::Color(self.focus_ring),
            "hover_overlay" => ViewTokenValue::Color(self.hover_overlay),
            "pressed_overlay" => ViewTokenValue::Color(self.pressed_overlay),
            "disabled_overlay" => ViewTokenValue::Color(self.disabled_overlay),
            "space_sm" => ViewTokenValue::Number(self.spacing_small),
            "space_md" => ViewTokenValue::Number(self.spacing_medium),
            "space_lg" => ViewTokenValue::Number(self.spacing_large),
            "radius_sm" => ViewTokenValue::Number(self.radius_small),
            "radius_md" => ViewTokenValue::Number(self.radius_medium),
            "font_size" => ViewTokenValue::Number(self.font_size),
            "control_height" => ViewTokenValue::Number(self.control_height),
            _ => return None,
        };
        Some(value)
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::light()
    }
}

/// Estado interactivo de un control (nivel 4 de la precedencia).
///
/// Es EXCLUYENTE: un control está en uno y solo uno de estos estados. Cuando
/// varios flags son ciertos a la vez, [`ControlState::from_flags`] resuelve la
/// combinación con la precedencia `Disabled > Pressed > Hover > FocusVisible >
/// Normal`; en particular, **`Disabled` gana sobre `Hover`/`Pressed`** (un
/// control deshabilitado no se resalta).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlState {
    /// Sin interacción: usa el color base tal cual.
    Normal,
    /// Cursor sobre el control: aplica `hover_overlay`.
    Hover,
    /// Botón presionado: aplica `pressed_overlay`.
    Pressed,
    /// Foco de teclado visible: base intacto + anillo de foco.
    FocusVisible,
    /// Deshabilitado: aplica `disabled_overlay`; nunca interactúa.
    Disabled,
}

impl ControlState {
    /// ¿El control responde a input en este estado? (`Disabled` → `false`).
    #[must_use]
    pub const fn is_interactive(self) -> bool {
        !matches!(self, Self::Disabled)
    }

    /// Colapsa varios flags de interacción en un único estado, aplicando la
    /// precedencia `Disabled > Pressed > Hover > FocusVisible > Normal`.
    ///
    /// Es el puente entre los flags que rastrea el input (`hovered`,
    /// `pressed`, `focus_visible`, `disabled`) y el enum del tema.
    #[must_use]
    pub const fn from_flags(
        disabled: bool,
        pressed: bool,
        hovered: bool,
        focus_visible: bool,
    ) -> Self {
        if disabled {
            Self::Disabled
        } else if pressed {
            Self::Pressed
        } else if hovered {
            Self::Hover
        } else if focus_visible {
            Self::FocusVisible
        } else {
            Self::Normal
        }
    }
}

/// Variante visual de un control (nivel 3 de la precedencia).
///
/// Cada variante elige un par de tokens del tema (fondo + contenido):
/// `Primary → primary/on_primary`, `Secondary → secondary/on_secondary`,
/// `Neutral → surface/on_surface`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    /// Acción principal (acento primario).
    Primary,
    /// Acción secundaria.
    Secondary,
    /// Superficie neutra (por defecto).
    Neutral,
}

impl Default for Variant {
    /// Variante por defecto de los controles: [`Variant::Neutral`].
    ///
    /// Es el nivel 1 de la precedencia de resolución (defaults del
    /// componente): un control que no recibe una variante explícita arranca en
    /// la superficie neutra del tema, por paridad con el resto de la API.
    fn default() -> Self {
        Variant::Neutral
    }
}

/// Resuelve colores de un control a partir del tema, la variante y el estado.
///
/// Aplica los niveles 2–4 de la precedencia documentada en el módulo. El
/// nivel 5 (override explícito del usuario) lo aplica el control al final,
/// fuera de este tipo: el resolver no guarda overrides.
///
/// Es un préstamo barato (`Copy`) sobre un [`Theme`]: no posee el tema y no
/// toca el árbol visual.
#[derive(Debug, Clone, Copy)]
pub struct StyleResolver<'a> {
    theme: &'a Theme,
    variant: Variant,
    state: ControlState,
}

impl<'a> StyleResolver<'a> {
    /// Crea un resolver para `theme` en la `variant` y el `state` dados.
    #[must_use]
    pub const fn new(theme: &'a Theme, variant: Variant, state: ControlState) -> Self {
        Self {
            theme,
            variant,
            state,
        }
    }

    /// Tema sobre el que resuelve este resolver.
    #[must_use]
    pub const fn theme(&self) -> &'a Theme {
        self.theme
    }

    /// Variante visual solicitada.
    #[must_use]
    pub const fn variant(&self) -> Variant {
        self.variant
    }

    /// Estado interactivo solicitado.
    #[must_use]
    pub const fn state(&self) -> ControlState {
        self.state
    }

    /// Color de fondo del control: base por variante, modulado por el estado.
    ///
    /// * `Primary`/`Secondary`/`Neutral` parten de `primary`/`secondary`/
    ///   `surface`.
    /// * `Hover`, `Pressed` y `Disabled` aplican su overlay con
    ///   [`Self::overlay`] (un tinte: el alfa del overlay es la intensidad y la
    ///   opacidad del base se conserva).
    /// * `Normal` y `FocusVisible` dejan el base intacto (el foco se dibuja
    ///   aparte, ver [`Self::resolve_focus_ring`]).
    #[must_use]
    pub fn resolve_background(&self) -> Color {
        let base = match self.variant {
            Variant::Primary => self.theme.primary,
            Variant::Secondary => self.theme.secondary,
            Variant::Neutral => self.theme.surface,
        };
        match self.state {
            ControlState::Normal | ControlState::FocusVisible => base,
            ControlState::Hover => Self::overlay(base, self.theme.hover_overlay),
            ControlState::Pressed => Self::overlay(base, self.theme.pressed_overlay),
            ControlState::Disabled => Self::overlay(base, self.theme.disabled_overlay),
        }
    }

    /// Color de texto/ícono del control: el token `on_*` de la variante.
    ///
    /// * `Primary → on_primary`
    /// * `Secondary → on_secondary`
    /// * `Neutral → on_surface`
    ///
    /// El estado no lo altera: los overlays modulan el FONDO; el contraste del
    /// contenido lo fija la variante.
    #[must_use]
    pub fn resolve_content(&self) -> Color {
        match self.variant {
            Variant::Primary => self.theme.on_primary,
            Variant::Secondary => self.theme.on_secondary,
            Variant::Neutral => self.theme.on_surface,
        }
    }

    /// Anillo de foco: `Some(focus_ring)` SOLO en [`ControlState::FocusVisible`].
    ///
    /// El resto de estados devuelve `None` para que el control no dibuje
    /// anillo (el foco por ratón normalmente no lo muestra; lo decide el
    /// llamador pasando `FocusVisible` o no).
    #[must_use]
    pub fn resolve_focus_ring(&self) -> Option<Color> {
        match self.state {
            ControlState::FocusVisible => Some(self.theme.focus_ring),
            ControlState::Normal
            | ControlState::Hover
            | ControlState::Pressed
            | ControlState::Disabled => None,
        }
    }

    /// Mezcla `overlay` sobre `base` en función del alfa del overlay.
    ///
    /// Fórmula (mezcla lineal simple, canal a canal para RGB):
    ///
    /// ```text
    /// t       = clamp(overlay.a, 0.0, 1.0)
    /// out.rgb = base.rgb + (overlay.rgb − base.rgb) · t
    /// out.a   = base.a
    /// ```
    ///
    /// El alfa del overlay es la **intensidad del tinte**, no la opacidad del
    /// resultado: `t = 0` devuelve `base` exacto, `t = 1` devuelve el RGB del
    /// overlay conservando `base.a` (con un base opaco, el resultado es
    /// exactamente `overlay`). Este comportamiento es el que necesitan los
    /// estados de un control: un hover nunca debe volver translúcido el fondo.
    #[must_use]
    pub fn overlay(base: Color, overlay: Color) -> Color {
        let t = overlay.a.clamp(0.0, 1.0);
        if t <= 0.0 {
            return base;
        }
        if t >= 1.0 {
            return Color {
                r: overlay.r,
                g: overlay.g,
                b: overlay.b,
                a: base.a,
            };
        }
        Color {
            r: base.r + (overlay.r - base.r) * t,
            g: base.g + (overlay.g - base.g) * t,
            b: base.b + (overlay.b - base.b) * t,
            a: base.a,
        }
    }
}

/// Fondo compartido de un editor de texto CON foco: token `focus_ring` del
/// tema. Única definición para `TextField` y `TextArea` (no duplicar).
#[must_use]
pub(crate) fn focus_background(theme: &Theme) -> [f32; 4] {
    theme.focus_ring.to_array()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Compara dos canales con la tolerancia de la spec (1e-6).
    fn assert_close(actual: f32, expected: f32, context: &str) {
        assert!(
            (actual - expected).abs() <= 1e-6,
            "{context}: esperado {expected}, obtenido {actual}"
        );
    }

    /// Compara dos colores canal a canal con tolerancia.
    fn assert_color_close(actual: Color, expected: Color) {
        assert_close(actual.r, expected.r, "canal r");
        assert_close(actual.g, expected.g, "canal g");
        assert_close(actual.b, expected.b, "canal b");
        assert_close(actual.a, expected.a, "canal a");
    }

    /// 1. Los tokens clave difieren entre el tema claro y el oscuro, y los dos
    ///    temas no son iguales en conjunto.
    #[test]
    fn light_and_dark_differ() {
        let light = Theme::light();
        let dark = Theme::dark();

        assert_ne!(light.background, dark.background, "fondo distinto");
        assert_ne!(light.surface, dark.surface, "superficie distinta");
        assert_ne!(light.on_surface, dark.on_surface, "texto distinto");
        assert_ne!(light.primary, dark.primary, "acento distinto");
        assert_ne!(light.on_primary, dark.on_primary, "on_primary distinto");
        assert_ne!(light.error, dark.error, "error distinto");
        assert_ne!(light.focus_ring, dark.focus_ring, "foco distinto");
        assert_ne!(light, dark, "el tema completo debe diferir");
    }

    #[test]
    fn view_token_names_resolve_to_the_theme_fields() {
        let theme = Theme::light();
        assert_eq!(
            theme.view_token("primary"),
            Some(ViewTokenValue::Color(theme.primary))
        );
        assert_eq!(
            theme.view_token("space_lg"),
            Some(ViewTokenValue::Number(theme.spacing_large))
        );
        assert_eq!(
            theme.view_token("radius_md"),
            Some(ViewTokenValue::Number(theme.radius_medium))
        );
        assert_eq!(
            theme.view_token("font_size"),
            Some(ViewTokenValue::Number(theme.font_size))
        );
        assert_eq!(theme.view_token("unknown"), None);
    }

    /// 2. `Disabled` tiene precedencia sobre `Hover`/`Pressed`: un control
    ///    deshabilitado resuelve como deshabilitado aunque el cursor esté
    ///    encima y el botón esté presionado.
    #[test]
    fn disabled_wins_over_hover() {
        let theme = Theme::light();

        let combined = ControlState::from_flags(true, true, true, true);
        assert_eq!(
            combined,
            ControlState::Disabled,
            "Disabled debe colapsar cualquier combinación de flags"
        );
        assert!(
            !combined.is_interactive(),
            "un control deshabilitado no es interactivo"
        );

        let resolver = StyleResolver::new(&theme, Variant::Primary, combined);
        let disabled = StyleResolver::new(&theme, Variant::Primary, ControlState::Disabled);
        let hovered = StyleResolver::new(&theme, Variant::Primary, ControlState::Hover);

        assert_eq!(
            resolver.resolve_background(),
            disabled.resolve_background(),
            "el resultado es exactamente el de Disabled"
        );
        assert_ne!(
            resolver.resolve_background(),
            hovered.resolve_background(),
            "el hover no debe colarse sobre Disabled"
        );
    }

    /// 3. La mezcla por alfa respeta los tres puntos clave: 0 → base exacto,
    ///    1 → color del overlay (base opaco), 0.5 → punto medio canal a canal.
    #[test]
    fn overlay_blends_by_alpha() {
        let base = Color::new(0.2, 0.4, 0.6, 1.0);

        let transparent = Color::new(0.9, 0.8, 0.7, 0.0);
        assert_eq!(
            StyleResolver::overlay(base, transparent),
            base,
            "alfa 0 devuelve el base exacto"
        );

        let opaque = Color::new(0.9, 0.8, 0.7, 1.0);
        assert_eq!(
            StyleResolver::overlay(base, opaque),
            opaque,
            "alfa 1 devuelve el overlay exacto (base opaco)"
        );

        // Base y overlay comparten alfa 0.5: el punto medio incluye el canal
        // alpha, que se conserva igual al base (también su punto medio).
        let half_base = Color::new(0.2, 0.4, 0.6, 0.5);
        let half_overlay = Color::new(0.6, 0.2, 0.8, 0.5);
        let blended = StyleResolver::overlay(half_base, half_overlay);
        assert_color_close(blended, Color::new(0.4, 0.3, 0.7, 0.5));
    }

    /// 4. Cada variante elige sus tokens del tema (fondo y contenido `on_*`).
    #[test]
    fn variants_pick_theme_tokens() {
        let theme = Theme::light();

        let primary = StyleResolver::new(&theme, Variant::Primary, ControlState::Normal);
        assert_eq!(primary.resolve_background(), theme.primary);
        assert_eq!(primary.resolve_content(), theme.on_primary);

        let secondary = StyleResolver::new(&theme, Variant::Secondary, ControlState::Normal);
        assert_eq!(secondary.resolve_background(), theme.secondary);
        assert_eq!(secondary.resolve_content(), theme.on_secondary);

        let neutral = StyleResolver::new(&theme, Variant::Neutral, ControlState::Normal);
        assert_eq!(neutral.resolve_background(), theme.surface);
        assert_eq!(neutral.resolve_content(), theme.on_surface);
    }

    /// 5. El anillo de foco solo existe en `FocusVisible`; en el resto de
    ///    estados el resolver devuelve `None`.
    #[test]
    fn focus_ring_only_when_visible() {
        let theme = Theme::dark();

        for state in [
            ControlState::Normal,
            ControlState::Hover,
            ControlState::Pressed,
            ControlState::Disabled,
        ] {
            let resolver = StyleResolver::new(&theme, Variant::Primary, state);
            assert_eq!(
                resolver.resolve_focus_ring(),
                None,
                "sin anillo en {state:?}"
            );
        }

        let focused = StyleResolver::new(&theme, Variant::Primary, ControlState::FocusVisible);
        assert_eq!(
            focused.resolve_focus_ring(),
            Some(theme.focus_ring),
            "FocusVisible devuelve el token focus_ring"
        );
    }
}
