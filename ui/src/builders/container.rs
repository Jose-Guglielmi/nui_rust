//! `ContainerConfig`: configuración reutilizable de un contenedor.
//!
//! Es un valor **independiente del árbol** (`Clone`, sin `&Tree`, sin
//! callbacks): envuelve [`ContainerProps`] (contrato de montaje del engine) y
//! añade los extras que hoy solo existen como setters post-montaje
//! ([`OverflowContribution`], indicador de scroll) más el color del borde.
//!
//! # Fuente única del borde
//!
//! [`ContainerProps`] expone un `border: Option<Border>` que el montaje aplica
//! llamando a `set_border`, y ese setter **sobrescribe** el grosor de
//! `style.border` (`ui/src/compose.rs:113-119, 369-371`). Para que el grosor
//! tenga una única fuente (`Style.border`), [`ContainerConfig::from_props`]
//! normaliza: si `props.border` es `Some(Border { width, color })`, mueve
//! `width` a los cuatro lados de `style.border`, guarda `color` en
//! `border_color` y deja `props.border = None`. A partir de ahí `compose`
//! nunca pisa el grosor.
//!
//! # Unidades
//!
//! Los setters de layout aceptan [`Extent`], [`Length`] y [`LengthAuto`] de
//! [`crate::builders::units`]. `padding(auto())` **no compila** (a propósito):
//!
//! ```compile_fail
//! use ui::builders::ContainerConfig;
//! use ui::builders::units::auto;
//!
//! let _ = ContainerConfig::column().padding(auto());
//! ```
//!
//! # Uso
//!
//! ```
//! use ui::builders::ContainerConfig;
//! use ui::builders::units::{auto, percent};
//!
//! let config = ContainerConfig::column()
//!     .padding(12.0)
//!     .gap(8.0)
//!     .width(percent(50.0))
//!     .height(auto())
//!     .background([0.1, 0.2, 0.3, 1.0]);
//!
//! assert_eq!(config.props().corner_radius, 0.0);
//! ```
//!
//! # Hijos existentes
//!
//! [`ContainerConfig::children_ids`] cuelga ids de widgets ya montados. Un
//! [`WidgetId`] pertenece a UN árbol concreto: una config con ids **no es
//! reutilizable** entre árboles distintos (limitación de identidad, 2D.0).
//! Para reutilizar una config, usá los setters visuales/de layout y dejá los
//! ids fuera (o cloná y reemplazalos por árbol).
//!
//! [`ContainerConfig::children_handles`] es la variante CON identidad: copia
//! de cada handle su [`TreeId`] y, al montar, valida que TODOS los hijos sean
//! de este árbol y sigan vivos **antes** de crear el contenedor y de llamar
//! `set_children`. Si uno falla no se aplica ninguno. La terminal
//! [`ContainerBuilder::try_mount_checked`] reporta
//! [`ContainerMountError::ForeignTree`] / [`ContainerMountError::DeadChild`];
//! las terminales heredadas (`mount`, `children`, `try_mount`) hacen
//! `debug_assert!` y aplican su rechazo vigente (handle muerto o
//! [`UiContextError::InvalidChildren`]) sin crear nodos. `children_ids` sigue
//! siendo la vía de ids crudos: local y no detectable (§5.8).

use std::fmt;

use engine::canvas::CanvasHandle;
use engine::taffy::{FlexDirection, Overflow, Style};
use engine::texture::TextureId;
use engine::tree::{
    BackfaceVisibility, Border, OverflowContribution, Paint, ScrollBehavior, ScrollMode,
    ScrollPolicy, ScrollSnapAlign, ScrollSnapStop, ScrollSnapType, TransformStyle, TreeId,
    WidgetId, WidgetTree,
};
use engine::{
    BoxShadow, ClickHandler, ClipPath, FilterFn, ListenerId, OffsetPath, OffsetRotate, Transition,
};

use crate::builders::layout;
use crate::compose::{self, ContainerHandle, ContainerProps, TreeHandle};
use crate::scope::Scope;
use crate::ui_context::{UiContext, UiContextError};

use super::layout::impl_layout_methods;

/// Partes descompuestas de una [`ContainerConfig`] para la terminal de montaje.
///
/// Los valores visuales de la fase 3a (`opacity`, transform) viajan aparte de
/// [`ContainerProps`] para aplicarse DESPUÉS del montaje y ANTES de la
/// transición declarada, igual que el borde o el indicador de scroll.
pub(crate) struct ContainerParts {
    pub(crate) props: ContainerProps,
    pub(crate) scroll_indicator: Option<bool>,
    pub(crate) overflow_contribution: Option<OverflowContribution>,
    pub(crate) border_color: Option<[f32; 4]>,
    pub(crate) scroll_behavior: Option<ScrollBehavior>,
    pub(crate) transition: Option<Transition>,
    pub(crate) opacity: Option<f32>,
    pub(crate) translate: Option<[f32; 2]>,
    pub(crate) scale: Option<[f32; 2]>,
    pub(crate) rotate: Option<f32>,
    pub(crate) rotate_x: Option<f32>,
    pub(crate) rotate_y: Option<f32>,
    pub(crate) translate_z: Option<f32>,
    pub(crate) perspective: Option<f32>,
    pub(crate) perspective_origin: Option<[f32; 2]>,
    pub(crate) backface_visibility: Option<BackfaceVisibility>,
    pub(crate) transform_style: Option<TransformStyle>,
    pub(crate) offset_path: Option<OffsetPath>,
    pub(crate) offset_distance: Option<f32>,
    pub(crate) offset_position: Option<[f32; 2]>,
    pub(crate) offset_rotate: Option<OffsetRotate>,
    pub(crate) offset_anchor: Option<[f32; 2]>,
    /// `view-transition-name` inicial (fase 9b).
    pub(crate) view_transition_name: Option<String>,
    pub(crate) transform_origin: Option<[f32; 2]>,
    pub(crate) skew: Option<[f32; 2]>,
    pub(crate) scroll_snap_type: Option<ScrollSnapType>,
    pub(crate) scroll_padding: Option<[f32; 4]>,
    pub(crate) scroll_snap_align: Option<[ScrollSnapAlign; 2]>,
    pub(crate) scroll_snap_stop: Option<ScrollSnapStop>,
    /// Sombras iniciales (fase 7).
    pub(crate) box_shadows: Option<Vec<BoxShadow>>,
    /// Filtros iniciales (fase 7).
    pub(crate) filters: Option<Vec<FilterFn>>,
    /// Forma de recorte inicial (fase 7).
    pub(crate) clip_path: Option<ClipPath>,
}

/// Un hijo de [`ContainerConfig::children_handles`] pertenece a otro árbol.
///
/// `expected` es el [`TreeId`] del árbol donde se intentó montar, `found` el
/// del handle ajeno e `index` su posición (0-based) en la lista de hijos. La
/// validación recorre TODOS los hijos antes de crear el contenedor: un error
/// no deja efectos en ninguno de los dos árboles.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForeignTree {
    /// Árbol donde se intentó montar el contenedor.
    pub expected: TreeId,
    /// Árbol al que pertenece el handle rechazado.
    pub found: TreeId,
    /// Posición del handle rechazado en la lista de hijos.
    pub index: usize,
}

impl fmt::Display for ForeignTree {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "el hijo {} pertenece a otro árbol ({:?} ≠ {:?})",
            self.index, self.found, self.expected
        )
    }
}

impl std::error::Error for ForeignTree {}

/// Error de [`ContainerBuilder::try_mount_checked`].
///
/// Compone la prevalidación heredada ([`UiContextError`]) con los fallos de
/// identidad de [`ContainerConfig::children_handles`]. Es `#[non_exhaustive]`
/// y todos los caminos `Err` cumplen §5.7: sin pánico por estas condiciones y
/// sin efectos en el árbol ni en el scope.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerMountError {
    /// Fallo de la prevalidación vigente (scope desmontado, padre ausente o
    /// lista cruda de `children_ids` inválida).
    Context(UiContextError),
    /// Un handle de `children_handles` pertenece a otro árbol.
    ForeignTree(ForeignTree),
    /// Un handle de `children_handles` nació en este árbol pero su nodo ya no
    /// vive (`index` es su posición en la lista).
    DeadChild {
        /// Posición del handle muerto en la lista de hijos.
        index: usize,
    },
}

impl fmt::Display for ContainerMountError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Context(error) => write!(f, "{error}"),
            Self::ForeignTree(error) => write!(f, "{error}"),
            Self::DeadChild { index } => {
                write!(f, "el hijo {index} ya no está vivo en este árbol")
            }
        }
    }
}

impl std::error::Error for ContainerMountError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Context(error) => Some(error),
            Self::ForeignTree(error) => Some(error),
            Self::DeadChild { .. } => None,
        }
    }
}

impl From<UiContextError> for ContainerMountError {
    fn from(error: UiContextError) -> Self {
        Self::Context(error)
    }
}

/// Valida TODOS los handles de `children_handles` contra `tree` (identidad y
/// liveness), sin tocar nada. Se llama antes de crear el contenedor.
pub(crate) fn validate_handle_children(
    tree: &WidgetTree,
    handles: &[(WidgetId, TreeId)],
) -> Result<(), ContainerMountError> {
    let expected = tree.id();
    for (index, &(id, found)) in handles.iter().enumerate() {
        if found != expected {
            return Err(ContainerMountError::ForeignTree(ForeignTree {
                expected,
                found,
                index,
            }));
        }
        if !tree.contains(id) {
            return Err(ContainerMountError::DeadChild { index });
        }
    }
    Ok(())
}

/// Configuración completa de un contenedor, independiente del árbol.
///
/// Ver la doc del módulo para la normalización del borde y la precedencia
/// secuencial de setters.
#[derive(Debug, Clone)]
#[must_use = "una config no monta nada por sí sola; pasala a un builder o a su terminal de montaje"]
pub struct ContainerConfig {
    props: ContainerProps,
    scroll_indicator: Option<bool>,
    overflow_contribution: Option<OverflowContribution>,
    /// Color del borde normalizado (la fuente del grosor es `style.border`).
    border_color: Option<[f32; 4]>,
    /// Comportamiento de scroll programático al montar (fase 4).
    scroll_behavior: Option<ScrollBehavior>,
    /// Pares `(WidgetId, TreeId)` de `children_handles`, en orden. Se validan
    /// al montar antes de crear el nodo. `children_ids` los limpia.
    handle_children: Vec<(WidgetId, TreeId)>,
    /// Transición implícita que se instala en el nodo al montar.
    transition: Option<Transition>,
    /// Opacidad de grupo inicial (fase 3a-U3).
    opacity: Option<f32>,
    /// Traslación visual inicial (fase 3a-U3).
    translate: Option<[f32; 2]>,
    /// Escala visual inicial (fase 3a-U3).
    scale: Option<[f32; 2]>,
    /// Rotación visual inicial en grados (fase 3b).
    rotate: Option<f32>,
    /// Rotación 3D inicial en X, grados (fase 8).
    rotate_x: Option<f32>,
    /// Rotación 3D inicial en Y, grados (fase 8).
    rotate_y: Option<f32>,
    /// Traslación 3D inicial en Z, px (fase 8).
    translate_z: Option<f32>,
    /// `perspective` inicial del nodo como contenedor de sus hijos (fase 8).
    perspective: Option<f32>,
    /// Origen de la `perspective` inicial como fracción de la caja (fase 8).
    perspective_origin: Option<[f32; 2]>,
    /// `backface-visibility` inicial del nodo (fase 8).
    backface_visibility: Option<BackfaceVisibility>,
    /// `transform-style` inicial (fase 10).
    transform_style: Option<TransformStyle>,
    /// `offset-path` inicial (fase 9).
    offset_path: Option<OffsetPath>,
    /// `offset-distance` inicial como fracción `0..=1` (fase 9).
    offset_distance: Option<f32>,
    /// `offset-position` inicial en px relativos al padre (fase 9).
    offset_position: Option<[f32; 2]>,
    /// `offset-rotate` inicial (fase 9).
    offset_rotate: Option<OffsetRotate>,
    /// `offset-anchor` inicial como fracción de la caja (fase 9).
    offset_anchor: Option<[f32; 2]>,
    /// `view-transition-name` inicial (fase 9b).
    view_transition_name: Option<String>,
    /// Origen de transformación inicial (fase 3a-U3).
    transform_origin: Option<[f32; 2]>,
    /// Skew visual inicial en grados (fase 6).
    skew: Option<[f32; 2]>,
    /// `scroll-snap-type` inicial del scroller (fase 6).
    scroll_snap_type: Option<ScrollSnapType>,
    /// `scroll-padding` inicial del scroller `[top, right, bottom, left]`.
    scroll_padding: Option<[f32; 4]>,
    /// `scroll-snap-align` inicial del hijo `[x, y]` (fase 6).
    scroll_snap_align: Option<[ScrollSnapAlign; 2]>,
    /// `scroll-snap-stop` inicial del hijo (fase 6).
    scroll_snap_stop: Option<ScrollSnapStop>,
    /// Sombras iniciales en orden CSS (fase 7).
    box_shadows: Option<Vec<BoxShadow>>,
    /// Filtros CSS iniciales en orden (fase 7).
    filters: Option<Vec<FilterFn>>,
    /// Forma `clip-path` inicial (fase 7).
    clip_path: Option<ClipPath>,
}

impl ContainerConfig {
    /// Contenedor con los defaults de [`ContainerProps::new`]: estilo
    /// `Style::default()`, `Paint::None`, sin hijos.
    pub fn new() -> Self {
        Self::from_props(ContainerProps::new(Style::default()))
    }

    /// Contenedor en columna (`flex_direction = column`).
    pub fn column() -> Self {
        Self::from_props(ContainerProps::new(Style {
            flex_direction: FlexDirection::Column,
            ..Style::default()
        }))
    }

    /// Contenedor en fila (`flex_direction = row`, el default de taffy).
    pub fn row() -> Self {
        Self::from_props(ContainerProps::new(Style {
            flex_direction: FlexDirection::Row,
            ..Style::default()
        }))
    }

    /// Envuelve props existentes, normalizando el borde (ver doc del módulo).
    pub fn from_props(mut props: ContainerProps) -> Self {
        let border_color = props.border.take().map(|border: Border| {
            layout::set_uniform_border(&mut props.style, border.width);
            border.color
        });
        Self {
            props,
            scroll_indicator: None,
            overflow_contribution: None,
            border_color,
            scroll_behavior: None,
            handle_children: Vec::new(),
            transition: None,
            opacity: None,
            translate: None,
            scale: None,
            rotate: None,
            rotate_x: None,
            rotate_y: None,
            translate_z: None,
            perspective: None,
            perspective_origin: None,
            backface_visibility: None,
            transform_style: None,
            offset_path: None,
            offset_distance: None,
            offset_position: None,
            offset_rotate: None,
            offset_anchor: None,
            view_transition_name: None,
            transform_origin: None,
            skew: None,
            scroll_snap_type: None,
            scroll_padding: None,
            scroll_snap_align: None,
            scroll_snap_stop: None,
            box_shadows: None,
            filters: None,
            clip_path: None,
        }
    }

    /// Acceso de solo lectura a las props que consumirá el montaje.
    #[must_use]
    pub fn props(&self) -> &ContainerProps {
        &self.props
    }

    /// Descompone la config para la terminal de montaje (unidad posterior).
    #[must_use]
    pub(crate) fn into_parts(self) -> ContainerParts {
        ContainerParts {
            props: self.props,
            scroll_indicator: self.scroll_indicator,
            overflow_contribution: self.overflow_contribution,
            border_color: self.border_color,
            scroll_behavior: self.scroll_behavior,
            transition: self.transition,
            opacity: self.opacity,
            translate: self.translate,
            scale: self.scale,
            rotate: self.rotate,
            rotate_x: self.rotate_x,
            rotate_y: self.rotate_y,
            translate_z: self.translate_z,
            perspective: self.perspective,
            perspective_origin: self.perspective_origin,
            backface_visibility: self.backface_visibility,
            transform_style: self.transform_style,
            offset_path: self.offset_path,
            offset_distance: self.offset_distance,
            offset_position: self.offset_position,
            offset_rotate: self.offset_rotate,
            offset_anchor: self.offset_anchor,
            view_transition_name: self.view_transition_name,
            transform_origin: self.transform_origin,
            skew: self.skew,
            scroll_snap_type: self.scroll_snap_type,
            scroll_padding: self.scroll_padding,
            scroll_snap_align: self.scroll_snap_align,
            scroll_snap_stop: self.scroll_snap_stop,
            box_shadows: self.box_shadows,
            filters: self.filters,
            clip_path: self.clip_path,
        }
    }

    /// `style_mut` que consume la macro de layout.
    pub(crate) fn style_mut(&mut self) -> &mut Style {
        &mut self.props.style
    }

    /// Pares `(id, TreeId)` acumulados por [`Self::children_handles`].
    pub(crate) fn handle_children(&self) -> &[(WidgetId, TreeId)] {
        &self.handle_children
    }

    impl_layout_methods!();

    /// Fondo sólido (`Paint::Solid`). Equivale a [`Self::paint`] con Solid.
    pub fn background(mut self, color: [f32; 4]) -> Self {
        self.props.paint = Paint::Solid { color };
        self
    }

    /// Reemplaza el `Paint` ENTERO (None/Solid/Text/Texture/Canvas).
    pub fn paint(mut self, paint: Paint) -> Self {
        self.props.paint = paint;
        self
    }

    /// Atajo: `Paint::Texture` con el handle dado.
    pub fn texture(mut self, handle: TextureId) -> Self {
        self.props.paint = Paint::Texture { handle };
        self
    }

    /// Atajo: `Paint::Canvas` con el handle dado.
    pub fn canvas(mut self, handle: CanvasHandle) -> Self {
        self.props.paint = Paint::Canvas { handle };
        self
    }

    /// Radio de esquinas (px lógicos).
    pub fn radius(mut self, value: f32) -> Self {
        self.props.corner_radius = value;
        self
    }

    /// Borde uniforme: grosor en `style.border` (4 lados) + color.
    ///
    /// No escribe `props.border`: el grosor tiene una única fuente para que
    /// `compose` no lo sobrescriba.
    pub fn border(mut self, width: f32, color: [f32; 4]) -> Self {
        layout::set_uniform_border(&mut self.props.style, width);
        self.border_color = Some(color);
        self
    }

    /// Solo el grosor del borde (conserva el color actual).
    pub fn border_width(mut self, width: f32) -> Self {
        layout::set_uniform_border(&mut self.props.style, width);
        self
    }

    /// Solo el color del borde (conserva el grosor actual).
    pub fn border_color(mut self, color: [f32; 4]) -> Self {
        self.border_color = Some(color);
        self
    }

    /// Transición implícita que se instala en el nodo al montar.
    ///
    /// Tras el montaje, los setters públicos (width/height por `set_style`,
    /// fondo por `set_paint`, color de borde) animan solos hacia el nuevo
    /// valor. La transición se aplica DESPUÉS de los valores iniciales, así
    /// que el montaje no anima desde defaults.
    pub fn transition(mut self, transition: Transition) -> Self {
        self.transition = Some(transition);
        self
    }

    /// Opacidad de grupo inicial (`opacity`, `0.0..=1.0`).
    ///
    /// Se aplica al montar con [`WidgetTree::set_opacity`] ANTES de la
    /// transición declarada, así el nodo no anima desde el default. Afecta a
    /// todo el subárbol en una sola capa: dos hijos solapados no se oscurecen
    /// dos veces.
    pub fn opacity(mut self, value: f32) -> Self {
        self.opacity = Some(value);
        self
    }

    /// Traslación visual inicial en px lógicos (`transform: translate`).
    ///
    /// Se aplica al montar con [`WidgetTree::set_translate`] antes de la
    /// transición; no participa del layout.
    pub fn translate(mut self, x: f32, y: f32) -> Self {
        self.translate = Some([x, y]);
        self
    }

    /// Escala visual inicial uniforme (`transform: scale`).
    ///
    /// Se aplica al montar con [`WidgetTree::set_scale`] antes de la
    /// transición; `1.0` es identidad.
    pub fn scale(mut self, value: f32) -> Self {
        self.scale = Some([value, value]);
        self
    }

    /// Escala visual inicial no uniforme (`transform: scale(sx, sy)`).
    ///
    /// Se aplica al montar con [`WidgetTree::set_scale`] antes de la
    /// transición. Un eje negativo produce espejo.
    pub fn scale_xy(mut self, sx: f32, sy: f32) -> Self {
        self.scale = Some([sx, sy]);
        self
    }

    /// Rotación visual inicial en grados (`transform: rotate`, sentido CSS).
    ///
    /// Se aplica al montar con [`WidgetTree::set_rotate`] antes de la
    /// transición; no participa del layout.
    pub fn rotate(mut self, degrees: f32) -> Self {
        self.rotate = Some(degrees);
        self
    }

    /// Rotación 3D inicial en X, en grados (`transform: rotateX`, fase 8).
    ///
    /// Se aplica al montar con [`WidgetTree::set_rotate_x`] antes de la
    /// transición; una componente 3D no nula promueve el nodo a capa con
    /// homografía.
    pub fn rotate_x(mut self, degrees: f32) -> Self {
        self.rotate_x = Some(degrees);
        self
    }

    /// Rotación 3D inicial en Y, en grados (`transform: rotateY`, fase 8).
    ///
    /// Se aplica al montar con [`WidgetTree::set_rotate_y`] antes de la
    /// transición.
    pub fn rotate_y(mut self, degrees: f32) -> Self {
        self.rotate_y = Some(degrees);
        self
    }

    /// Traslación 3D inicial en Z, en px lógicos (`transform: translateZ`).
    ///
    /// Se aplica al montar con [`WidgetTree::set_translate_z`] antes de la
    /// transición; no participa del layout.
    pub fn translate_z(mut self, px: f32) -> Self {
        self.translate_z = Some(px);
        self
    }

    /// `perspective` inicial del nodo como contenedor de sus hijos (px).
    ///
    /// Se aplica al montar con [`WidgetTree::set_perspective`]. Afecta a la
    /// proyección de los hijos transformados, no al propio nodo. El motor
    /// sanea `<= 0`/no finito a `None`.
    pub fn perspective(mut self, px: f32) -> Self {
        self.perspective = Some(px);
        self
    }

    /// Origen de la `perspective` inicial como fracción de la caja.
    ///
    /// Se aplica al montar con [`WidgetTree::set_perspective_origin`]; el
    /// default del motor es el centro `[0.5, 0.5]`.
    pub fn perspective_origin(mut self, fx: f32, fy: f32) -> Self {
        self.perspective_origin = Some([fx, fy]);
        self
    }

    /// `backface-visibility` inicial del nodo (`Visible` por defecto).
    ///
    /// Se aplica al montar con [`WidgetTree::set_backface_visibility`]. Con
    /// [`BackfaceVisibility::Hidden`] la cara trasera no se pinta ni recibe
    /// clics cuando la homografía invierte la orientación.
    pub fn backface_visibility(mut self, visibility: BackfaceVisibility) -> Self {
        self.backface_visibility = Some(visibility);
        self
    }

    /// Define cómo se componen los descendientes 3D.
    pub fn transform_style(mut self, style: TransformStyle) -> Self {
        self.transform_style = Some(style);
        self
    }

    /// Atajo para [`TransformStyle::Preserve3d`].
    pub fn preserve_3d(self) -> Self {
        self.transform_style(TransformStyle::Preserve3d)
    }

    /// Trayectoria `offset-path` inicial (px relativos al origen de layout del
    /// padre), fase 9.
    ///
    /// Se aplica al montar con [`WidgetTree::set_offset_path`] antes de la
    /// transición; solo afecta paint/escena y hit-test, no el layout. El motor
    /// no interpola caminos: cambiarlo es discreto.
    pub fn offset_path(mut self, path: OffsetPath) -> Self {
        self.offset_path = Some(path);
        self
    }

    /// `offset-distance` inicial como fracción `0..=1` del camino (fase 9).
    ///
    /// Se aplica al montar con [`WidgetTree::set_offset_distance`] antes de la
    /// transición; el motor recorta a `0..=1` y sanea los no finitos.
    pub fn offset_distance(mut self, fraction: f32) -> Self {
        self.offset_distance = Some(fraction);
        self
    }

    /// `offset-position` inicial en px relativos al origen del PADRE (fase 9).
    ///
    /// Es el origen de un `OffsetPath::ray`; sin llamar a este método el rayo
    /// nace en el ancla del nodo en su posición de layout (`normal`). Se aplica
    /// al montar con [`WidgetTree::set_offset_position`].
    pub fn offset_position(mut self, x: f32, y: f32) -> Self {
        self.offset_position = Some([x, y]);
        self
    }

    /// `offset-rotate` inicial (fase 9): [`OffsetRotate::Auto`] sigue la
    /// tangente; `Fixed`/`AutoPlus` la fijan o la desfasan en grados.
    ///
    /// Se aplica al montar con [`WidgetTree::set_offset_rotate`].
    pub fn offset_rotate(mut self, rotate: OffsetRotate) -> Self {
        self.offset_rotate = Some(rotate);
        self
    }

    /// `offset-anchor` inicial como fracción de la caja (fase 9).
    ///
    /// Se aplica al montar con [`WidgetTree::set_offset_anchor`]; el default
    /// del motor es el `transform-origin` del nodo.
    pub fn offset_anchor(mut self, fx: f32, fy: f32) -> Self {
        self.offset_anchor = Some([fx, fy]);
        self
    }

    /// `view-transition-name` inicial del nodo (fase 9b).
    ///
    /// Se aplica al montar con [`WidgetTree::set_view_transition_name`]. El
    /// nombre solo lo consumen las capturas de
    /// [`WidgetTree::start_view_transition`]: no participa del layout, del paint
    /// normal ni del hit-test. El motor exige nombres ÚNICOS (un duplicado se
    /// ignora) y trata la cadena vacía como `None`.
    pub fn view_transition_name(mut self, name: impl Into<String>) -> Self {
        self.view_transition_name = Some(name.into());
        self
    }

    /// Origen de la transformación inicial como fracción de la caja.
    ///
    /// Se aplica al montar con [`WidgetTree::set_transform_origin`]; el default
    /// del motor es el centro `[0.5, 0.5]`.
    pub fn transform_origin(mut self, fx: f32, fy: f32) -> Self {
        self.transform_origin = Some([fx, fy]);
        self
    }

    /// Skew visual inicial en grados (`transform: skew(x, y)`).
    ///
    /// Se aplica al montar con [`WidgetTree::set_skew`] antes de la transición;
    /// no participa del layout. `[0.0, 0.0]` es identidad.
    pub fn skew(mut self, x: f32, y: f32) -> Self {
        self.skew = Some([x, y]);
        self
    }

    /// `scroll-snap-type` inicial del nodo como scroller (fase 6).
    ///
    /// Se aplica al montar con [`WidgetTree::set_scroll_snap_type`]. No mueve el
    /// offset por sí mismo: el snap ocurre al terminar una interacción.
    pub fn scroll_snap_type(mut self, snap_type: ScrollSnapType) -> Self {
        self.scroll_snap_type = Some(snap_type);
        self
    }

    /// `scroll-padding` inicial del scroller en px `[top, right, bottom, left]`.
    ///
    /// Inseta el snapport; los negativos se sanean a `0` en el motor.
    pub fn scroll_padding(mut self, padding: [f32; 4]) -> Self {
        self.scroll_padding = Some(padding);
        self
    }

    /// `scroll-snap-align` inicial del hijo como `[x, y]` (fase 6).
    ///
    /// Solo los ejes distintos de [`ScrollSnapAlign::None`] generan puntos de
    /// snap. Se aplica al montar con [`WidgetTree::set_scroll_snap_align`].
    pub fn scroll_snap_align(mut self, x: ScrollSnapAlign, y: ScrollSnapAlign) -> Self {
        self.scroll_snap_align = Some([x, y]);
        self
    }

    /// `scroll-snap-stop` inicial del hijo (fase 6).
    ///
    /// [`ScrollSnapStop::Always`] impide que un fling salte este punto.
    pub fn scroll_snap_stop(mut self, stop: ScrollSnapStop) -> Self {
        self.scroll_snap_stop = Some(stop);
        self
    }

    /// Lista `box-shadow` inicial en orden CSS (la primera se pinta arriba).
    ///
    /// Se aplica al montar con [`WidgetTree::set_box_shadows`] antes de la
    /// transición declarada. Solo cambia el paint: no altera layout ni el
    /// hit-test.
    pub fn box_shadow(mut self, shadows: Vec<BoxShadow>) -> Self {
        self.box_shadows = Some(shadows);
        self
    }

    /// Atajo de una sola sombra: equivale a [`Self::box_shadow`] con un `Vec`.
    pub fn shadow(mut self, shadow: BoxShadow) -> Self {
        self.box_shadows = Some(vec![shadow]);
        self
    }

    /// Lista de filtros CSS inicial en orden (`filter`), fase 7.
    ///
    /// Se aplica al montar con [`WidgetTree::set_filters`] antes de la
    /// transición. Una lista no vacía fuerza una capa de composición.
    pub fn filter(mut self, filters: Vec<FilterFn>) -> Self {
        self.filters = Some(filters);
        self
    }

    /// Forma `clip-path` inicial (coordenadas de la caja de borde), fase 7.
    ///
    /// Se aplica al montar con [`WidgetTree::set_clip_path`] antes de la
    /// transición. Recorta paint y hit-test del nodo y de su subárbol.
    pub fn clip_path(mut self, clip_path: ClipPath) -> Self {
        self.clip_path = Some(clip_path);
        self
    }

    /// Reemplaza el [`Style`] ENTERO (incluido `border` y `overflow`) y
    /// resetea `scroll` a `None`.
    ///
    /// El `border_color` normalizado NO se toca: si venías de
    /// [`Self::border`]/[`Self::border_color`], ese color sigue vigente hasta
    /// que lo cambies. Tras `style(s)`, manda `s.overflow`. Un
    /// `scroll_policy(..)` posterior lo sobrescribe al montar (la
    /// [`ScrollPolicy`] explícita tiene precedencia). `scroll_x`/`scroll_y`
    /// posteriores, si NO hay política explícita, escriben el eje pedido
    /// directamente en `s.overflow` y conservan el otro eje (ver la
    /// precedencia documentada en esos métodos).
    pub fn style(mut self, style: Style) -> Self {
        self.props.style = style;
        self.props.scroll = None;
        self
    }

    /// Aplica `mode` a UN eje conservando el otro.
    ///
    /// Con política explícita (`props.scroll`), actualiza esa política. Sin
    /// ella, escribe `Style.overflow` del eje pedido: `Auto` →
    /// `Overflow::Scroll`; `Disabled` conserva el overflow actual si NO era
    /// `Scroll` (un `Hidden`/`Visible` explícito no se degrada) y, si era
    /// `Scroll`, usa lo que `ScrollPolicy::to_overflow` asignaría a un eje
    /// deshabilitado (`Hidden` si el otro eje es `Scroll`, `Visible` si no).
    fn set_axis_scroll(&mut self, horizontal: bool, mode: ScrollMode) {
        if let Some(mut policy) = self.props.scroll {
            if horizontal {
                policy.horizontal = mode;
            } else {
                policy.vertical = mode;
            }
            self.props.scroll = Some(policy);
            return;
        }

        let overflow = &mut self.props.style.overflow;
        let current = if horizontal { overflow.x } else { overflow.y };
        let other = if horizontal { overflow.y } else { overflow.x };
        let next = match mode {
            ScrollMode::Auto => Overflow::Scroll,
            ScrollMode::Disabled => {
                if current == Overflow::Scroll {
                    if other == Overflow::Scroll {
                        Overflow::Hidden
                    } else {
                        Overflow::Visible
                    }
                } else {
                    current
                }
            }
        };
        if horizontal {
            overflow.x = next;
        } else {
            overflow.y = next;
        }
    }

    /// Política de scroll por eje (sobrescribe `Style.overflow` al montar).
    ///
    /// Es la vía EXPLÍCITA de [`ScrollPolicy`] y tiene precedencia sobre
    /// `Style.overflow`: al montar, `set_scroll_policy` reescribe ambos ejes
    /// con `ScrollPolicy::to_overflow`. Para tocar un solo eje conservando el
    /// overflow actual del otro, usá [`Self::scroll_x`]/[`Self::scroll_y`] sin
    /// política previa.
    pub fn scroll_policy(mut self, policy: ScrollPolicy) -> Self {
        self.props.scroll = Some(policy);
        self
    }

    /// Modo de scroll del eje X; conserva el eje Y.
    ///
    /// Precedencia: si ya hay una [`ScrollPolicy`] explícita
    /// (`scroll_policy`/`scroll_x`/`scroll_y` previo) actualiza su componente
    /// horizontal y el montaje la aplica con `set_scroll_policy`. Si no,
    /// escribe `Style.overflow.x` directamente: `Auto` → `Overflow::Scroll`;
    /// `Disabled` conserva el valor actual si no era `Scroll` (p. ej. un
    /// `Hidden` explícito NO se convierte en `Visible`) y, si era `Scroll`,
    /// usa `Hidden` cuando el eje Y es `Scroll` o `Visible` en caso contrario.
    pub fn scroll_x(mut self, mode: ScrollMode) -> Self {
        self.set_axis_scroll(true, mode);
        self
    }

    /// Modo de scroll del eje Y; conserva el eje X.
    ///
    /// Precedencia: si ya hay una [`ScrollPolicy`] explícita
    /// (`scroll_policy`/`scroll_x`/`scroll_y` previo) actualiza su componente
    /// vertical y el montaje la aplica con `set_scroll_policy`. Si no, escribe
    /// `Style.overflow.y` directamente: `Auto` → `Overflow::Scroll`;
    /// `Disabled` conserva el valor actual si no era `Scroll` (p. ej. un
    /// `Hidden` explícito NO se convierte en `Visible`) y, si era `Scroll`,
    /// usa `Hidden` cuando el eje X es `Scroll` o `Visible` en caso contrario.
    pub fn scroll_y(mut self, mode: ScrollMode) -> Self {
        self.set_axis_scroll(false, mode);
        self
    }

    /// Indicador de scroll nativo (se aplica post-montaje en la terminal).
    pub fn scroll_indicator(mut self, enabled: bool) -> Self {
        self.scroll_indicator = Some(enabled);
        self
    }

    /// Comportamiento de los scrolls PROGRAMÁTICOS del nodo al montar
    /// (`scroll-behavior` de CSS, fase 4).
    ///
    /// Solo se aplica si el contenedor ya es scrolleable en el momento del
    /// montaje (algún eje con `Overflow::Scroll`/`ScrollPolicy`); en un nodo no
    /// desplazable se ignora y queda el [`ScrollBehavior::Auto`] por defecto.
    /// [`ScrollBehavior::Smooth`] hace que `scroll_to`/`scroll_by` sin behavior
    /// explícito interpolen el offset.
    pub fn scroll_behavior(mut self, behavior: ScrollBehavior) -> Self {
        self.scroll_behavior = Some(behavior);
        self
    }

    /// Contribución al overflow scrolleable de los ancestros.
    pub fn overflow_contribution(mut self, value: OverflowContribution) -> Self {
        self.overflow_contribution = Some(value);
        self
    }

    /// Hijos ya montados, en orden, como ids CRUDOS.
    ///
    /// ⚠️ Los [`WidgetId`] pertenecen a un árbol concreto: una config con ids
    /// NO es reutilizable entre árboles distintos (limitación 2D.0). Dejá los
    /// ids fuera de las configs que pienses clonar entre árboles.
    ///
    /// Esta vía es LOCAL y NO DETECTABLE (§5.8): al montar solo se comprueba
    /// que el id exista en el árbol destino, no de qué árbol nació. Un id de
    /// otro árbol con el mismo slot enlaza el homólogo local. Para validación
    /// previa con identidad usá [`Self::children_handles`]. Llamarla descarta
    /// los `TreeId` que hubiera guardado `children_handles` (gana el último
    /// setter).
    pub fn children_ids(mut self, children: Vec<WidgetId>) -> Self {
        self.props.children = children;
        self.handle_children.clear();
        self
    }

    /// Hijos ya montados con identidad de árbol, en orden.
    ///
    /// Copia de cada handle su [`WidgetId`] y su [`TreeId`]; no retiene los
    /// handles. Al montar se validan TODOS los hijos antes de crear el
    /// contenedor y antes de `set_children`: deben ser de este árbol y seguir
    /// vivos. Si uno falla no se crea nada ni se re-parenta ningún hijo.
    ///
    /// Reemplaza la lista de [`Self::children_ids`] (gana el último setter) y
    /// es aceptable mezclar handles de distinto tipo mediante `&dyn`:
    ///
    /// ```
    /// use engine::taffy::Style;
    /// use engine::tree::{Paint, WidgetTree};
    /// use ui::{Scope, UiContext};
    ///
    /// let mut tree = WidgetTree::new();
    /// let root = tree.create_widget(None, Style::default(), Paint::None);
    /// let scope = Scope::new();
    /// let mut cx = UiContext::new(&mut tree, &scope, root).unwrap();
    /// let a = cx.mount_text("a", Style::default(), Paint::None);
    /// let b = cx.mount_text("b", Style::default(), Paint::None);
    /// let page = cx.column().children_handles(&[&a, &b]).mount();
    /// assert_eq!(tree.children(page.id()), &[a.id(), b.id()]);
    /// ```
    pub fn children_handles(mut self, children: &[&dyn TreeHandle]) -> Self {
        let handles: Vec<(WidgetId, TreeId)> = children
            .iter()
            .map(|handle| (handle.widget_id(), handle.tree_id()))
            .collect();
        self.props.children = handles.iter().map(|(id, _)| *id).collect();
        self.handle_children = handles;
        self
    }
}

impl Default for ContainerConfig {
    fn default() -> Self {
        Self::new()
    }
}

/// Registro arbitrario de un listener diferido (evita `type_complexity`).
pub(crate) type CustomListener = Box<dyn FnOnce(&mut WidgetTree, WidgetId) -> ListenerId>;

/// Listener pendiente de registrar DESPUÉS de montar el nodo.
///
/// Se acumulan en el orden de registro; un `Vec` vacío no asigna.
pub(crate) enum PendingListener {
    /// Click en fase Observer (`UiContext::listen_click`).
    Click(ClickHandler),
    /// Registro arbitrario (`UiContext::listen`).
    Custom(CustomListener),
}

/// Registra los listeners pendientes EN ORDEN sobre un nodo ya montado.
///
/// Si un registro devuelve `None` (scope desmontado en carrera) se corta y no
/// se registra nada más: fallo POST-prevalidación, sin rollback.
pub(crate) fn register_listeners(
    ui: &mut UiContext<'_>,
    id: WidgetId,
    listeners: Vec<PendingListener>,
) {
    for pending in listeners {
        let registered = match pending {
            PendingListener::Click(handler) => ui.listen_click(id, handler),
            PendingListener::Custom(register) => ui.listen(id, register),
        };
        if registered.is_none() {
            break;
        }
    }
}

/// Builder de un contenedor ligado a un [`UiContext`].
///
/// Acumula una [`ContainerConfig`] y listeners sin tocar el árbol. NADA se
/// monta hasta una terminal (`mount`, `try_mount`, `children`,
/// `children_with`). El montaje es una sola operación: prevalece la
/// prevalidación de [`UiContext::try_mount_container`] (si falla, NO se crea
/// nodo ni se registra listener) y, tras montar, se aplican borde/indicador/
/// overflow y se registran los listeners EN ORDEN, sin `compute_layout`.
///
/// # Rollback
///
/// No hay rollback transaccional: si el scope se desmonta DESPUÉS de la
/// prevalidación (carrera dentro de la misma llamada), el contenedor ya fue
/// limpiado por la política de 2A y se dejan de registrar listeners. Ese fallo
/// es POST-prevalidación y no revive el nodo.
///
/// # Ejemplo
///
/// ```
/// use engine::taffy::Style;
/// use engine::tree::{Paint, WidgetTree};
/// use ui::{Scope, UiContext};
///
/// let mut tree = WidgetTree::new();
/// let root = tree.create_widget(None, Style::default(), Paint::None);
/// let scope = Scope::new();
/// let mut cx = UiContext::new(&mut tree, &scope, root).unwrap();
/// let page = cx.column().padding(8.0).children(|ui| {
///     ui.row().gap(4.0).children(|ui| {
///         ui.mount_text("izq", Style::default(), Paint::None);
///         ui.mount_text("der", Style::default(), Paint::None);
///     });
///     ui.mount_text("pie", Style::default(), Paint::None);
/// });
/// drop(cx);
/// assert!(page.alive(&tree));
/// ```
///
/// Un builder consumido no se puede montar dos veces:
///
/// ```compile_fail
/// use engine::taffy::Style;
/// use engine::tree::{Paint, WidgetTree};
/// use ui::{Scope, UiContext};
///
/// let mut tree = WidgetTree::new();
/// let root = tree.create_widget(None, Style::default(), Paint::None);
/// let scope = Scope::new();
/// let mut cx = UiContext::new(&mut tree, &scope, root).unwrap();
/// let builder = cx.container();
/// let _ = builder.mount();
/// let _ = builder.mount();
/// ```
///
/// Mientras el builder vive, `ui` queda prestado exclusivamente:
///
/// ```compile_fail,E0499
/// use engine::taffy::Style;
/// use engine::tree::{Paint, WidgetTree};
/// use ui::{Scope, UiContext};
///
/// let mut tree = WidgetTree::new();
/// let root = tree.create_widget(None, Style::default(), Paint::None);
/// let scope = Scope::new();
/// let mut cx = UiContext::new(&mut tree, &scope, root).unwrap();
/// let builder = cx.container();
/// cx.mount_text("x", Style::default(), Paint::None);
/// let _ = builder.mount();
/// ```
///
/// Un `on_click` no puede capturar el contexto (ni por préstamo ni por
/// movimiento: el handler es `'static`):
///
/// ```compile_fail
/// use engine::taffy::Style;
/// use engine::tree::{Paint, WidgetTree};
/// use ui::{Scope, UiContext};
///
/// let mut tree = WidgetTree::new();
/// let root = tree.create_widget(None, Style::default(), Paint::None);
/// let scope = Scope::new();
/// let mut cx = UiContext::new(&mut tree, &scope, root).unwrap();
/// let builder = cx.container().on_click(Box::new(move |_, _| {
///     let _ = cx.parent();
/// }));
/// ```
#[must_use = "un builder no monta nada hasta llamar mount/try_mount/children/children_with"]
pub struct ContainerBuilder<'ui, 't> {
    ui: &'ui mut UiContext<'t>,
    config: ContainerConfig,
    listeners: Vec<PendingListener>,
    pinch: Option<engine::PinchHandler>,
    double_tap: Option<engine::DoubleTapHandler>,
    touch_drag: Option<engine::DragHandler>,
}

impl<'t> UiContext<'t> {
    /// Builder de contenedor con los defaults de [`ContainerConfig::new`].
    pub fn container(&mut self) -> ContainerBuilder<'_, 't> {
        ContainerBuilder::new(self, ContainerConfig::new())
    }

    /// Builder de contenedor en columna ([`ContainerConfig::column`]).
    pub fn column(&mut self) -> ContainerBuilder<'_, 't> {
        ContainerBuilder::new(self, ContainerConfig::column())
    }

    /// Builder de contenedor en fila ([`ContainerConfig::row`]).
    pub fn row(&mut self) -> ContainerBuilder<'_, 't> {
        ContainerBuilder::new(self, ContainerConfig::row())
    }
}

impl<'ui, 't> ContainerBuilder<'ui, 't> {
    fn new(ui: &'ui mut UiContext<'t>, config: ContainerConfig) -> Self {
        Self {
            ui,
            config,
            listeners: Vec::new(),
            pinch: None,
            double_tap: None,
            touch_drag: None,
        }
    }

    /// `style_mut` que consume la macro de layout.
    fn style_mut(&mut self) -> &mut Style {
        self.config.style_mut()
    }

    impl_layout_methods!();

    /// Reemplaza la [`ContainerConfig`] acumulada.
    ///
    /// Conserva los listeners ya acumulados y los handlers de gesto.
    pub fn config(mut self, config: ContainerConfig) -> Self {
        self.config = config;
        self
    }

    /// Fondo sólido; delega en [`ContainerConfig::background`].
    pub fn background(mut self, color: [f32; 4]) -> Self {
        self.config = self.config.background(color);
        self
    }

    /// Reemplaza el `Paint`; delega en [`ContainerConfig::paint`].
    pub fn paint(mut self, paint: Paint) -> Self {
        self.config = self.config.paint(paint);
        self
    }

    /// Atajo de textura; delega en [`ContainerConfig::texture`].
    pub fn texture(mut self, handle: TextureId) -> Self {
        self.config = self.config.texture(handle);
        self
    }

    /// Atajo de canvas; delega en [`ContainerConfig::canvas`].
    pub fn canvas(mut self, handle: CanvasHandle) -> Self {
        self.config = self.config.canvas(handle);
        self
    }

    /// Radio de esquinas; delega en [`ContainerConfig::radius`].
    pub fn radius(mut self, value: f32) -> Self {
        self.config = self.config.radius(value);
        self
    }

    /// Borde uniforme; delega en [`ContainerConfig::border`].
    pub fn border(mut self, width: f32, color: [f32; 4]) -> Self {
        self.config = self.config.border(width, color);
        self
    }

    /// Solo grosor del borde; delega en [`ContainerConfig::border_width`].
    pub fn border_width(mut self, width: f32) -> Self {
        self.config = self.config.border_width(width);
        self
    }

    /// Solo color del borde; delega en [`ContainerConfig::border_color`].
    pub fn border_color(mut self, color: [f32; 4]) -> Self {
        self.config = self.config.border_color(color);
        self
    }

    /// Transición implícita al montar; delega en
    /// [`ContainerConfig::transition`].
    pub fn transition(mut self, transition: Transition) -> Self {
        self.config = self.config.transition(transition);
        self
    }

    /// Opacidad de grupo inicial; delega en [`ContainerConfig::opacity`].
    pub fn opacity(mut self, value: f32) -> Self {
        self.config = self.config.opacity(value);
        self
    }

    /// Traslación visual inicial; delega en [`ContainerConfig::translate`].
    pub fn translate(mut self, x: f32, y: f32) -> Self {
        self.config = self.config.translate(x, y);
        self
    }

    /// Escala visual uniforme inicial; delega en [`ContainerConfig::scale`].
    pub fn scale(mut self, value: f32) -> Self {
        self.config = self.config.scale(value);
        self
    }

    /// Escala visual no uniforme inicial; delega en
    /// [`ContainerConfig::scale_xy`].
    pub fn scale_xy(mut self, sx: f32, sy: f32) -> Self {
        self.config = self.config.scale_xy(sx, sy);
        self
    }

    /// Rotación visual inicial; delega en [`ContainerConfig::rotate`].
    pub fn rotate(mut self, degrees: f32) -> Self {
        self.config = self.config.rotate(degrees);
        self
    }

    /// Rotación 3D inicial en X, en grados; delega en
    /// [`ContainerConfig::rotate_x`].
    pub fn rotate_x(mut self, degrees: f32) -> Self {
        self.config = self.config.rotate_x(degrees);
        self
    }

    /// Rotación 3D inicial en Y, en grados; delega en
    /// [`ContainerConfig::rotate_y`].
    pub fn rotate_y(mut self, degrees: f32) -> Self {
        self.config = self.config.rotate_y(degrees);
        self
    }

    /// Traslación 3D inicial en Z, en px lógicos; delega en
    /// [`ContainerConfig::translate_z`].
    pub fn translate_z(mut self, px: f32) -> Self {
        self.config = self.config.translate_z(px);
        self
    }

    /// `perspective` inicial como contenedor; delega en
    /// [`ContainerConfig::perspective`].
    pub fn perspective(mut self, px: f32) -> Self {
        self.config = self.config.perspective(px);
        self
    }

    /// Origen de `perspective` inicial; delega en
    /// [`ContainerConfig::perspective_origin`].
    pub fn perspective_origin(mut self, fx: f32, fy: f32) -> Self {
        self.config = self.config.perspective_origin(fx, fy);
        self
    }

    /// `backface-visibility` inicial; delega en
    /// [`ContainerConfig::backface_visibility`].
    pub fn backface_visibility(mut self, visibility: BackfaceVisibility) -> Self {
        self.config = self.config.backface_visibility(visibility);
        self
    }

    /// Define cómo se componen los descendientes 3D.
    pub fn transform_style(mut self, style: TransformStyle) -> Self {
        self.config = self.config.transform_style(style);
        self
    }

    /// Atajo para [`TransformStyle::Preserve3d`].
    pub fn preserve_3d(self) -> Self {
        self.transform_style(TransformStyle::Preserve3d)
    }

    /// Trayectoria inicial; delega en [`ContainerConfig::offset_path`].
    pub fn offset_path(mut self, path: OffsetPath) -> Self {
        self.config = self.config.offset_path(path);
        self
    }

    /// `offset-distance` inicial; delega en
    /// [`ContainerConfig::offset_distance`].
    pub fn offset_distance(mut self, fraction: f32) -> Self {
        self.config = self.config.offset_distance(fraction);
        self
    }

    /// `offset-position` inicial; delega en
    /// [`ContainerConfig::offset_position`].
    pub fn offset_position(mut self, x: f32, y: f32) -> Self {
        self.config = self.config.offset_position(x, y);
        self
    }

    /// `offset-rotate` inicial; delega en [`ContainerConfig::offset_rotate`].
    pub fn offset_rotate(mut self, rotate: OffsetRotate) -> Self {
        self.config = self.config.offset_rotate(rotate);
        self
    }

    /// `offset-anchor` inicial; delega en [`ContainerConfig::offset_anchor`].
    pub fn offset_anchor(mut self, fx: f32, fy: f32) -> Self {
        self.config = self.config.offset_anchor(fx, fy);
        self
    }

    /// `view-transition-name` inicial; delega en
    /// [`ContainerConfig::view_transition_name`].
    pub fn view_transition_name(mut self, name: impl Into<String>) -> Self {
        self.config = self.config.view_transition_name(name);
        self
    }

    /// Origen de transformación inicial; delega en
    /// [`ContainerConfig::transform_origin`].
    pub fn transform_origin(mut self, fx: f32, fy: f32) -> Self {
        self.config = self.config.transform_origin(fx, fy);
        self
    }

    /// Skew visual inicial; delega en [`ContainerConfig::skew`].
    pub fn skew(mut self, x: f32, y: f32) -> Self {
        self.config = self.config.skew(x, y);
        self
    }

    /// `scroll-snap-type` inicial; delega en
    /// [`ContainerConfig::scroll_snap_type`].
    pub fn scroll_snap_type(mut self, snap_type: ScrollSnapType) -> Self {
        self.config = self.config.scroll_snap_type(snap_type);
        self
    }

    /// `scroll-padding` inicial; delega en
    /// [`ContainerConfig::scroll_padding`].
    pub fn scroll_padding(mut self, padding: [f32; 4]) -> Self {
        self.config = self.config.scroll_padding(padding);
        self
    }

    /// `scroll-snap-align` inicial por eje; delega en
    /// [`ContainerConfig::scroll_snap_align`].
    pub fn scroll_snap_align(mut self, x: ScrollSnapAlign, y: ScrollSnapAlign) -> Self {
        self.config = self.config.scroll_snap_align(x, y);
        self
    }

    /// `scroll-snap-stop` inicial; delega en
    /// [`ContainerConfig::scroll_snap_stop`].
    pub fn scroll_snap_stop(mut self, stop: ScrollSnapStop) -> Self {
        self.config = self.config.scroll_snap_stop(stop);
        self
    }

    /// Lista `box-shadow` inicial; delega en [`ContainerConfig::box_shadow`].
    pub fn box_shadow(mut self, shadows: Vec<BoxShadow>) -> Self {
        self.config = self.config.box_shadow(shadows);
        self
    }

    /// Una sola sombra inicial; delega en [`ContainerConfig::shadow`].
    pub fn shadow(mut self, shadow: BoxShadow) -> Self {
        self.config = self.config.shadow(shadow);
        self
    }

    /// Lista de filtros inicial; delega en [`ContainerConfig::filter`].
    pub fn filter(mut self, filters: Vec<FilterFn>) -> Self {
        self.config = self.config.filter(filters);
        self
    }

    /// Forma de recorte inicial; delega en [`ContainerConfig::clip_path`].
    pub fn clip_path(mut self, clip_path: ClipPath) -> Self {
        self.config = self.config.clip_path(clip_path);
        self
    }

    /// Reemplaza el [`Style`] entero; delega en [`ContainerConfig::style`].
    pub fn style(mut self, style: Style) -> Self {
        self.config = self.config.style(style);
        self
    }

    /// Política de scroll; delega en [`ContainerConfig::scroll_policy`].
    pub fn scroll_policy(mut self, policy: ScrollPolicy) -> Self {
        self.config = self.config.scroll_policy(policy);
        self
    }

    /// Modo de scroll X; delega en [`ContainerConfig::scroll_x`].
    pub fn scroll_x(mut self, mode: ScrollMode) -> Self {
        self.config = self.config.scroll_x(mode);
        self
    }

    /// Modo de scroll Y; delega en [`ContainerConfig::scroll_y`].
    pub fn scroll_y(mut self, mode: ScrollMode) -> Self {
        self.config = self.config.scroll_y(mode);
        self
    }

    /// Indicador de scroll nativo; delega en
    /// [`ContainerConfig::scroll_indicator`].
    pub fn scroll_indicator(mut self, enabled: bool) -> Self {
        self.config = self.config.scroll_indicator(enabled);
        self
    }

    /// Comportamiento de scroll programático al montar; delega en
    /// [`ContainerConfig::scroll_behavior`].
    pub fn scroll_behavior(mut self, behavior: ScrollBehavior) -> Self {
        self.config = self.config.scroll_behavior(behavior);
        self
    }

    /// Contribución al overflow; delega en
    /// [`ContainerConfig::overflow_contribution`].
    pub fn overflow_contribution(mut self, value: OverflowContribution) -> Self {
        self.config = self.config.overflow_contribution(value);
        self
    }

    /// Hijos ya montados como ids CRUDOS; delega en
    /// [`ContainerConfig::children_ids`].
    ///
    /// ⚠️ Los [`WidgetId`] pertenecen a un árbol concreto y esta vía no los
    /// valida (limitación local, §5.8). Para identidad usá
    /// [`Self::children_handles`].
    pub fn children_ids(mut self, children: Vec<WidgetId>) -> Self {
        self.config = self.config.children_ids(children);
        self
    }

    /// Hijos ya montados con identidad de árbol; delega en
    /// [`ContainerConfig::children_handles`].
    pub fn children_handles(mut self, children: &[&dyn TreeHandle]) -> Self {
        self.config = self.config.children_handles(children);
        self
    }

    /// Acumula un handler de click (fase Observer), en orden de registro.
    pub fn on_click(mut self, handler: ClickHandler) -> Self {
        self.listeners.push(PendingListener::Click(handler));
        self
    }

    /// Acumula un registro de listener arbitrario, en orden de registro.
    pub fn listen(
        mut self,
        register: impl FnOnce(&mut WidgetTree, WidgetId) -> ListenerId + 'static,
    ) -> Self {
        self.listeners
            .push(PendingListener::Custom(Box::new(register)));
        self
    }

    /// Maneja un gesto de magnificación de dos puntos sobre este contenedor.
    ///
    /// `PinchInfo::scale_delta` es multiplicativo: un valor mayor que `1.0`
    /// acerca y uno entre `0.0` y `1.0` aleja. Android lo deriva de dos
    /// contactos táctiles; macOS usa el gesto nativo de winit.
    pub fn on_pinch(mut self, handler: engine::PinchHandler) -> Self {
        self.pinch = Some(handler);
        self
    }

    /// Maneja el doble tap confirmado en este contenedor y sus descendientes.
    ///
    /// Se activa con dos taps táctiles cercanos y, en macOS, con
    /// `DoubleTapGesture` (smart magnification del trackpad). No equivale al
    /// doble click del ratón.
    pub fn on_double_tap(mut self, handler: engine::DoubleTapHandler) -> Self {
        self.double_tap = Some(handler);
        self
    }

    /// Captura drag táctil opt-in en este contenedor y sus descendientes.
    ///
    /// Un gesto capturado no se transforma en scroll, click ni pinch. Usalo en
    /// una zona de agarre de una hoja modal, no sobre una lista que debe seguir
    /// scrolleando.
    pub fn on_touch_drag(mut self, handler: engine::DragHandler) -> Self {
        self.touch_drag = Some(handler);
        self
    }

    /// Implementación ÚNICA de montaje con error tipado de hijos.
    ///
    /// Orden: (a) estado del contexto, (b) TODOS los handles de
    /// `children_handles` (identidad y liveness), (c) prevalidación + montaje
    /// atómico de 2A. Los pasos (a) y (b) no crean nodos ni registran nada; un
    /// fallo en (b) tampoco llama a `set_children`, así que ningún hijo válido
    /// se re-parenta.
    ///
    /// En error devuelve también el contexto para que las terminales puedan
    /// fabricar un handle muerto sin volver a tocar el árbol.
    fn build_checked(
        self,
    ) -> Result<
        (&'ui mut UiContext<'t>, ContainerHandle),
        (&'ui mut UiContext<'t>, ContainerMountError),
    > {
        let Self {
            ui,
            config,
            listeners,
            pinch,
            double_tap,
            touch_drag,
        } = self;

        // (a) Estado del contexto, sin crear nada.
        if let Err(error) = ui.validate() {
            return Err((ui, ContainerMountError::Context(error)));
        }

        // (b) Identidad de TODOS los handles ANTES de crear el contenedor.
        if let Err(error) = validate_handle_children(ui.tree(), config.handle_children()) {
            return Err((ui, error));
        }

        let parts = config.into_parts();

        // (c) Prevalidación + montaje atómico de 2A: si falla, NO se toca el
        // árbol y no se registra ningún listener.
        let handle = match ui.try_mount_container(parts.props) {
            Ok(handle) => handle,
            Err(error) => return Err((ui, ContainerMountError::Context(error))),
        };
        let id = handle.id();

        // (d) Post-montaje, SIN compute_layout y antes de cualquier closure de
        // hijos.
        if let Some(color) = parts.border_color {
            ui.tree_mut().set_border_color(id, color);
        }
        if let Some(enabled) = parts.scroll_indicator {
            ui.tree_mut().set_scroll_indicator(id, enabled);
        }
        if let Some(value) = parts.overflow_contribution {
            ui.tree_mut().set_overflow_contribution(id, value);
        }
        if let Some(behavior) = parts.scroll_behavior
            && ui.tree().scrollable(id)
        {
            ui.tree_mut().set_scroll_behavior(id, behavior);
        }
        // Valores visuales de la fase 3a: primero se fijan los iniciales.
        if let Some(value) = parts.opacity {
            ui.tree_mut().set_opacity(id, value);
        }
        if let Some(value) = parts.translate {
            ui.tree_mut().set_translate(id, value);
        }
        if let Some(value) = parts.scale {
            ui.tree_mut().set_scale(id, value);
        }
        if let Some(value) = parts.rotate {
            ui.tree_mut().set_rotate(id, value);
        }
        if let Some(value) = parts.transform_origin {
            ui.tree_mut().set_transform_origin(id, value);
        }
        if let Some(value) = parts.skew {
            ui.tree_mut().set_skew(id, value);
        }
        // Valores 3D de fase 8: el nodo puede rotarse/trasladarse en Z y, como
        // contenedor, fijar `perspective`/origen y `backface-visibility`.
        if let Some(value) = parts.rotate_x {
            ui.tree_mut().set_rotate_x(id, value);
        }
        if let Some(value) = parts.rotate_y {
            ui.tree_mut().set_rotate_y(id, value);
        }
        if let Some(value) = parts.translate_z {
            ui.tree_mut().set_translate_z(id, value);
        }
        if let Some(value) = parts.perspective {
            ui.tree_mut().set_perspective(id, Some(value));
        }
        if let Some(value) = parts.perspective_origin {
            ui.tree_mut().set_perspective_origin(id, value);
        }
        if let Some(value) = parts.backface_visibility {
            ui.tree_mut().set_backface_visibility(id, value);
        }
        if let Some(value) = parts.transform_style {
            ui.tree_mut().set_transform_style(id, value);
        }
        // Valores de fase 9: trayectoria de movimiento y su muestreo inicial.
        if let Some(path) = parts.offset_path {
            ui.tree_mut().set_offset_path(id, Some(path));
        }
        if let Some(value) = parts.offset_distance {
            ui.tree_mut().set_offset_distance(id, value);
        }
        if let Some(position) = parts.offset_position {
            ui.tree_mut().set_offset_position(id, Some(position));
        }
        if let Some(value) = parts.offset_rotate {
            ui.tree_mut().set_offset_rotate(id, value);
        }
        if let Some(anchor) = parts.offset_anchor {
            ui.tree_mut().set_offset_anchor(id, Some(anchor));
        }
        // Fase 9b: nombre de View Transition. El motor ignora duplicados y
        // trata la cadena vacía como `None`.
        if let Some(name) = parts.view_transition_name {
            ui.tree_mut().set_view_transition_name(id, Some(name));
        }
        if let Some(shadows) = parts.box_shadows {
            ui.tree_mut().set_box_shadows(id, shadows);
        }
        if let Some(filters) = parts.filters {
            ui.tree_mut().set_filters(id, filters);
        }
        if let Some(clip_path) = parts.clip_path {
            ui.tree_mut().set_clip_path(id, Some(clip_path));
        }
        if let Some(value) = parts.scroll_snap_type {
            ui.tree_mut().set_scroll_snap_type(id, value);
        }
        if let Some(value) = parts.scroll_padding {
            ui.tree_mut().set_scroll_padding(id, value);
        }
        if let Some(value) = parts.scroll_snap_align {
            ui.tree_mut().set_scroll_snap_align(id, value);
        }
        if let Some(value) = parts.scroll_snap_stop {
            ui.tree_mut().set_scroll_snap_stop(id, value);
        }
        // La transición se declara al final: los valores iniciales del montaje
        // ya están aplicados y no se animan desde defaults.
        if let Some(transition) = parts.transition {
            ui.tree_mut().set_transition(id, transition);
        }
        if let Some(handler) = pinch {
            ui.tree_mut().set_on_pinch(id, Some(handler));
        }
        if let Some(handler) = double_tap {
            ui.tree_mut().set_on_double_tap(id, handler);
        }
        if let Some(handler) = touch_drag {
            ui.tree_mut().set_on_touch_drag(id, handler);
        }

        // (e) Listeners en orden. Si el scope se desmontó entre la
        // prevalidación y el registro, `listen*` devuelve `None` y se corta:
        // no se registra nada más (fallo POST-prevalidación, sin rollback).
        register_listeners(ui, id, listeners);

        Ok((ui, handle))
    }

    /// Variante heredada de [`Self::build_checked`]: un hijo ajeno o muerto
    /// produce `debug_assert!` y se traduce al rechazo vigente
    /// ([`UiContextError::InvalidChildren`]) sin crear nodos.
    fn build(
        self,
    ) -> Result<(&'ui mut UiContext<'t>, ContainerHandle), (&'ui mut UiContext<'t>, UiContextError)>
    {
        match self.build_checked() {
            Ok(ok) => Ok(ok),
            Err((ui, ContainerMountError::Context(error))) => Err((ui, error)),
            Err((ui, ContainerMountError::ForeignTree(foreign))) => {
                debug_assert!(
                    false,
                    "contenedor con hijo de otro árbol en el índice {} ({:?} ≠ {:?})",
                    foreign.index, foreign.found, foreign.expected
                );
                Err((ui, UiContextError::InvalidChildren))
            }
            Err((ui, ContainerMountError::DeadChild { index })) => {
                debug_assert!(false, "contenedor con hijo muerto en el índice {index}");
                Err((ui, UiContextError::InvalidChildren))
            }
        }
    }

    /// Monta y devuelve el handle; un fallo produce un handle MUERTO.
    #[must_use]
    pub fn mount(self) -> ContainerHandle {
        match self.build() {
            Ok((_, handle)) => handle,
            Err((ui, _)) => dead_container(ui.tree_mut()),
        }
    }

    /// Monta y propaga el error (sin crear nodo si falla la prevalidación).
    ///
    /// Un hijo ajeno o muerto de [`Self::children_handles`] produce
    /// `debug_assert!` en debug y se reporta como
    /// [`UiContextError::InvalidChildren`]; usá [`Self::try_mount_checked`]
    /// para distinguir el caso con [`ContainerMountError`].
    pub fn try_mount(self) -> Result<ContainerHandle, UiContextError> {
        self.build()
            .map(|(_, handle)| handle)
            .map_err(|(_, error)| error)
    }

    /// Monta validando la identidad de TODOS los hijos de
    /// [`Self::children_handles`] antes de crear el contenedor.
    ///
    /// Devuelve [`ContainerMountError::ForeignTree`] si un handle es de otro
    /// árbol y [`ContainerMountError::DeadChild`] si nació en este árbol pero
    /// su nodo ya no vive. Cualquier `Err` no crea nodos ni re-parenta hijos
    /// (§5.7). Con `children_ids` crudos no hay detección adicional: aplica la
    /// prevalidación vigente de [`UiContextError`].
    pub fn try_mount_checked(self) -> Result<ContainerHandle, ContainerMountError> {
        self.build_checked()
            .map(|(_, handle)| handle)
            .map_err(|(_, error)| error)
    }

    /// Monta el contenedor y ejecuta `build` con él como padre visual.
    ///
    /// Si falla el MONTAJE devuelve un handle muerto y la closure NO corre. Si
    /// monta pero `with_parent` falla (scope desmontado/padre removido), la
    /// closure tampoco corre y se devuelve el handle ya owned por el scope.
    pub fn children<F: FnOnce(&mut UiContext<'_>)>(self, build: F) -> ContainerHandle {
        match self.build() {
            Ok((ui, handle)) => {
                // Si `with_parent` falla, la closure NO corre; el contenedor
                // queda owned por el scope (sin recursos huérfanos).
                let _ = ui.with_parent(handle.id(), build);
                handle
            }
            Err((ui, _)) => dead_container(ui.tree_mut()),
        }
    }

    /// Variante de [`Self::children`] que propaga el error de `with_parent`.
    ///
    /// Si falla el montaje, devuelve `Err` y la closure NO corre. Si monta y
    /// falla `with_parent`, el contenedor queda owned por el scope y se
    /// devuelve el error (documentado, sin rollback transaccional).
    pub fn children_with<R, F: FnOnce(&mut UiContext<'_>) -> R>(
        self,
        build: F,
    ) -> Result<(ContainerHandle, R), UiContextError> {
        match self.build() {
            Ok((ui, handle)) => {
                let value = ui.with_parent(handle.id(), build)?;
                Ok((handle, value))
            }
            Err((_, error)) => Err(error),
        }
    }
}

/// Handle muerto con el MISMO mecanismo de 2A: un scope ya desmontado hace
/// que `compose::mount_container` retorne antes de crear el nodo.
fn dead_container(tree: &mut WidgetTree) -> ContainerHandle {
    let mut dead = Scope::new();
    // Scope recién creado y vivo: `bind` no puede fallar (sin vínculo previo).
    dead.bind(tree)
        .expect("el scope del handle muerto debe poder vincularse");
    dead.dismount(tree);
    compose::mount_container(tree, &dead, None, ContainerProps::new(Style::default()))
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::panic::AssertUnwindSafe;
    use std::rc::Rc;

    use super::*;
    use crate::builders::units::{auto, percent};
    use engine::taffy::{
        Dimension, JustifyContent, LengthPercentage, LengthPercentageAuto, Overflow, Point, Rect,
        Size,
    };

    const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
    const BLUE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
    const GREEN: [f32; 4] = [0.0, 1.0, 0.0, 1.0];
    const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];

    #[test]
    fn builders_2b_container_new_defaults() {
        let config = ContainerConfig::new();
        assert_eq!(config.props().style, Style::default());
        assert_eq!(config.props().paint, Paint::None);
        assert_eq!(config.props().corner_radius, 0.0);
        assert!(config.props().border.is_none());
        assert!(config.props().children.is_empty());
        assert!(config.props().scroll.is_none());
        assert!(config.scroll_indicator.is_none());
        assert!(config.overflow_contribution.is_none());
        assert!(config.border_color.is_none());
        assert_eq!(ContainerConfig::default().props().style, Style::default());
    }

    #[test]
    fn builders_2b_container_column_and_row_direction() {
        assert_eq!(
            ContainerConfig::column().props().style.flex_direction,
            FlexDirection::Column
        );
        assert_eq!(
            ContainerConfig::row().props().style.flex_direction,
            FlexDirection::Row
        );
    }

    #[test]
    fn builders_2b_container_from_props_normalizes_border() {
        let mut props = ContainerProps::new(Style::default());
        props.border = Some(Border {
            width: 3.0,
            color: RED,
        });

        let config = ContainerConfig::from_props(props);
        assert!(config.props().border.is_none(), "props.border se limpia");
        assert_eq!(
            config.props().style.border,
            Rect {
                left: LengthPercentage::length(3.0),
                right: LengthPercentage::length(3.0),
                top: LengthPercentage::length(3.0),
                bottom: LengthPercentage::length(3.0),
            }
        );
        assert_eq!(config.border_color, Some(RED));
    }

    #[test]
    fn builders_2b_container_from_props_without_border() {
        let mut props = ContainerProps::new(Style::default());
        props.paint = Paint::Solid { color: BLUE };
        let config = ContainerConfig::from_props(props);
        assert!(config.props().border.is_none());
        assert!(config.border_color.is_none());
        assert_eq!(config.props().paint, Paint::Solid { color: BLUE });
    }

    #[test]
    fn builders_2b_container_border_sets_style_and_color_only() {
        let config = ContainerConfig::column().border(2.0, RED);
        assert_eq!(
            config.props().style.border,
            Rect {
                left: LengthPercentage::length(2.0),
                right: LengthPercentage::length(2.0),
                top: LengthPercentage::length(2.0),
                bottom: LengthPercentage::length(2.0),
            }
        );
        assert_eq!(config.border_color, Some(RED));
        assert!(
            config.props().border.is_none(),
            "border() no duplica el grosor en props.border"
        );
    }

    #[test]
    fn builders_2b_container_border_width_and_color_separate() {
        let config = ContainerConfig::new().border_width(4.0).border_color(BLUE);
        assert_eq!(
            config.props().style.border.left,
            LengthPercentage::length(4.0)
        );
        assert_eq!(
            config.props().style.border.top,
            LengthPercentage::length(4.0)
        );
        assert_eq!(config.border_color, Some(BLUE));

        let config = ContainerConfig::new().border_color(BLUE).border_width(1.0);
        assert_eq!(
            config.props().style.border.right,
            LengthPercentage::length(1.0)
        );
        assert_eq!(
            config.border_color,
            Some(BLUE),
            "border_width conserva color"
        );
    }

    #[test]
    fn builders_2b_container_style_wins_over_border_but_keeps_color() {
        let replacement = Style {
            border: Rect {
                left: LengthPercentage::length(9.0),
                right: LengthPercentage::length(9.0),
                top: LengthPercentage::length(9.0),
                bottom: LengthPercentage::length(9.0),
            },
            ..Style::default()
        };
        let config = ContainerConfig::new()
            .border(2.0, RED)
            .style(replacement.clone());
        assert_eq!(config.props().style, replacement, "style() gana el grosor");
        assert_eq!(
            config.border_color,
            Some(RED),
            "border_color se conserva tras style() (documentado)"
        );
    }

    #[test]
    fn builders_2b_container_border_wins_over_style() {
        let style = Style {
            border: Rect {
                left: LengthPercentage::length(9.0),
                right: LengthPercentage::length(9.0),
                top: LengthPercentage::length(9.0),
                bottom: LengthPercentage::length(9.0),
            },
            ..Style::default()
        };
        let config = ContainerConfig::new().style(style).border(2.0, RED);
        assert_eq!(
            config.props().style.border,
            Rect {
                left: LengthPercentage::length(2.0),
                right: LengthPercentage::length(2.0),
                top: LengthPercentage::length(2.0),
                bottom: LengthPercentage::length(2.0),
            }
        );
        assert_eq!(config.border_color, Some(RED));
    }

    #[test]
    fn builders_2b_container_style_replaces_entire_style() {
        let replacement = Style {
            size: engine::taffy::Size {
                width: Dimension::length(30.0),
                height: Dimension::percent(0.5),
            },
            justify_content: JustifyContent::CENTER,
            ..Style::default()
        };
        let config = ContainerConfig::new()
            .padding(8.0)
            .gap(4.0)
            .grow(1.0)
            .style(replacement.clone());
        assert_eq!(
            config.props().style,
            replacement,
            "style() descarta padding/gap/grow previos"
        );
    }

    #[test]
    fn builders_2b_container_style_resets_scroll() {
        let config = ContainerConfig::new()
            .scroll_policy(ScrollPolicy::BOTH)
            .style(Style::default());
        assert!(
            config.props().scroll.is_none(),
            "style() resetea scroll a None"
        );
    }

    #[test]
    fn builders_2b_container_scroll_x_after_style_wins() {
        let style = Style::default();
        let config = ContainerConfig::new()
            .style(style)
            .scroll_x(ScrollMode::Auto);
        assert!(
            config.props().scroll.is_none(),
            "sin política explícita, scroll_x escribe Style.overflow"
        );
        assert_eq!(
            config.props().style.overflow,
            Point {
                x: Overflow::Scroll,
                y: Overflow::Visible,
            },
            "X gana; Y conserva el Visible del style"
        );
    }

    #[test]
    fn builders_2b_container_scroll_policy_and_axes() {
        let config = ContainerConfig::new().scroll_policy(ScrollPolicy::VERTICAL);
        assert_eq!(config.props().scroll, Some(ScrollPolicy::VERTICAL));

        let config = ContainerConfig::new()
            .scroll_x(ScrollMode::Auto)
            .scroll_y(ScrollMode::Auto);
        assert!(
            config.props().scroll.is_none(),
            "sin política explícita los setters por eje escriben Style.overflow"
        );
        assert_eq!(
            config.props().style.overflow,
            Point {
                x: Overflow::Scroll,
                y: Overflow::Scroll,
            }
        );

        let config = ContainerConfig::new()
            .scroll_policy(ScrollPolicy::BOTH)
            .scroll_y(ScrollMode::Disabled);
        let policy = config.props().scroll.unwrap();
        assert_eq!(policy.horizontal, ScrollMode::Auto);
        assert_eq!(policy.vertical, ScrollMode::Disabled);
    }

    #[test]
    fn builders_2b_container_applies_phase_6_transform_and_snap() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();
        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.container()
                .width(200.0)
                .height(100.0)
                .scroll_x(ScrollMode::Auto)
                .skew(12.0, -6.0)
                .scroll_snap_type(ScrollSnapType::X(
                    engine::tree::ScrollSnapStrictness::Mandatory,
                ))
                .scroll_padding([12.0, 0.0, 0.0, 0.0])
                .scroll_snap_align(ScrollSnapAlign::Center, ScrollSnapAlign::None)
                .scroll_snap_stop(ScrollSnapStop::Always)
                .mount()
        };

        assert_eq!(tree.skew(handle.id()), Some([12.0, -6.0]));
        assert_eq!(
            tree.scroll_snap_type(handle.id()),
            ScrollSnapType::X(engine::tree::ScrollSnapStrictness::Mandatory)
        );
        assert_eq!(tree.scroll_padding(handle.id()), [12.0, 0.0, 0.0, 0.0]);
        assert_eq!(
            tree.scroll_snap_align(handle.id()),
            [ScrollSnapAlign::Center, ScrollSnapAlign::None]
        );
        assert_eq!(tree.scroll_snap_stop(handle.id()), ScrollSnapStop::Always);
    }

    #[test]
    fn builders_2b_container_applies_phase_7_effects() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();
        let shadow = BoxShadow::new([0.0, 6.0], 18.0, -2.0, [0.0, 0.0, 0.0, 0.35]);
        let filters = vec![FilterFn::Blur(3.0), FilterFn::Sepia(1.0)];
        let clip = ClipPath::Polygon(vec![[0.0, 0.0], [100.0, 0.0], [50.0, 80.0]]);
        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.container()
                .width(200.0)
                .height(100.0)
                .box_shadow(vec![shadow])
                .filter(filters.clone())
                .clip_path(clip.clone())
                .mount()
        };

        assert_eq!(tree.box_shadows(handle.id()), &[shadow]);
        assert_eq!(tree.filters(handle.id()), filters.as_slice());
        assert_eq!(tree.clip_path(handle.id()), Some(&clip));

        let config = ContainerConfig::new().shadow(shadow);
        assert_eq!(config.box_shadows, Some(vec![shadow]));
    }

    #[test]
    fn builders_2b_container_last_setter_wins() {
        let config = ContainerConfig::new()
            .width(10.0)
            .width(20.0)
            .padding(1.0)
            .padding(percent(5.0))
            .background(RED)
            .background(BLUE);
        assert_eq!(config.props().style.size.width, Dimension::length(20.0));
        assert_eq!(
            config.props().style.padding.left,
            LengthPercentage::percent(0.05)
        );
        assert_eq!(config.props().paint, Paint::Solid { color: BLUE });
    }

    #[test]
    fn builders_2b_container_clone_reused_twice_same_style() {
        let base = ContainerConfig::column()
            .padding(8.0)
            .gap(4.0)
            .width(percent(50.0))
            .border(1.0, RED);
        let first = base.clone().height(100.0);
        let second = base.clone().height(200.0);

        assert_eq!(first.props().style.padding, second.props().style.padding);
        assert_eq!(first.props().style.gap, second.props().style.gap);
        assert_eq!(
            first.props().style.size.width,
            second.props().style.size.width
        );
        assert_eq!(first.props().style.border, second.props().style.border);
        assert_eq!(first.border_color, second.border_color);
        assert_eq!(
            format!("{:?}", base.props()),
            format!("{:?}", base.clone().props())
        );
        assert_eq!(first.props().style.size.height, Dimension::length(100.0));
        assert_eq!(second.props().style.size.height, Dimension::length(200.0));
        assert_eq!(
            base.props().style.size.height,
            Dimension::auto(),
            "clonar y mutar el clon no toca la base"
        );
    }

    #[test]
    fn builders_2b_container_children_ids() {
        let mut tree = engine::tree::WidgetTree::new();
        let a = tree.create_widget(None, Style::default(), Paint::None);
        let b = tree.create_widget(None, Style::default(), Paint::None);
        let config = ContainerConfig::new().children_ids(vec![a, b]);
        assert_eq!(config.props().children, vec![a, b]);
    }

    #[test]
    fn builders_2b_container_visual_setters() {
        let config = ContainerConfig::new()
            .background(BLUE)
            .radius(6.0)
            .scroll_indicator(false)
            .overflow_contribution(OverflowContribution::Exclude);
        assert_eq!(config.props().paint, Paint::Solid { color: BLUE });
        assert_eq!(config.props().corner_radius, 6.0);
        assert_eq!(config.scroll_indicator, Some(false));
        assert_eq!(
            config.overflow_contribution,
            Some(OverflowContribution::Exclude)
        );
    }

    #[test]
    fn builders_2b_container_paint_replaces_whole_paint() {
        let text = crate::compose::text_paint("hola", 14.0, RED);
        let config = ContainerConfig::new().background(RED).paint(text.clone());
        assert_eq!(config.props().paint, text);
    }

    #[test]
    fn builders_2b_container_layout_methods_apply() {
        let config = ContainerConfig::column()
            .size(percent(50.0), auto())
            .min_width(10.0)
            .max_height(percent(90.0))
            .padding_x(2.0)
            .margin_y(auto())
            .column_gap(3.0)
            .grow(1.0)
            .shrink(0.25)
            .basis(percent(10.0))
            .absolute()
            .top(4.0);
        let style = config.props().style.clone();
        assert_eq!(style.size.width, Dimension::percent(0.5));
        assert_eq!(style.size.height, Dimension::auto());
        assert_eq!(style.min_size.width, LengthPercentageAuto::length(10.0));
        assert_eq!(style.max_size.height, LengthPercentageAuto::percent(0.9));
        assert_eq!(style.padding.left, LengthPercentage::length(2.0));
        assert_eq!(style.margin.top, LengthPercentageAuto::auto());
        assert_eq!(style.gap.width, LengthPercentage::length(3.0));
        assert_eq!(style.flex_grow, 1.0);
        assert_eq!(style.flex_shrink, 0.25);
        assert_eq!(style.flex_basis, Dimension::percent(0.1));
        assert_eq!(style.position, engine::taffy::Position::Absolute);
        assert_eq!(style.inset.top, LengthPercentageAuto::length(4.0));
    }

    #[test]
    fn builders_2b_container_into_parts() {
        let config = ContainerConfig::new()
            .border(1.0, RED)
            .scroll_indicator(true)
            .overflow_contribution(OverflowContribution::Exclude);
        let transition = engine::Transition::all(200.0);
        let config = config
            .transition(transition.clone())
            .opacity(0.5)
            .translate(4.0, -2.0)
            .scale(1.5)
            .rotate(30.0)
            .transform_origin(0.0, 0.25);
        let parts = config.into_parts();
        assert!(parts.props.border.is_none());
        assert_eq!(parts.props.style.border.left, LengthPercentage::length(1.0));
        assert_eq!(parts.scroll_indicator, Some(true));
        assert_eq!(
            parts.overflow_contribution,
            Some(OverflowContribution::Exclude)
        );
        assert_eq!(parts.border_color, Some(RED));
        assert_eq!(parts.transition, Some(transition));
        assert_eq!(parts.opacity, Some(0.5));
        assert_eq!(parts.translate, Some([4.0, -2.0]));
        assert_eq!(parts.scale, Some([1.5, 1.5]));
        assert_eq!(parts.rotate, Some(30.0));
        assert_eq!(parts.transform_origin, Some([0.0, 0.25]));
    }

    #[test]
    fn builders_8_container_into_parts_carries_3d_values() {
        let config = ContainerConfig::new()
            .rotate_x(15.0)
            .rotate_y(-35.0)
            .translate_z(60.0)
            .perspective(800.0)
            .perspective_origin(0.25, 0.75)
            .backface_visibility(BackfaceVisibility::Hidden);
        let parts = config.into_parts();
        assert_eq!(parts.rotate_x, Some(15.0));
        assert_eq!(parts.rotate_y, Some(-35.0));
        assert_eq!(parts.translate_z, Some(60.0));
        assert_eq!(parts.perspective, Some(800.0));
        assert_eq!(parts.perspective_origin, Some([0.25, 0.75]));
        assert_eq!(parts.backface_visibility, Some(BackfaceVisibility::Hidden));
    }

    #[test]
    fn builders_10_container_exposes_preserve_3d() {
        use engine::TransformStyle;

        let parts = ContainerConfig::new().preserve_3d().into_parts();
        assert_eq!(parts.transform_style, Some(TransformStyle::Preserve3d));

        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.container().preserve_3d().mount()
        };
        assert_eq!(
            tree.transform_style(handle.id()),
            Some(TransformStyle::Preserve3d)
        );
    }

    #[test]
    fn builders_8_container_3d_values_are_mounted() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.container()
                .width(200.0)
                .height(120.0)
                .rotate_x(15.0)
                .rotate_y(-35.0)
                .translate_z(60.0)
                .perspective(800.0)
                .perspective_origin(0.25, 0.75)
                .backface_visibility(BackfaceVisibility::Hidden)
                .mount()
        };
        assert_eq!(tree.rotate_x(handle.id()), Some(15.0));
        assert_eq!(tree.rotate_y(handle.id()), Some(-35.0));
        assert_eq!(tree.translate_z(handle.id()), Some(60.0));
        assert_eq!(tree.perspective(handle.id()), Some(800.0));
        assert_eq!(tree.perspective_origin(handle.id()), Some([0.25, 0.75]));
        assert_eq!(
            tree.backface_visibility(handle.id()),
            Some(BackfaceVisibility::Hidden)
        );
    }

    #[test]
    fn builders_9_container_into_parts_carries_offset_values() {
        let path = OffsetPath::new().move_to(0.0, 0.0).line_to(100.0, 0.0);
        let config = ContainerConfig::new()
            .offset_path(path.clone())
            .offset_distance(0.25)
            .offset_rotate(OffsetRotate::AutoPlus(15.0))
            .offset_anchor(0.0, 0.5);
        let parts = config.into_parts();
        assert_eq!(parts.offset_path, Some(path));
        assert_eq!(parts.offset_distance, Some(0.25));
        assert_eq!(parts.offset_rotate, Some(OffsetRotate::AutoPlus(15.0)));
        assert_eq!(parts.offset_anchor, Some([0.0, 0.5]));
    }

    #[test]
    fn builders_9_container_offset_values_are_mounted() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let path = OffsetPath::circle(80.0, 60.0, 40.0);
        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.container()
                .width(160.0)
                .height(120.0)
                .offset_path(path.clone())
                .offset_distance(0.5)
                .offset_rotate(OffsetRotate::Fixed(0.0))
                .offset_anchor(0.0, 1.0)
                .mount()
        };
        assert_eq!(tree.offset_path(handle.id()), Some(&path));
        assert_eq!(tree.offset_distance(handle.id()), Some(0.5));
        assert_eq!(
            tree.offset_rotate(handle.id()),
            Some(OffsetRotate::Fixed(0.0))
        );
        assert_eq!(tree.offset_anchor(handle.id()), Some([0.0, 1.0]));
    }

    #[test]
    fn builders_9b_container_into_parts_carries_view_transition_name() {
        let config = ContainerConfig::new().view_transition_name("foto-1");
        let parts = config.into_parts();
        assert_eq!(parts.view_transition_name.as_deref(), Some("foto-1"));
    }

    #[test]
    fn builders_9b_container_view_transition_name_is_mounted() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.container()
                .width(80.0)
                .height(60.0)
                .view_transition_name("foto-2")
                .mount()
        };
        assert_eq!(tree.view_transition_name(handle.id()), Some("foto-2"));
    }

    #[test]
    fn builders_9b_container_view_transition_name_last_setter_wins() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.container()
                .view_transition_name("viejo")
                .view_transition_name("nuevo")
                .mount()
        };
        assert_eq!(tree.view_transition_name(handle.id()), Some("nuevo"));
    }

    #[test]
    fn builders_9b_container_empty_view_transition_name_means_none() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.container().view_transition_name("").mount()
        };
        assert_eq!(tree.view_transition_name(handle.id()), None);
    }

    #[test]
    fn builders_3a_container_visual_props_are_mounted() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.container()
                .opacity(0.5)
                .translate(12.0, -4.0)
                .scale_xy(1.5, 0.5)
                .rotate(30.0)
                .transform_origin(0.0, 0.25)
                .mount()
        };
        assert_eq!(tree.opacity(handle.id()), Some(0.5));
        assert_eq!(tree.translate(handle.id()), Some([12.0, -4.0]));
        assert_eq!(tree.scale(handle.id()), Some([1.5, 0.5]));
        assert_eq!(tree.rotate(handle.id()), Some(30.0));
    }

    #[test]
    fn builders_2b_container_builder_transition_is_mounted() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let transition = engine::Transition::all(300.0);
        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.container()
                .width(100.0)
                .transition(transition.clone())
                .mount()
        };
        assert_eq!(tree.transition(handle.id()), Some(&transition));
    }

    #[test]
    fn builders_4_scroll_behavior_is_mounted_only_on_scrollers() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();

        let scroller = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.column()
                .height(100.0)
                .scroll_y(ScrollMode::Auto)
                .scroll_behavior(ScrollBehavior::Smooth)
                .mount()
        };
        assert!(
            tree.scrollable(scroller.id()),
            "scroll_y(Auto) registra el scroller"
        );
        assert_eq!(
            tree.scroll_behavior(scroller.id()),
            ScrollBehavior::Smooth,
            "el behavior se aplica al montar en un scroller"
        );

        let plain = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.container()
                .scroll_behavior(ScrollBehavior::Smooth)
                .mount()
        };
        assert!(!tree.scrollable(plain.id()));
        assert_eq!(
            tree.scroll_behavior(plain.id()),
            ScrollBehavior::Auto,
            "un nodo no desplazable conserva el Auto por defecto"
        );
    }

    // -----------------------------------------------------------------------
    // ContainerBuilder (A2)
    // -----------------------------------------------------------------------

    fn ui_root(tree: &mut WidgetTree) -> WidgetId {
        tree.create_widget(None, Style::default(), Paint::None)
    }

    fn viewport() -> Size<f32> {
        Size {
            width: 400.0,
            height: 300.0,
        }
    }

    #[test]
    fn builders_2b_scroll_axis_starts_from_style_overflow() {
        let style = Style {
            overflow: Point {
                x: Overflow::Scroll,
                y: Overflow::Hidden,
            },
            ..Style::default()
        };
        let config = ContainerConfig::new()
            .style(style)
            .scroll_y(ScrollMode::Auto);
        assert!(
            config.props().scroll.is_none(),
            "sin política explícita, scroll_y escribe Style.overflow"
        );
        assert_eq!(
            config.props().style.overflow,
            Point {
                x: Overflow::Scroll,
                y: Overflow::Scroll,
            },
            "X conserva Overflow::Scroll del style"
        );

        let style = Style {
            overflow: Point {
                x: Overflow::Hidden,
                y: Overflow::Scroll,
            },
            ..Style::default()
        };
        let config = ContainerConfig::new()
            .style(style)
            .scroll_x(ScrollMode::Auto);
        assert_eq!(
            config.props().style.overflow,
            Point {
                x: Overflow::Scroll,
                y: Overflow::Scroll,
            },
            "Y conserva Overflow::Scroll del style"
        );

        let config = ContainerConfig::new().scroll_x(ScrollMode::Auto);
        assert_eq!(
            config.props().style.overflow,
            Point {
                x: Overflow::Scroll,
                y: Overflow::Visible,
            },
            "sin overflow desplazable, el otro eje conserva su Visible (no se inventa Disabled)"
        );
    }

    /// `Disabled` no degrada un `Hidden` explícito a `Visible`; `Auto` solo
    /// cambia el eje pedido.
    #[test]
    fn builders_2b_scroll_disabled_preserves_hidden() {
        let style = Style {
            overflow: Point {
                x: Overflow::Hidden,
                y: Overflow::Hidden,
            },
            ..Style::default()
        };
        let config = ContainerConfig::new()
            .style(style)
            .scroll_y(ScrollMode::Disabled);
        assert!(config.props().scroll.is_none());
        assert_eq!(
            config.props().style.overflow,
            Point {
                x: Overflow::Hidden,
                y: Overflow::Hidden,
            },
            "Hidden/Hidden + scroll_y(Disabled) conserva el recorte"
        );

        let style = Style {
            overflow: Point {
                x: Overflow::Hidden,
                y: Overflow::Hidden,
            },
            ..Style::default()
        };
        let config = ContainerConfig::new()
            .style(style)
            .scroll_y(ScrollMode::Auto);
        assert_eq!(
            config.props().style.overflow,
            Point {
                x: Overflow::Hidden,
                y: Overflow::Scroll,
            },
            "Hidden/Hidden + scroll_y(Auto) conserva X en Hidden"
        );
    }

    /// `Style.overflow` Visible + `scroll_x(Auto)` monta con `Scroll/Visible`:
    /// el eje Y NO se convierte en `Hidden` (que es lo que haría la política
    /// `{Auto, Disabled}` al pasar por `to_overflow`).
    #[test]
    fn builders_2b_scroll_x_auto_preserves_visible_y_on_mount() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();

        let modern = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.column()
                .style(Style::default())
                .scroll_x(ScrollMode::Auto)
                .mount()
        };

        let classic = compose::mount_container(
            &mut tree,
            &scope,
            Some(root),
            ContainerProps::new(Style {
                overflow: Point {
                    x: Overflow::Scroll,
                    y: Overflow::Visible,
                },
                ..Style::default()
            }),
        );

        assert_eq!(
            tree.style(modern.id()).overflow,
            tree.style(classic.id()).overflow
        );
        assert_eq!(
            tree.style(modern.id()).overflow.y,
            Overflow::Visible,
            "el eje no tocado conserva Visible"
        );
    }

    /// Cuando el eje no tocado es `Hidden`, el resultado coincide con la API
    /// clásica que aplica `set_scroll_policy({Auto, Disabled})` (`Scroll/Hidden`).
    #[test]
    fn builders_2b_scroll_x_auto_matches_classic_policy_with_hidden_y() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let style = Style {
            overflow: Point {
                x: Overflow::Hidden,
                y: Overflow::Hidden,
            },
            ..Style::default()
        };

        let modern = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.column()
                .style(style.clone())
                .scroll_x(ScrollMode::Auto)
                .mount()
        };

        let mut props = ContainerProps::new(style);
        props.scroll = Some(ScrollPolicy {
            horizontal: ScrollMode::Auto,
            vertical: ScrollMode::Disabled,
        });
        let classic = compose::mount_container(&mut tree, &scope, Some(root), props);

        assert_eq!(tree.style(modern.id()), tree.style(classic.id()));
        assert_eq!(
            tree.style(modern.id()).overflow,
            Point {
                x: Overflow::Scroll,
                y: Overflow::Hidden,
            }
        );
    }

    #[test]
    fn builders_2b_builder_creation_does_not_mutate_tree() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let nodes = tree.len();
        let revision = tree.revision();
        let needs_layout = tree.needs_layout(viewport());
        let hits = Rc::new(Cell::new(0_u32));

        {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            {
                let hits = Rc::clone(&hits);
                let _builder = cx
                    .column()
                    .padding(8.0)
                    .background(RED)
                    .border(1.0, BLUE)
                    .scroll_y(ScrollMode::Auto)
                    .on_click(Box::new(move |_, _| hits.set(hits.get() + 1)));
                // Mientras el builder vive `cx` está prestado: no hay forma
                // (ni pública ni interna) de tocar el árbol desde él.
            }
            assert_eq!(cx.tree().len(), nodes, "crear/descartar no crea nodos");
            assert_eq!(cx.tree().revision(), revision, "no hay mutaciones");
            assert_eq!(
                cx.tree().needs_layout(viewport()),
                needs_layout,
                "needs_layout no cambia"
            );
            assert!(
                !cx.tree_mut().try_invoke_on_click(root),
                "no se registraron listeners"
            );
        }
        assert_eq!(hits.get(), 0);
    }

    #[test]
    fn builders_2b_mount_creates_one_node_with_parent_and_scope() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let baseline = tree.len();

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.column().padding(4.0).gap(2.0).mount()
        };

        assert_eq!(tree.len(), baseline + 1, "exactamente UN nodo");
        assert_eq!(tree.parent(handle.id()), Some(root));
        assert_eq!(
            tree.style(handle.id()).flex_direction,
            FlexDirection::Column
        );
        assert!(handle.alive(&tree));

        let mut owned = scope.clone();
        owned.dismount(&mut tree);
        assert!(!handle.alive(&tree), "el Scope es el owner");
        assert_eq!(tree.len(), baseline);
    }

    #[test]
    fn builders_2b_matches_classic_api() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();

        let base_style = Style {
            flex_direction: FlexDirection::Column,
            size: Size {
                width: Dimension::length(120.0),
                height: Dimension::length(40.0),
            },
            border: Rect::length(2.0),
            padding: Rect::length(3.0),
            ..Style::default()
        };
        let paint = Paint::Solid { color: BLUE };
        let policy = ScrollPolicy::VERTICAL;
        let contribution = OverflowContribution::Exclude;

        let modern = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.column()
                .style(base_style.clone())
                .paint(paint.clone())
                .radius(7.0)
                .border(2.0, RED)
                .scroll_policy(policy)
                .scroll_indicator(false)
                .overflow_contribution(contribution)
                .mount()
        };

        let mut props = ContainerProps::new(base_style);
        props.paint = paint;
        props.corner_radius = 7.0;
        props.scroll = Some(policy);
        let classic = compose::mount_container(&mut tree, &scope, Some(root), props);
        tree.set_border_color(classic.id(), RED);
        tree.set_scroll_indicator(classic.id(), false);
        tree.set_overflow_contribution(classic.id(), contribution);

        assert!(modern.alive(&tree) && classic.alive(&tree));
        assert_eq!(tree.style(modern.id()), tree.style(classic.id()));
        assert_eq!(tree.paint(modern.id()), tree.paint(classic.id()));
        assert_eq!(
            tree.corner_radius(modern.id()),
            tree.corner_radius(classic.id())
        );
        assert_eq!(
            tree.border_color(modern.id()),
            tree.border_color(classic.id())
        );
        assert_eq!(
            tree.scroll_policy(modern.id()),
            tree.scroll_policy(classic.id())
        );
        assert_eq!(
            tree.scroll_indicator(modern.id()),
            tree.scroll_indicator(classic.id())
        );
        assert_eq!(
            tree.overflow_contribution(modern.id()),
            tree.overflow_contribution(classic.id())
        );
    }

    #[test]
    fn builders_2b_column_and_row_direction() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();

        let (column, row) = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            let column = cx.column().mount();
            let row = cx.row().mount();
            (column, row)
        };

        assert_eq!(
            tree.style(column.id()).flex_direction,
            FlexDirection::Column
        );
        assert_eq!(tree.style(row.id()).flex_direction, FlexDirection::Row);
    }

    #[test]
    fn builders_2b_children_nested_preserve_sibling_order() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();

        let page = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.column().children(|ui| {
                let _ = ui.mount_text("Título", Style::default(), Paint::Solid { color: RED });
                let _ = ui.row().children(|ui| {
                    let _ = ui.mount_text("Izq", Style::default(), Paint::Solid { color: BLUE });
                    let _ = ui.mount_text("Der", Style::default(), Paint::Solid { color: GREEN });
                });
                let _ = ui.mount_text("Footer", Style::default(), Paint::Solid { color: WHITE });
            })
        };

        let children = tree.children(page.id()).to_vec();
        assert_eq!(children.len(), 3);
        assert_eq!(tree.paint(children[0]), &Paint::Solid { color: RED });
        assert_eq!(tree.paint(children[2]), &Paint::Solid { color: WHITE });
        assert_eq!(tree.style(children[1]).flex_direction, FlexDirection::Row);

        let row_children = tree.children(children[1]).to_vec();
        assert_eq!(row_children.len(), 2);
        assert_eq!(tree.paint(row_children[0]), &Paint::Solid { color: BLUE });
        assert_eq!(tree.paint(row_children[1]), &Paint::Solid { color: GREEN });
    }

    #[test]
    fn builders_2b_children_empty() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.container().children(|_| {})
        };

        assert!(handle.alive(&tree));
        assert!(tree.children(handle.id()).is_empty());
    }

    #[test]
    fn builders_2b_children_with_returns_handle_and_value() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();

        let (handle, text) = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.column()
                .children_with(|ui| ui.mount_text("hijo", Style::default(), Paint::None))
                .expect("montaje correcto")
        };

        assert!(handle.alive(&tree), "el handle sobrevive al contexto");
        assert!(text.alive(&tree));
        assert_eq!(tree.parent(text.id()), Some(handle.id()));
        assert_eq!(tree.children(handle.id()).to_vec(), vec![text.id()]);
    }

    #[test]
    fn builders_2b_failed_mount_parent_destroyed_does_not_run_closure_or_register() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let parent = tree.create_widget(Some(root), Style::default(), Paint::None);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, parent).expect("contexto válido");

        cx.tree_mut().remove(parent);
        let baseline = cx.tree().len();
        let runs = Rc::new(Cell::new(0_u32));
        let registered = Rc::new(Cell::new(0_u32));
        let (runs_c, reg_c) = (Rc::clone(&runs), Rc::clone(&registered));

        let handle = cx
            .column()
            .listen(move |tree, id| {
                reg_c.set(reg_c.get() + 1);
                tree.add_click_listener(id, Box::new(|_, _| {}))
            })
            .children(move |_| {
                runs_c.set(runs_c.get() + 1);
            });

        assert_eq!(handle.id(), WidgetId::dangling(), "handle muerto");
        assert!(!handle.alive(cx.tree()));
        assert_eq!(cx.tree().len(), baseline, "0 nodos nuevos");
        assert_eq!(runs.get(), 0, "la closure NO se ejecutó");
        assert_eq!(registered.get(), 0, "0 listeners nuevos");

        assert!(
            cx.column().try_mount().is_err(),
            "try_mount propaga el error"
        );
    }

    #[test]
    fn builders_2b_failed_mount_disposed_scope_does_not_run_closure() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        let baseline = cx.tree().len();

        let mut doomed = scope.clone();
        doomed.dismount(cx.tree_mut());

        let runs = Rc::new(Cell::new(0_u32));
        let runs_c = Rc::clone(&runs);
        let handle = cx.column().children(move |_| {
            runs_c.set(runs_c.get() + 1);
        });

        assert_eq!(handle.id(), WidgetId::dangling());
        assert!(!handle.alive(cx.tree()));
        assert_eq!(cx.tree().len(), baseline);
        assert_eq!(runs.get(), 0);
    }

    #[test]
    fn builders_2b_on_click_accumulates_in_registration_order() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let order = Rc::new(RefCell::new(Vec::new()));

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            let first = Rc::clone(&order);
            let second = Rc::clone(&order);
            cx.container()
                .on_click(Box::new(move |_, _| first.borrow_mut().push(1_u8)))
                .on_click(Box::new(move |_, _| second.borrow_mut().push(2_u8)))
                .mount()
        };

        assert!(tree.try_invoke_on_click(handle.id()));
        assert_eq!(*order.borrow(), vec![1_u8, 2_u8], "ambos disparan en orden");
    }

    #[test]
    fn builders_2b_config_replaces_config_but_keeps_listeners() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let hits = Rc::new(Cell::new(0_u32));

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            let hits = Rc::clone(&hits);
            cx.column()
                .on_click(Box::new(move |_, _| hits.set(hits.get() + 1)))
                .config(ContainerConfig::row().background(RED).padding(3.0))
                .mount()
        };

        assert_eq!(tree.style(handle.id()).flex_direction, FlexDirection::Row);
        assert_eq!(tree.paint(handle.id()), &Paint::Solid { color: RED });
        assert_eq!(
            tree.style(handle.id()).padding.left,
            LengthPercentage::length(3.0)
        );
        assert!(
            tree.try_invoke_on_click(handle.id()),
            "el listener sobrevive"
        );
        assert_eq!(hits.get(), 1);
    }

    #[test]
    fn builders_2b_panic_in_children_leaves_container_owned_by_scope() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let baseline = tree.len();

        {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
                let _ = cx.container().children(|_| panic!("panic de prueba"));
            }));
            assert!(outcome.is_err());
            assert_eq!(
                cx.tree().len(),
                baseline + 1,
                "el contenedor ya montado queda owned por el scope"
            );
        }

        let mut owned = scope.clone();
        owned.dismount(&mut tree);
        assert_eq!(tree.len(), baseline, "el scope limpia el residuo");
    }

    #[test]
    fn builders_2b_coexists_with_classic_mount_container() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();

        let classic = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.mount_container(ContainerProps::new(Style::default()))
        };
        let modern = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.container().mount()
        };

        assert!(classic.alive(&tree));
        assert!(modern.alive(&tree));
        assert_eq!(tree.parent(classic.id()), Some(root));
        assert_eq!(tree.parent(modern.id()), Some(root));
    }

    #[test]
    fn builders_2b_border_and_style_precedence_on_tree() {
        let mut tree = WidgetTree::new();
        let root = ui_root(&mut tree);
        let scope = Scope::new();
        let style9 = Style {
            border: Rect::length(9.0),
            ..Style::default()
        };

        let (border_then_style, style_then_border) = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            let border_then_style = cx
                .container()
                .border(2.0, RED)
                .style(style9.clone())
                .mount();
            let style_then_border = cx
                .container()
                .style(style9.clone())
                .border(2.0, RED)
                .mount();
            (border_then_style, style_then_border)
        };

        assert_eq!(
            tree.style(border_then_style.id()).border,
            style9.border,
            "style() posterior gana el grosor"
        );
        assert_eq!(tree.border_color(border_then_style.id()), Some(RED));

        assert_eq!(
            tree.style(style_then_border.id()).border,
            Rect::length(2.0),
            "border() posterior gana el grosor"
        );
        assert_eq!(tree.border_color(style_then_border.id()), Some(RED));
    }
}
