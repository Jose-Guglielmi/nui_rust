//! Proyección semántica del árbol (AccessKit) — CPU pura, target-agnóstica.
//!
//! Este módulo NO habla con ninguna API de accesibilidad del sistema: convierte
//! el estado del [`WidgetTree`] en un [`accesskit::TreeUpdate`] que los
//! adaptadores de plataforma (`a11y_macos`, `a11y_android`) publican. Al ser
//! una proyección pura se puede testear sin GPU ni ventana.
//!
//! # Decisión de diseño (v1): el árbol NO almacena semántica
//!
//! [`SemanticInfo`] vive en un [`SemanticStore`] que POSEE el llamador (la app
//! o el framework que construye la UI), no en [`crate::tree::WidgetData`].
//! Motivos:
//!
//! * Se entrega sin tocar `tree.rs`: la metadata semántica es opt-in y no
//!   entra en la revisión de layout/pintado (es puro routing de
//!   accesibilidad; un cambio de nombre no debe re-layoutear nada).
//! * El engine no impone un modelo de accesibilidad a todas las apps: quien no
//!   instala un store simplemente no publica un árbol semántico.
//!
//! Coste aceptado: si un widget se elimina del árbol, su entrada en el store
//! queda HUÉRFANA hasta que se sincronice o pode. [`project_semantics`] la
//! filtra (solo recorre el árbol vivo desde la raíz), así que nunca produce
//! nodos muertos, pero la entrada sigue ocupando memoria.
//!
//! [`SemanticStore::sync_removals`] y [`SemanticStore::retain_live`] son
//! operaciones del dueño: NO se enganchan a [`WidgetTree::remove`] /
//! [`WidgetTree::clear`]. El store que instala `App` con
//! [`SemanticsHandle`] sincroniza una vez por frame procesado, con o sin
//! lector de pantalla (y antes de cada proyección); los stores manuales o
//! inactivos conservan la **obligación explícita** de sincronizar o podar
//! tras eliminar widgets dinámicos. El store se asocia al primer árbol con el
//! que se sincroniza y rechaza operar
//! con otro ([`ForeignSemanticTree`]); las APIs que reciben solo un
//! [`WidgetId`] crudo no pueden detectar su procedencia.
//!
//! Las entradas de widgets VIVOS se conservan siempre, incluidas las de
//! widgets `Display::None` (siguen en el árbol, aunque la proyección las omita)
//! y las de subárboles detached keep-alive (`parent == None`, sin raíz).
//!
//! # Identidad de nodos
//!
//! `WidgetId` es opaco (no expone los bits de su clave `slotmap`), así que el
//! [`SemanticStore`] asigna a cada widget un [`NodeId`] secuencial estable
//! (`2, 3, …`; el `1` está reservado para el nodo raíz sintético
//! [`ROOT_NODE_ID`]) en la primera instalación y lo conserva mientras la
//! entrada exista. Reemplazar la metadata de un widget REUTILIZA su `NodeId`
//! (importante para que el adaptador aplique updates incrementales sin
//! re-crear el nodo). El mapeo es estable durante la vida del store; quitar la
//! entrada y volver a instalarla acuña un id nuevo.
//!
//! # Unidades y geometría
//!
//! Los `bounds` de AccessKit se emiten en px LÓGICOS con origen en la ventana:
//! el layout de taffy del engine ya está en px lógicos (ver `tree.rs`) y esta
//! proyección acumula `location` como [`WidgetTree::build_scene`], incluido el
//! desplazamiento `−scroll_offset` de los contenedores scrolleables. Los
//! adaptadores que necesiten px físicos deben multiplicar por el scale factor
//! de la ventana.
//!
//! # Updates
//!
//! [`project_semantics`] produce siempre un árbol COMPLETO (`tree: Some(..)`)
//! recorriendo el árbol vivo. Un update incremental (solo nodos cambiados) es
//! una optimización pendiente; la API de AccessKit la soporta, pero el engine
//! todavía no trackea un diff semántico.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use accesskit::{Action, Node, NodeId, Rect, Role, Toggled, TreeId, TreeInfo, TreeUpdate};

use crate::taffy::Display;
use crate::tree::{WidgetId, WidgetTree};

/// `NodeId` reservado para el nodo raíz sintético de la proyección.
///
/// AccessKit exige que `TreeUpdate` tenga una raíz y que `focus` apunte a un
/// nodo del árbol; como la raíz del [`WidgetTree`] puede no tener semántica,
/// la proyección siempre emite esta ventana sintética y cuelga de ella los
/// widgets semánticos de primer nivel. Los `NodeId` de widgets empiezan en 2.
pub const ROOT_NODE_ID: NodeId = NodeId(1);

/// Primer `NodeId` que puede asignarse a un widget (el 1 es la raíz).
const FIRST_WIDGET_NODE_ID: u64 = 2;

/// Árbol mínimo válido para activar un adaptador antes de que exista una UI.
///
/// Los adaptadores pueden solicitar el árbol desde un callback nativo antes
/// del primer frame; nunca deben recibir `None` ni un update incremental en
/// ese punto.
#[must_use]
pub fn empty_tree_update() -> TreeUpdate {
    let mut root = Node::new(Role::Window);
    root.set_children(Vec::new());
    TreeUpdate {
        nodes: vec![(ROOT_NODE_ID, root)],
        tree: Some(TreeInfo {
            root: ROOT_NODE_ID,
            toolkit_name: Some("engine".to_string()),
            toolkit_version: Some(env!("CARGO_PKG_VERSION").to_string()),
        }),
        tree_id: TreeId::ROOT,
        focus: ROOT_NODE_ID,
    }
}

/// Convierte los bounds de una proyección lógica a coordenadas físicas de
/// pantalla, como las que consumen los adaptadores de plataforma (macOS
/// divide por backing scale para AppKit; Android las usa directamente).
///
/// `origin` permite compensar el origen de la vista anfitriona en la ventana.
/// Las coordenadas se escalan como bordes (x0/y0/x1/y1), no como
/// origen+tamaño, para mantener la geometría coherente tras el redondeo.
pub fn scale_tree_update_bounds(update: &mut TreeUpdate, scale_factor: f64, origin: [f64; 2]) {
    if !scale_factor.is_finite() || scale_factor <= 0.0 {
        return;
    }
    for (_, node) in &mut update.nodes {
        if let Some(bounds) = node.bounds() {
            node.set_bounds(Rect::new(
                (bounds.x0 + origin[0]) * scale_factor,
                (bounds.y0 + origin[1]) * scale_factor,
                (bounds.x1 + origin[0]) * scale_factor,
                (bounds.y1 + origin[1]) * scale_factor,
            ));
        }
        if let Some(value) = node.scroll_x() {
            node.set_scroll_x(value * scale_factor);
        }
        if let Some(value) = node.scroll_x_min() {
            node.set_scroll_x_min(value * scale_factor);
        }
        if let Some(value) = node.scroll_x_max() {
            node.set_scroll_x_max(value * scale_factor);
        }
        if let Some(value) = node.scroll_y() {
            node.set_scroll_y(value * scale_factor);
        }
        if let Some(value) = node.scroll_y_min() {
            node.set_scroll_y_min(value * scale_factor);
        }
        if let Some(value) = node.scroll_y_max() {
            node.set_scroll_y_max(value * scale_factor);
        }
    }
}

/// Rol semántico de un widget (v1: los que mapean 1:1 a controles del motor).
///
/// El mapeo a [`accesskit::Role`] es deliberadamente conservador: si un
/// control del framework no tiene un rol ARIA equivalente claro, se modela
/// como [`SemanticRole::Container`] en vez de inventar uno.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SemanticRole {
    /// Botón pulsable.
    Button,
    /// Casilla de verificación (usa `checked` para el estado).
    Checkbox,
    /// Interruptor binario (usa `checked` para el estado).
    Switch,
    /// Control de rango numérico.
    Slider,
    /// Campo de texto editable (single-line en v1).
    TextField,
    /// Diálogo / modal.
    Dialog,
    /// Contenedor de menú.
    Menu,
    /// Ítem de menú.
    MenuItem,
    /// Texto estático (etiquetas, párrafos, títulos de solo lectura).
    Text,
    /// Contenedor genérico sin rol específico.
    Container,
    /// Vista desplazable.
    ScrollView,
    /// Imagen informativa.
    Image,
}

impl SemanticRole {
    /// Mapea al rol de AccessKit.
    ///
    /// NOTA: AccessKit 0.25 no tiene `Role::StaticText`; el texto estático se
    /// publica como [`Role::Label`] (rol ARIA `label`), que es lo que los
    /// lectores de pantalla anuncian como contenido textual no editable.
    fn accesskit_role(self) -> Role {
        match self {
            Self::Button => Role::Button,
            Self::Checkbox => Role::CheckBox,
            Self::Switch => Role::Switch,
            Self::Slider => Role::Slider,
            Self::TextField => Role::TextInput,
            Self::Dialog => Role::Dialog,
            Self::Menu => Role::Menu,
            Self::MenuItem => Role::MenuItem,
            Self::Text => Role::Label,
            Self::Container => Role::GenericContainer,
            Self::ScrollView => Role::ScrollView,
            Self::Image => Role::Image,
        }
    }
}

/// Metadata semántica de un widget (opt-in).
///
/// Sin una entrada en el [`SemanticStore`], el widget NO aparece en la
/// proyección; sus descendientes semánticos se cuelgan del ancestro semántico
/// más cercano (o de la raíz sintética).
#[derive(Clone, Debug, PartialEq)]
pub struct SemanticInfo {
    /// Rol semántico del widget.
    pub role: SemanticRole,
    /// Nombre accesible (label). Puede ser vacío si el widget se describe por
    /// su `value` o por `labelled_by` (relación no soportada en v1).
    pub label: String,
    /// Valor textual asociado (texto actual de un `TextField`, etc.).
    pub value: Option<String>,
    /// Estado de una casilla: `Some(true)` marcada, `Some(false)` sin marcar,
    /// `None` = el rol no admite toggle.
    pub checked: Option<bool>,
    /// Valor numérico actual de un control de rango.
    pub numeric_value: Option<f64>,
    /// Límite numérico inferior de un control de rango.
    pub min_numeric_value: Option<f64>,
    /// Límite numérico superior de un control de rango.
    pub max_numeric_value: Option<f64>,
    /// Paso numérico de un control de rango.
    pub numeric_value_step: Option<f64>,
    /// ¿El control está deshabilitado para el usuario?
    pub disabled: bool,
    /// Descripción complementaria (p. ej. placeholder de un editor).
    pub description: Option<String>,
    /// Placeholder nativo para controles editables.
    pub placeholder: Option<String>,
    /// Indica que el valor es secreto y no debe publicarse en el árbol.
    pub secure: bool,
    /// El diálogo es modal e impide navegar a contenido detrás.
    pub modal: bool,
    /// Si es true, el label sigue el contenido del `Paint::Text` vivo.
    pub dynamic_label: bool,
}

impl SemanticInfo {
    /// Crea la metadata con rol y label; el resto queda en sus defaults.
    pub fn new(role: SemanticRole, label: impl Into<String>) -> Self {
        Self {
            role,
            label: label.into(),
            value: None,
            checked: None,
            numeric_value: None,
            min_numeric_value: None,
            max_numeric_value: None,
            numeric_value_step: None,
            disabled: false,
            description: None,
            placeholder: None,
            secure: false,
            modal: false,
            dynamic_label: false,
        }
    }

    /// Builder: fija el valor textual.
    #[must_use]
    pub fn with_value(mut self, value: impl Into<String>) -> Self {
        self.value = Some(value.into());
        self
    }

    /// Declara un placeholder específico del control, distinto de su nombre.
    pub fn with_placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    /// Marca el control como seguro: el valor no se publicará a tecnologías
    /// de asistencia, aunque el llamador lo haya proporcionado.
    pub fn with_secure(mut self, secure: bool) -> Self {
        self.secure = secure;
        self
    }

    /// Builder: marca el estado de toggle (`true` marcado, `false` no).
    #[must_use]
    pub fn with_checked(mut self, checked: bool) -> Self {
        self.checked = Some(checked);
        self
    }

    /// Fija el valor y límites numéricos de un slider.
    #[must_use]
    pub fn with_numeric_range(mut self, value: f64, min: f64, max: f64, step: f64) -> Self {
        if value.is_finite()
            && min.is_finite()
            && max.is_finite()
            && step.is_finite()
            && min <= max
            && step > 0.0
        {
            self.numeric_value = Some(value.clamp(min, max));
            self.min_numeric_value = Some(min);
            self.max_numeric_value = Some(max);
            self.numeric_value_step = Some(step);
        }
        self
    }

    /// Builder: marca el control como deshabilitado.
    #[must_use]
    pub fn with_disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Builder: fija la descripción accesible.
    #[must_use]
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Builder: marca un diálogo como modal.
    #[must_use]
    pub fn with_modal(mut self, modal: bool) -> Self {
        self.modal = modal;
        self
    }

    /// Hace que una etiqueta textual siga el contenido actual del widget.
    #[must_use]
    pub fn with_dynamic_label(mut self, dynamic: bool) -> Self {
        self.dynamic_label = dynamic;
        self
    }
}

/// Entrada interna del store: `NodeId` estable + metadata vigente.
#[derive(Clone, Debug)]
struct Entry {
    node_id: NodeId,
    info: SemanticInfo,
}

/// Error de **árbol ajeno** devuelto por las operaciones semánticas que
/// reciben un [`WidgetTree`] (contrato 2D §4).
///
/// El store está asociado a `store` y la llamada recibió `tree`. No se aplicó
/// ningún efecto (ni poda ni cambio de asociación) sobre ninguna de las dos
/// partes. La salida del conflicto es [`SemanticStore::reset_for`] con el
/// árbol nuevo, o soltar el store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ForeignSemanticTree {
    /// Árbol al que está asociado el store.
    pub store: crate::tree::TreeId,
    /// Árbol recibido en la operación (distinto).
    pub tree: crate::tree::TreeId,
}

impl fmt::Display for ForeignSemanticTree {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "árbol ajeno: el store está asociado a {:?} y se recibió {:?}",
            self.store, self.tree
        )
    }
}

impl std::error::Error for ForeignSemanticTree {}

/// Diagnóstico de árbol ajeno solo en builds de debug (nunca `panic`).
///
/// Escribe con `writeln!` a `stderr` IGNORANDO el error: `eprintln!` panica si
/// el fd 2 no tiene lector (p. ej. una tubería cerrada) y el diagnóstico no
/// debe tumbar la operación que detectó el conflicto.
fn log_foreign_tree(error: &ForeignSemanticTree) {
    #[cfg(debug_assertions)]
    {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "[engine/semantics] {error}");
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = error;
    }
}

/// Registro lateral de metadata semántica por widget.
///
/// Lo posee el llamador (la app/framework), NO el [`WidgetTree`] (ver la
/// decisión de diseño del módulo). API mínima: instalar/reemplazar, consultar,
/// quitar y podar explícitamente las entradas muertas
/// ([`SemanticStore::retain_live`] / [`SemanticStore::sync_removals`]). El
/// `NodeId` de cada widget se acuña en la primera instalación y se conserva al
/// reemplazar la metadata.
///
/// # Asociación e identidad (contrato 2D §4)
///
/// El store puede quedar **asociado** a un `TreeId` la primera vez que una
/// operación con árbol lo sincroniza
/// ([`Self::sync_removals`]/[`Self::try_retain_live`]/[`Self::retain_live`]).
/// A partir de ahí, operar con otro árbol devuelve [`ForeignSemanticTree`] sin
/// efectos.
///
/// Límites: [`Self::set_semantic`] y [`Self::clear_semantic`] reciben solo un
/// [`WidgetId`] crudo y **no** pueden detectar su procedencia. La primera
/// asociación **no demuestra** desde qué árbol se poblaron las entradas ya
/// registradas: se tratan como ids del árbol asociado (se conservan las que
/// ese árbol contiene, aunque provengan de otro).
///
/// Stores manuales o inactivos conservan la **obligación explícita** de
/// sincronizar ([`Self::sync_removals`], barato) o podar
/// ([`Self::retain_live`]) tras eliminar widgets. Solo el store instalado en
/// `App` se sincroniza automáticamente.
#[derive(Debug)]
pub struct SemanticStore {
    entries: HashMap<WidgetId, Entry>,
    next_node_id: u64,
    /// Árbol al que está asociado el store (contrato 2D §4.2).
    association: Option<crate::tree::TreeId>,
    /// Época de eliminaciones del árbol en la última poda completa válida.
    /// `None` = sin sincronizar o saturado (poda completa en cada llamada).
    synced: Option<u64>,
    /// Se insertó un id nuevo desde la última poda completa.
    dirty: bool,
    /// Cambios de contenido semántico que requieren republicar AccessKit.
    revision: u64,
    /// Contador interno de podas completas (diagnóstico de tests; contrato
    /// §11 U3: permite comprobar que `sync` sin cambios es O(1)).
    #[cfg(test)]
    full_prunes: usize,
}

impl Default for SemanticStore {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            next_node_id: FIRST_WIDGET_NODE_ID,
            association: None,
            synced: None,
            dirty: false,
            revision: 0,
            #[cfg(test)]
            full_prunes: 0,
        }
    }
}

impl SemanticStore {
    /// Store vacío (todas las entradas son opt-in).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Instala o reemplaza la metadata semántica de `id`.
    ///
    /// No toca el árbol ni sus revisiones: es metadata de accesibilidad.
    /// Reemplazar conserva el `NodeId` ya asignado al widget.
    ///
    /// Una **inserción** (id no presente) marca el store como `dirty`, de modo
    /// que la próxima [`Self::sync_removals`] haga una poda completa. Es el
    /// único efecto: este método no recibe el árbol y no puede comprobar de
    /// dónde proviene el [`WidgetId`] (contrato 2D §4.1).
    pub fn set_semantic(&mut self, id: WidgetId, mut info: SemanticInfo) {
        if info.secure {
            info.value = None;
        }
        if let Some(entry) = self.entries.get_mut(&id) {
            if entry.info == info {
                return;
            }
            entry.info = info;
            self.revision = self.revision.wrapping_add(1);
            return;
        }
        let node_id = NodeId::from(self.next_node_id);
        self.next_node_id = self.next_node_id.saturating_add(1);
        self.entries.insert(id, Entry { node_id, info });
        self.dirty = true;
        self.revision = self.revision.wrapping_add(1);
    }

    /// Actualiza solo el valor de un editor ya descrito, preservando su metadata.
    /// Los valores secretos no se almacenan en el store.
    pub fn set_text_value(&mut self, id: WidgetId, value: &str) {
        if let Some(entry) = self.entries.get_mut(&id) {
            let next = (!entry.info.secure).then(|| value.to_owned());
            if entry.info.value != next {
                entry.info.value = next;
                self.revision = self.revision.wrapping_add(1);
            }
        }
    }

    /// Revisión que avanza cuando cambia cualquier metadata semántica.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Quita la metadata de `id`: el widget sale de la proyección.
    ///
    /// El `NodeId` NO se reutiliza si más tarde se vuelve a instalar metadata
    /// para el mismo widget (se acuña uno nuevo).
    pub fn clear_semantic(&mut self, id: WidgetId) {
        if self.entries.remove(&id).is_some() {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// Retira las entradas cuyos widgets ya NO están vivos en `tree`.
    ///
    /// Devuelve cuántas entradas se retiraron. Es una poda **completa**
    /// (consulta [`WidgetTree::contains`] una vez por entrada) y actualiza la
    /// asociación y el estado de sincronización como §4.3: si el store no
    /// estaba asociado, lo asocia a `tree`; deja `synced` en la época actual y
    /// `dirty = false`.
    ///
    /// # Árbol ajeno
    ///
    /// Si el store está asociado a OTRO árbol, devuelve `0` **sin efectos** y
    /// emite un diagnóstico en debug. `0` es ambiguo (también significa que no
    /// había entradas muertas): usá [`Self::try_retain_live`] para distinguir.
    ///
    /// # Contrato
    ///
    /// * Solo consulta [`WidgetTree::contains`], una vez por entrada: O(entradas)
    ///   y sin recorrer el árbol. No muta el árbol, ni sus revisiones, ni sus
    ///   callbacks, y no toca `next_node_id`.
    /// * Conserva las entradas de widgets VIVOS: los detached keep-alive
    ///   (`parent == None` y sin raíz) y los ocultos (`Display::None`) también,
    ///   porque la liveness del árbol no depende de la visibilidad ni de que
    ///   exista una raíz.
    /// * Los `NodeId` de las entradas conservadas son estables; los ids de las
    ///   entradas retiradas no se reutilizan y los widgets instalados después
    ///   reciben ids nuevos (el contador es monótono).
    ///
    /// # Ownership y alcance
    ///
    /// El store no contiene (ni puede deducir) el árbol al que pertenecen sus
    /// `WidgetId`, así que `tree` DEBE ser el árbol dueño de las entradas.
    /// Compartir un mismo store entre árboles distintos no está soportado: la
    /// asociación solo detecta el caso después de la primera sincronización
    /// (ver el rustdoc del tipo).
    ///
    /// # Ejemplo headless
    ///
    /// ```
    /// use engine::semantics::{SemanticInfo, SemanticRole, SemanticStore};
    /// use engine::taffy::prelude::Style;
    /// use engine::tree::{Paint, WidgetTree};
    ///
    /// let mut tree = WidgetTree::new();
    /// let root = tree.create_widget(None, Style::default(), Paint::None);
    /// let button = tree.create_widget(Some(root), Style::default(), Paint::None);
    ///
    /// let mut store = SemanticStore::new();
    /// store.set_semantic(button, SemanticInfo::new(SemanticRole::Button, "Save"));
    ///
    /// tree.remove(button);
    /// // La entrada sigue ahí hasta que el dueño del store la pode.
    /// assert_eq!(store.len(), 1);
    /// assert_eq!(store.retain_live(&tree), 1);
    /// assert!(store.is_empty());
    /// assert_eq!(store.retain_live(&tree), 0);
    /// ```
    pub fn retain_live(&mut self, tree: &WidgetTree) -> usize {
        match self.try_retain_live(tree) {
            Ok(n) => n,
            Err(error) => {
                log_foreign_tree(&error);
                0
            }
        }
    }

    /// Como [`Self::retain_live`], pero distingue el árbol ajeno con un
    /// [`ForeignSemanticTree`] en vez de un `0` ambiguo.
    ///
    /// Si el store no estaba asociado, lo asocia a `tree`. Siempre ejecuta una
    /// poda completa y deja `synced`/`dirty` como §4.3 (si la época está
    /// saturada, `synced = None`).
    ///
    /// # Errors
    ///
    /// [`ForeignSemanticTree`] si el store ya estaba asociado a otro árbol; no
    /// hay ningún efecto en ese caso.
    pub fn try_retain_live(&mut self, tree: &WidgetTree) -> Result<usize, ForeignSemanticTree> {
        self.check_tree_identity(tree)?;
        Ok(self.prune_full(tree))
    }

    /// Sincroniza el store con las eliminaciones del árbol (contrato 2D §4.3).
    ///
    /// `Ok(n)` = entradas podadas en esta llamada. La comprobación es O(1)
    /// salvo cuando corresponde podar:
    ///
    /// 1. Con árbol ajeno devuelve `Err(ForeignSemanticTree)` **sin efectos**
    ///    (diagnóstico en debug; nunca `panic`).
    /// 2. Sin asociación, asocia a `tree` y ejecuta una poda completa,
    ///    cualquiera sea el contenido previo (la primera asociación no prueba
    ///    la procedencia de los ids ya registrados).
    /// 3. Poda completa si `synced != Some(tree.removal_epoch())` o `dirty`.
    ///    Si no, es O(1) y devuelve `Ok(0)`.
    /// 4. Tras una poda: `synced = Some(epoch)` y `dirty = false`.
    /// 5. Si la época está saturada (`u64::MAX`), `synced` queda en `None`: el
    ///    store no vuelve a considerarse sincronizado y cada llamada poda.
    ///
    /// # Errors
    ///
    /// [`ForeignSemanticTree`] si el store ya estaba asociado a otro árbol.
    pub fn sync_removals(&mut self, tree: &WidgetTree) -> Result<usize, ForeignSemanticTree> {
        if let Err(error) = self.check_tree_identity(tree) {
            log_foreign_tree(&error);
            return Err(error);
        }
        let epoch = tree.removal_epoch();
        let needs_prune = self.association.is_none() || self.synced != Some(epoch) || self.dirty;
        if !needs_prune {
            return Ok(0);
        }
        Ok(self.prune_full(tree))
    }

    /// Borra TODAS las entradas y reasocia el store a `tree`.
    ///
    /// Conserva `next_node_id`: el contador no se reinicia, así que
    /// `reset_for` no vuelve a emitir un `NodeId` ya acuñado (mientras el
    /// asignador saturante no se agote). Deja `synced` en la época actual
    /// (`None` si está saturada) y `dirty = false`. No valida identidad: es la
    /// salida explícita al conflicto de árbol ajeno.
    pub fn reset_for(&mut self, tree: &WidgetTree) {
        self.entries.clear();
        self.association = Some(tree.id());
        let epoch = tree.removal_epoch();
        self.synced = if epoch == u64::MAX { None } else { Some(epoch) };
        self.dirty = false;
    }

    /// Árbol al que el store está asociado, si ya se sincronizó alguna vez.
    #[must_use]
    pub fn association(&self) -> Option<crate::tree::TreeId> {
        self.association
    }

    /// Valida la identidad del árbol asociado antes de cualquier efecto.
    fn check_tree_identity(&self, tree: &WidgetTree) -> Result<(), ForeignSemanticTree> {
        match self.association {
            Some(store) if store != tree.id() => Err(ForeignSemanticTree {
                store,
                tree: tree.id(),
            }),
            _ => Ok(()),
        }
    }

    /// Poda completa: conserva lo que `tree.contains`, asocia, actualiza
    /// `synced`/`dirty` y cuenta la pasada en tests.
    fn prune_full(&mut self, tree: &WidgetTree) -> usize {
        self.association = Some(tree.id());
        let before = self.entries.len();
        self.entries.retain(|id, _| tree.contains(*id));
        let removed = before - self.entries.len();
        self.dirty = false;
        let epoch = tree.removal_epoch();
        self.synced = if epoch == u64::MAX { None } else { Some(epoch) };
        #[cfg(test)]
        {
            self.full_prunes += 1;
        }
        removed
    }

    /// Metadata vigente de `id`, si está instalada.
    #[must_use]
    pub fn semantic(&self, id: WidgetId) -> Option<&SemanticInfo> {
        self.entries.get(&id).map(|entry| &entry.info)
    }

    /// `NodeId` de AccessKit asignado a `id`, si tiene metadata instalada.
    ///
    /// Útil para que un adaptador resuelva el nodo enfocado o para tests; la
    /// proyección devuelve el mismo mapeo.
    #[must_use]
    pub fn node_id(&self, id: WidgetId) -> Option<NodeId> {
        self.entries.get(&id).map(|entry| entry.node_id)
    }

    /// Resuelve un nodo de AccessKit a su widget vivo. Los ids desconocidos,
    /// incluido el nodo raíz sintético, se ignoran.
    #[must_use]
    pub fn widget_id(&self, node_id: NodeId, tree: &WidgetTree) -> Option<WidgetId> {
        self.entries.iter().find_map(|(widget, entry)| {
            (entry.node_id == node_id && tree.contains(*widget)).then_some(*widget)
        })
    }

    /// Enruta las acciones que el engine puede ejecutar directamente.
    ///
    /// `Click` usa el dispatcher normal del árbol y `Focus` su política de
    /// foco habitual. Las acciones para editores se delegan al control dueño
    /// del valor (`ui`), evitando duplicar su estado o su ruta `on_change`.
    /// IDs desconocidos, muertos o acciones no soportadas devuelven `false`.
    pub fn route_action(&self, tree: &mut WidgetTree, node_id: NodeId, action: Action) -> bool {
        self.route_action_with_value(tree, node_id, action, None)
    }

    /// Enruta también el payload textual de `SetValue` por `on_change`.
    pub fn route_action_with_value(
        &self,
        tree: &mut WidgetTree,
        node_id: NodeId,
        action: Action,
        value: Option<&str>,
    ) -> bool {
        let Some(widget) = self.widget_id(node_id, tree) else {
            return false;
        };
        // Acción emitida contra una proyección anterior: el nodo ya no se ve.
        if tree.is_display_hidden(widget) {
            return false;
        }
        match action {
            Action::Click => tree.try_invoke_on_click(widget),
            Action::Focus => {
                tree.set_focus(Some(widget));
                let focused = tree.focused() == Some(widget);
                let rect = tree
                    .layout(widget)
                    .map(|layout| [0.0, 0.0, layout.size.width, layout.size.height]);
                let revealed = rect.is_some_and(|rect| {
                    tree.ensure_rect_visible(
                        widget,
                        rect,
                        crate::tree::RevealOptions { margin: 0.0 },
                    )
                });
                focused || revealed
            }
            Action::Blur if tree.focused() == Some(widget) => {
                tree.set_focus(None);
                true
            }
            Action::ScrollDown | Action::ScrollUp | Action::ScrollLeft | Action::ScrollRight => {
                if !tree.scrollable(widget) {
                    return false;
                }
                let before = tree.scroll_offset(widget);
                let page = tree
                    .layout(widget)
                    .map(|layout| [layout.size.width, layout.size.height])
                    .unwrap_or([48.0, 48.0]);
                let delta = match action {
                    Action::ScrollDown => [0.0, page[1]],
                    Action::ScrollUp => [0.0, -page[1]],
                    Action::ScrollLeft => [-page[0], 0.0],
                    Action::ScrollRight => [page[0], 0.0],
                    _ => unreachable!(),
                };
                tree.scroll_by(widget, delta[0], delta[1]);
                tree.scroll_offset(widget) != before
            }
            Action::ScrollIntoView => {
                let Some(rect) = tree
                    .layout(widget)
                    .map(|layout| [0.0, 0.0, layout.size.width, layout.size.height])
                else {
                    return false;
                };
                tree.ensure_rect_visible(widget, rect, crate::tree::RevealOptions { margin: 0.0 })
            }
            Action::SetValue => {
                let Some(raw) = value else {
                    return false;
                };
                if let Some(info) = self.entries.get(&widget).map(|entry| &entry.info)
                    && info.role == SemanticRole::Slider
                {
                    let Ok(next) = raw.parse::<f64>() else {
                        return false;
                    };
                    if !next.is_finite() {
                        return false;
                    }
                    let min = info.min_numeric_value.unwrap_or(f64::NEG_INFINITY);
                    let max = info.max_numeric_value.unwrap_or(f64::INFINITY);
                    return tree
                        .dispatch_accessibility_value(widget, &next.clamp(min, max).to_string());
                }
                tree.dispatch_accessibility_value(widget, raw)
            }
            Action::Increment | Action::Decrement => {
                let Some(info) = self.entries.get(&widget).map(|entry| &entry.info) else {
                    return false;
                };
                if info.role != SemanticRole::Slider {
                    return false;
                }
                let (Some(current), Some(min), Some(max)) = (
                    info.numeric_value,
                    info.min_numeric_value,
                    info.max_numeric_value,
                ) else {
                    return false;
                };
                let step = info.numeric_value_step.unwrap_or(1.0);
                let next = match action {
                    Action::Increment => (current + step).min(max),
                    Action::Decrement => (current - step).max(min),
                    _ => unreachable!(),
                };
                if next == current {
                    return false;
                }
                tree.dispatch_accessibility_value(widget, &next.to_string())
            }
            _ => false,
        }
    }

    /// Número de entradas (incluidas las huérfanas de widgets eliminados
    /// mientras el dueño no llame a [`Self::retain_live`]).
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// ¿Store sin entradas?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Handle clonable al [`SemanticStore`] compartido del hilo UI.
///
/// # Modelo de propiedad
///
/// El handle envuelve un **único** `Rc<RefCell<SemanticStore>>` privado. Los
/// clones comparten ESE store (no copian entradas ni `NodeId`): escribir por un
/// clone es visible por todos y [`Self::retain_live`] poda la misma tabla. Es
/// el tipo que viaja en [`crate::config::RuntimeOptions::with_semantics`] para
/// conectar la metadata opt-in con la proyección de accesibilidad del motor.
///
/// No es `Send` ni `Sync` (el store contiene `Rc`): debe usarse en el hilo UI,
/// igual que el árbol y el resto del estado del motor. No hay registro global:
/// cada app decide si crea un handle. Un `Arc<Mutex<_>>` interno solo permite
/// que los bindings encolen metadata; el store continúa siendo local al hilo UI.
///
/// # Préstamos
///
/// El interior es un [`RefCell`], así que los préstamos son **cortos y no
/// reentrantes**:
///
/// * [`Self::with_store`] presta el store en solo lectura. Se permiten lecturas
///   anidadas mientras el cierre exterior solo lea.
/// * [`Self::with_store_mut`] presta el store en exclusiva. Dentro de su
///   cierre NO se puede volver a entrar en el store (ni lectura ni escritura).
/// * El cierre NO puede devolver referencias al store: el préstamo termina al
///   volver de `with_store`/`with_store_mut`. Devuelve valores owned (copias,
///   `NodeId`, `bool`, etc.) o clona el dato dentro del cierre.
///
/// Si se viola ese contrato, [`RefCell`] **paniquea** (`already borrowed` /
/// `already mutably borrowed`). El engine no captura ese panic: es un bug de
/// uso, no una ruta de entrada externa. El cierre debe ser corto y no conservar
/// el préstamo (no se exponen `Ref`/`RefMut` públicos).
///
/// # Ejemplo
///
/// ```
/// use engine::semantics::{SemanticInfo, SemanticRole, SemanticsHandle};
/// use engine::taffy::prelude::Style;
/// use engine::tree::{Paint, WidgetTree};
///
/// let handle = SemanticsHandle::new();
/// let clone = handle.clone();
/// let mut tree = WidgetTree::new();
/// let button = tree.create_widget(None, Style::default(), Paint::None);
///
/// handle.with_store_mut(|store| {
///     store.set_semantic(button, SemanticInfo::new(SemanticRole::Button, "Save"));
/// });
/// let label = clone.with_store(|store| {
///     store.semantic(button).map(|info| info.label.clone())
/// });
/// assert_eq!(label.as_deref(), Some("Save"));
/// ```
#[derive(Clone, Default)]
pub struct SemanticsHandle {
    /// Único store compartido por todos los clones del handle.
    store: Rc<RefCell<SemanticStore>>,
    published: Rc<RefCell<Option<TreeUpdate>>>,
    previous: Rc<RefCell<Option<TreeUpdate>>>,
    pending_text: Rc<RefCell<HashMap<WidgetId, String>>>,
    pending_semantics: Arc<Mutex<HashMap<WidgetId, SemanticInfo>>>,
}

/// Emisor `Send + Sync` para actualizar semántica desde un binding reactivo.
///
/// El store sigue siendo local al hilo UI; el emisor solo encola el último
/// valor y `SemanticsHandle` lo aplica al entrar/salir de `with_store`.
#[derive(Clone, Default)]
pub struct SemanticUpdateSink {
    pending: Arc<Mutex<HashMap<WidgetId, SemanticInfo>>>,
}

impl SemanticUpdateSink {
    /// Encola el reemplazo de metadata semántica de un widget.
    pub fn set_semantic(&self, id: WidgetId, info: SemanticInfo) {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, info);
    }
}

impl SemanticsHandle {
    /// Crea un handle con un [`SemanticStore`] vacío.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Indica si `id` está marcado `secure`. A diferencia de
    /// [`Self::with_store`], no paniquea durante un préstamo mutable: en ese
    /// caso devuelve `false`.
    #[must_use]
    pub fn is_secure(&self, id: WidgetId) -> bool {
        self.store
            .try_borrow()
            .is_ok_and(|store| store.semantic(id).is_some_and(|info| info.secure))
    }

    /// Ejecuta `f` con acceso de solo lectura al store compartido.
    ///
    /// Permite lecturas anidadas (otro `with_store` dentro del cierre). Paniquea
    /// si en ese momento hay un préstamo mutable activo: ver el contrato de
    /// préstamos del tipo.
    pub fn with_store<R>(&self, f: impl FnOnce(&SemanticStore) -> R) -> R {
        self.flush_pending_text();
        self.flush_pending_semantics();
        let result = f(&self.store.borrow());
        self.flush_pending_text();
        self.flush_pending_semantics();
        result
    }

    /// Ejecuta `f` con acceso exclusivo al store compartido.
    ///
    /// Dentro del cierre no se puede reentrar en el store (ni `with_store` ni
    /// `with_store_mut`): [`RefCell`] paniqueará. Mantén el cierre corto y sin
    /// llamadas que vuelvan a este handle.
    pub fn with_store_mut<R>(&self, f: impl FnOnce(&mut SemanticStore) -> R) -> R {
        self.flush_pending_text();
        self.flush_pending_semantics();
        let result = f(&mut self.store.borrow_mut());
        self.flush_pending_text();
        self.flush_pending_semantics();
        result
    }

    /// Instala metadata semántica incluso durante el enrutamiento reentrante
    /// de una acción AccessKit, cuando el store puede estar prestado.
    ///
    /// Si el store está ocupado, el reemplazo se difiere hasta el final del
    /// `with_store`/`with_store_mut` exterior.
    pub fn set_semantic(&self, id: WidgetId, info: SemanticInfo) {
        if let Ok(mut store) = self.store.try_borrow_mut() {
            store.set_semantic(id, info);
        } else {
            self.pending_semantics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(id, info);
        }
    }

    /// Devuelve un emisor seguro para capturar desde callbacks `Send + Sync`.
    #[must_use]
    pub fn update_sink(&self) -> SemanticUpdateSink {
        SemanticUpdateSink {
            pending: Arc::clone(&self.pending_semantics),
        }
    }

    /// Actualiza el valor incluso durante el enrutamiento reentrante de una
    /// acción accesible, cuando el store ya está prestado.
    pub fn set_text_value(&self, id: WidgetId, value: &str) {
        if let Ok(mut store) = self.store.try_borrow_mut() {
            store.set_text_value(id, value);
        } else if self
            .store
            .try_borrow()
            .ok()
            .and_then(|s| s.semantic(id).map(|i| i.secure))
            != Some(true)
        {
            self.pending_text.borrow_mut().insert(id, value.to_owned());
        }
    }

    fn flush_pending_text(&self) {
        let Ok(mut store) = self.store.try_borrow_mut() else {
            return;
        };
        for (id, value) in self.pending_text.borrow_mut().drain() {
            store.set_text_value(id, &value);
        }
    }

    fn flush_pending_semantics(&self) {
        let Ok(mut store) = self.store.try_borrow_mut() else {
            return;
        };
        let pending = {
            let mut pending = self
                .pending_semantics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut *pending)
        };
        for (id, info) in pending {
            store.set_semantic(id, info);
        }
    }

    /// Guarda la última proyección publicada por el runner.
    pub fn publish(&self, update: TreeUpdate) {
        *self.published.borrow_mut() = Some(update);
    }

    /// Sincroniza bajas, proyecta el árbol vigente y publica el update.
    /// El runner lo llama solo cuando su dirty tracking detecta mutaciones.
    pub fn publish_tree(&self, tree: &WidgetTree) -> TreeUpdate {
        let _ = self.try_sync_removals(tree);
        let complete = self.with_store(|store| project_semantics(tree, store));
        let delta = {
            let mut previous = self.previous.borrow_mut();
            let delta = previous.as_ref().map_or_else(
                || complete.clone(),
                |old| {
                    let old_nodes: HashMap<_, _> =
                        old.nodes.iter().map(|(id, node)| (id, node)).collect();
                    TreeUpdate {
                        nodes: complete
                            .nodes
                            .iter()
                            .filter(|(id, node)| old_nodes.get(id).is_none_or(|old| *old != node))
                            .cloned()
                            .collect(),
                        tree: None,
                        tree_id: complete.tree_id,
                        focus: complete.focus,
                    }
                },
            );
            *previous = Some(complete);
            delta
        };
        self.publish(delta.clone());
        delta
    }

    /// Revisión de metadata semántica; permite al runner detectar cambios
    /// aunque el árbol visual no haya cambiado.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.with_store(SemanticStore::revision)
    }

    /// Clona la última proyección publicada, si el runner ya procesó un frame.
    #[must_use]
    pub fn latest_update(&self) -> Option<TreeUpdate> {
        self.published.borrow().clone()
    }

    /// Poda las entradas muertas del store compartido.
    ///
    /// Delega en [`SemanticStore::retain_live`]: retira las entradas cuyos
    /// widgets ya no están vivos en `tree` y devuelve cuántas retiró. Aplica el
    /// mismo contrato de préstamo exclusivo que [`Self::with_store_mut`].
    pub fn retain_live(&self, tree: &WidgetTree) -> usize {
        self.with_store_mut(|store| store.retain_live(tree))
    }

    /// Sincroniza las eliminaciones del store compartido sin entrar en pánico
    /// si el store está prestado.
    ///
    /// Devuelve `None` cuando ya hay un préstamo exclusivo activo (p. ej.
    /// dentro de [`Self::with_store_mut`]): no hace nada y la próxima llamada
    /// lo reintenta. Si no, devuelve el resultado de
    /// [`SemanticStore::sync_removals`], incluido el `Err` de árbol ajeno.
    pub fn try_sync_removals(
        &self,
        tree: &WidgetTree,
    ) -> Option<Result<usize, ForeignSemanticTree>> {
        let mut store = self.store.try_borrow_mut().ok()?;
        Some(store.sync_removals(tree))
    }
}

/// Proyecta el árbol vivo + la metadata del store a un `TreeUpdate` completo.
///
/// Reglas:
/// * DFS pre-orden desde [`WidgetTree::root`]; un subárbol `Display::None` no
///   se proyecta (ni él ni sus descendientes).
/// * Solo participan widgets VIVOS (`tree.contains`) y con entrada en
///   `store`; las entradas huérfanas se ignoran.
/// * El padre semántico de un widget es su ancestro semántico más cercano; si
///   no existe, cuelga de [`ROOT_NODE_ID`].
/// * `bounds` = rect absoluto en px lógicos, con el mismo desplazamiento por
///   scroll que `build_scene` (origen del padre `−scroll_offset`). Sin layout
///   computado todavía, el nodo se emite SIN bounds.
/// * `focus` = widget enfocado si está proyectado; si no, [`ROOT_NODE_ID`]
///   (contrato de AccessKit: `focus` siempre apunta a un nodo del árbol).
/// * `tree = Some(TreeInfo)` siempre (update completo; ver el módulo).
#[must_use]
pub fn project_semantics(tree: &WidgetTree, store: &SemanticStore) -> TreeUpdate {
    let active_modal = store.entries.iter().find_map(|(widget, entry)| {
        (entry.info.modal && tree.contains(*widget)).then_some(*widget)
    });
    let mut modal_path = HashMap::new();
    if let Some(modal) = active_modal {
        let mut cursor = Some(modal);
        while let Some(id) = cursor {
            modal_path.insert(id, ());
            cursor = tree.parent(id);
        }
    }
    let mut projection = Projection {
        tree,
        store,
        active_modal,
        modal_path,
        in_modal: false,
        nodes: Vec::new(),
        included: HashMap::new(),
    };

    let root_children = match tree.root() {
        Some(root) => projection.visit(root, [0.0, 0.0]),
        None => Vec::new(),
    };

    // La raíz sintética representa la ventana anfitriona. Usar un contenedor
    // genérico aquí hace que Android lo publique como un control virtual
    // focusable vacío (bounds por defecto 1×1) además de los hijos reales.
    let mut root_node = Node::new(Role::Window);
    root_node.set_children(root_children);
    let mut nodes = Vec::with_capacity(projection.nodes.len() + 1);
    nodes.push((ROOT_NODE_ID, root_node));
    nodes.extend(projection.nodes);

    let focus = tree
        .focused()
        .and_then(|id| projection.included.get(&id).copied())
        .or_else(|| active_modal.and_then(|id| projection.included.get(&id).copied()))
        .unwrap_or(ROOT_NODE_ID);

    TreeUpdate {
        nodes,
        tree: Some(TreeInfo {
            root: ROOT_NODE_ID,
            toolkit_name: Some("engine".to_string()),
            toolkit_version: Some(env!("CARGO_PKG_VERSION").to_string()),
        }),
        tree_id: TreeId::ROOT,
        focus,
    }
}

/// Estado mutable del recorrido de proyección.
struct Projection<'a> {
    tree: &'a WidgetTree,
    store: &'a SemanticStore,
    active_modal: Option<WidgetId>,
    modal_path: HashMap<WidgetId, ()>,
    in_modal: bool,
    /// Nodos en pre-orden (padre antes que hijos).
    nodes: Vec<(NodeId, Node)>,
    /// Widget proyectado → `NodeId` (para resolver `focus`).
    included: HashMap<WidgetId, NodeId>,
}

impl Projection<'_> {
    /// Visita `id` y devuelve los `NodeId` semánticos que deben colgar del
    /// ancestro semántico más cercano.
    ///
    /// Si `id` no tiene metadata, es un "pass-through": devuelve los ids de
    /// sus descendientes semánticos directamente al llamador, de modo que
    /// ningún nodo queda huérfano en la proyección.
    fn visit(&mut self, id: WidgetId, origin: [f32; 2]) -> Vec<NodeId> {
        // `id` viene del recorrido del árbol, así que no es obsoleto; aun así
        // `contains` documenta la intención y protege contra árboles mutados
        // por un handler reentrante (v1: no soportado, pero degradamos a
        // "no proyectar" en vez de paniquear).
        if !self.tree.contains(id) {
            return Vec::new();
        }

        let was_in_modal = self.in_modal;
        if !self.in_modal
            && let Some(active_modal) = self.active_modal
        {
            if id == active_modal {
                self.in_modal = true;
            } else if !self.modal_path.contains_key(&id) {
                return Vec::new();
            }
        }

        let (display, children, scrollable, scroll_offset, geometry) = {
            let data = self.tree.widget_data(id);
            (
                data.style().display,
                data.children().to_vec(),
                data.scrollable(),
                data.scroll_offset(),
                data.layout()
                    .map(|layout| (layout.size.width, layout.size.height)),
            )
        };

        if display == Display::None {
            self.in_modal = was_in_modal;
            return Vec::new();
        }

        // Usa la misma acumulación canónica que el renderer: además de
        // locations relativas, contempla scroll ancestors y Position::Fixed.
        // `origin` solo se conserva como fallback antes del primer layout.
        let absolute = self
            .tree
            .absolute_rect(id)
            .map(|rect| [rect[0], rect[1]])
            .unwrap_or_else(|| match self.tree.layout(id) {
                Some(layout) => [origin[0] + layout.location.x, origin[1] + layout.location.y],
                None => origin,
            });

        let mut node_index = None;
        let mut node_id = None;
        if let Some(entry) = self.store.entries.get(&id) {
            let info = &entry.info;
            // Text se publica como Role::Label con su contenido en `value`:
            // accesskit_android 0.9 (`node.rs:85`) usa `value` como
            // contentDescription de los Label, y su filtro descarta los
            // GenericContainer hoja, así que no usar ese rol para texto.
            let mut node = Node::new(info.role.accesskit_role());
            let label = if info.dynamic_label {
                match self.tree.paint(id) {
                    crate::tree::Paint::Text { content, .. } => content.clone(),
                    _ => info.label.clone(),
                }
            } else {
                info.label.clone()
            };
            node.set_label(label.clone());
            if info.role == SemanticRole::Text {
                let text = match self.tree.paint(id) {
                    crate::tree::Paint::Text { content, .. } => content.clone(),
                    _ => label,
                };
                node.set_value(text);
            }
            if let Some(value) = &info.value
                && !info.secure
            {
                node.set_value(value.clone());
            }
            if let Some(placeholder) = &info.placeholder {
                node.set_placeholder(placeholder.clone());
            }
            if let Some(description) = &info.description {
                node.set_description(description.clone());
            }
            match info.role {
                SemanticRole::Button | SemanticRole::Checkbox | SemanticRole::Switch => {
                    node.add_action(Action::Click);
                    node.add_action(Action::Focus);
                }
                SemanticRole::Slider => {
                    node.add_action(Action::Focus);
                    node.add_action(Action::Increment);
                    node.add_action(Action::Decrement);
                    node.add_action(Action::SetValue);
                    if let Some(value) = info.numeric_value {
                        node.set_numeric_value(value);
                    }
                    if let Some(value) = info.min_numeric_value {
                        node.set_min_numeric_value(value);
                    }
                    if let Some(value) = info.max_numeric_value {
                        node.set_max_numeric_value(value);
                    }
                    if let Some(value) = info.numeric_value_step {
                        node.set_numeric_value_step(value);
                    }
                }
                SemanticRole::TextField => {
                    node.add_action(Action::Focus);
                    node.add_action(Action::SetValue);
                }
                SemanticRole::ScrollView => {
                    node.add_action(Action::ScrollDown);
                    node.add_action(Action::ScrollUp);
                    node.add_action(Action::ScrollLeft);
                    node.add_action(Action::ScrollRight);
                    node.add_child_action(Action::ScrollIntoView);
                    if geometry.is_some() {
                        let max = self.tree.scroll_max(id);
                        let offset = self.tree.scroll_offset(id);
                        node.set_scroll_x(f64::from(offset[0]));
                        node.set_scroll_x_min(0.0);
                        node.set_scroll_x_max(f64::from(max[0]));
                        node.set_scroll_y(f64::from(offset[1]));
                        node.set_scroll_y_min(0.0);
                        node.set_scroll_y_max(f64::from(max[1]));
                    }
                }
                _ => {}
            }
            if info.modal {
                node.set_modal();
            }
            if let Some(checked) = info.checked {
                node.set_toggled(if checked {
                    Toggled::True
                } else {
                    Toggled::False
                });
            }
            if info.disabled {
                node.set_disabled();
            }
            if let Some((width, height)) = geometry {
                node.set_bounds(Rect::new(
                    f64::from(absolute[0]),
                    f64::from(absolute[1]),
                    f64::from(absolute[0] + width),
                    f64::from(absolute[1] + height),
                ));
            }
            self.nodes.push((entry.node_id, node));
            node_index = Some(self.nodes.len() - 1);
            node_id = Some(entry.node_id);
            self.included.insert(id, entry.node_id);
        }

        // Mismo desplazamiento que `WidgetTree::emit_widget`: el contenido de
        // un scrolleable se traslada por `−scroll_offset`.
        let child_origin = if scrollable {
            [
                absolute[0] - scroll_offset[0],
                absolute[1] - scroll_offset[1],
            ]
        } else {
            absolute
        };

        let mut semantic_children = Vec::new();
        for child in children {
            semantic_children.extend(self.visit(child, child_origin));
        }

        let result = match (node_index, node_id) {
            (Some(index), Some(node_id)) => {
                self.nodes[index].1.set_children(semantic_children);
                vec![node_id]
            }
            _ => semantic_children,
        };
        self.in_modal = was_in_modal;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::taffy::prelude::{Size, Style, length};
    use crate::tree::Paint;

    #[test]
    fn scales_screen_bounds_in_physical_coordinates() {
        let mut node = Node::new(Role::Label);
        node.set_bounds(Rect::new(24.0, 73.0, 72.0, 121.0));
        let mut update = TreeUpdate {
            nodes: vec![(NodeId(2), node)],
            tree: None,
            tree_id: TreeId::ROOT,
            focus: NodeId(2),
        };

        scale_tree_update_bounds(&mut update, 3.0, [0.0, 0.0]);

        let bounds = update.nodes[0].1.bounds().unwrap();
        assert_eq!(
            (bounds.x0, bounds.y0, bounds.x1, bounds.y1),
            (72.0, 219.0, 216.0, 363.0)
        );
    }

    #[test]
    fn scales_bounds_at_retina_and_android_density() {
        for scale in [2.0, 2.625] {
            let mut node = Node::new(Role::Label);
            node.set_bounds(Rect::new(24.0, 48.0, 72.0, 96.0));
            let mut update = TreeUpdate {
                nodes: vec![(NodeId(2), node)],
                tree: None,
                tree_id: TreeId::ROOT,
                focus: NodeId(2),
            };
            scale_tree_update_bounds(&mut update, scale, [0.0, 0.0]);
            let bounds = update.nodes[0].1.bounds().unwrap();
            assert_eq!(
                (bounds.x0, bounds.y0, bounds.x1, bounds.y1),
                (24.0 * scale, 48.0 * scale, 72.0 * scale, 96.0 * scale)
            );
        }
    }

    /// Árbol mínimo con raíz sin semántica.
    fn empty_tree() -> (WidgetTree, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        (tree, root)
    }

    /// Busca un nodo proyectado por label (primer match).
    fn find_labeled<'a>(update: &'a TreeUpdate, label: &str) -> Option<(NodeId, &'a Node)> {
        update
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label))
            .map(|(id, node)| (*id, node))
    }

    fn hidden_style() -> Style {
        Style {
            display: Display::None,
            ..Style::default()
        }
    }

    #[test]
    fn project_maps_roles_and_names() {
        let (mut tree, root) = empty_tree();
        let save = tree.create_widget(Some(root), Style::default(), Paint::None);
        let mut store = SemanticStore::new();
        store.set_semantic(root, SemanticInfo::new(SemanticRole::Container, "App"));
        store.set_semantic(save, SemanticInfo::new(SemanticRole::Button, "Save"));

        let update = project_semantics(&tree, &store);

        let (app_id, app) = find_labeled(&update, "App").expect("nodo App");
        let (save_id, save_node) = find_labeled(&update, "Save").expect("nodo Save");
        assert_eq!(app.role(), Role::GenericContainer);
        assert_eq!(save_node.role(), Role::Button);
        // "App" es el primer nivel semántico: cuelga de la raíz sintética.
        let synthetic_root = &update.nodes[0];
        assert_eq!(synthetic_root.0, ROOT_NODE_ID);
        assert_eq!(synthetic_root.1.children(), &[app_id]);
        // Y "Save" cuelga de "App" (ancestro semántico más cercano).
        assert_eq!(app.children(), &[save_id]);
        assert_eq!(
            update.tree.as_ref().map(|info| info.root),
            Some(ROOT_NODE_ID)
        );
        assert_eq!(update.tree_id, TreeId::ROOT);
    }

    #[test]
    fn project_maps_switch_role_toggle_state_and_actions() {
        let (mut tree, root) = empty_tree();
        let switch = tree.create_widget(Some(root), Style::default(), Paint::None);
        let mut store = SemanticStore::new();
        store.set_semantic(
            switch,
            SemanticInfo::new(SemanticRole::Switch, "Wi-Fi").with_checked(true),
        );

        let update = project_semantics(&tree, &store);
        let (_, node) = find_labeled(&update, "Wi-Fi").expect("nodo Switch");
        assert_eq!(node.role(), Role::Switch);
        assert_eq!(node.toggled(), Some(Toggled::True));
        assert!(node.supports_action(Action::Click));
        assert!(node.supports_action(Action::Focus));
    }

    #[test]
    fn slider_projects_numeric_range_and_routes_accessibility_actions() {
        let (mut tree, root) = empty_tree();
        let slider = tree.create_widget(Some(root), Style::default(), Paint::None);
        let observed = Rc::new(RefCell::new(Vec::new()));
        let output = Rc::clone(&observed);
        tree.add_change_listener_with_phase(
            slider,
            crate::ListenerPhase::Component,
            Box::new(move |_tree, _id, value| output.borrow_mut().push(value.to_owned())),
        );

        let mut store = SemanticStore::new();
        store.set_semantic(
            slider,
            SemanticInfo::new(SemanticRole::Slider, "Volumen")
                .with_numeric_range(4.0, 0.0, 10.0, 0.5),
        );
        let update = project_semantics(&tree, &store);
        let (node_id, node) = find_labeled(&update, "Volumen").expect("nodo Slider");
        assert_eq!(node.role(), Role::Slider);
        assert_eq!(node.numeric_value(), Some(4.0));
        assert_eq!(node.min_numeric_value(), Some(0.0));
        assert_eq!(node.max_numeric_value(), Some(10.0));
        assert_eq!(node.numeric_value_step(), Some(0.5));
        assert!(node.supports_action(Action::Increment));
        assert!(node.supports_action(Action::Decrement));
        assert!(node.supports_action(Action::SetValue));

        assert!(store.route_action(&mut tree, node_id, Action::Increment));
        assert_eq!(*observed.borrow(), ["4.5"]);
        assert!(store.route_action_with_value(&mut tree, node_id, Action::SetValue, Some("99"),));
        assert_eq!(*observed.borrow(), ["4.5", "10"]);
        assert!(!store.route_action_with_value(&mut tree, node_id, Action::SetValue, Some("NaN"),));
    }

    #[test]
    fn project_skips_dead_and_hidden() {
        let (mut tree, root) = empty_tree();
        let visible = tree.create_widget(Some(root), Style::default(), Paint::None);
        let hidden = tree.create_widget(Some(root), hidden_style(), Paint::None);
        let dead = tree.create_widget(Some(root), Style::default(), Paint::None);
        let mut store = SemanticStore::new();
        store.set_semantic(visible, SemanticInfo::new(SemanticRole::Text, "Visible"));
        store.set_semantic(hidden, SemanticInfo::new(SemanticRole::Text, "Hidden"));
        store.set_semantic(dead, SemanticInfo::new(SemanticRole::Text, "Dead"));

        tree.remove(dead);
        assert!(store.semantic(dead).is_some(), "la entrada queda huérfana");

        let update = project_semantics(&tree, &store);
        assert!(find_labeled(&update, "Visible").is_some());
        assert!(find_labeled(&update, "Hidden").is_none());
        assert!(find_labeled(&update, "Dead").is_none());
        // Raíz sintética + el único nodo vivo con semántica.
        assert_eq!(update.nodes.len(), 2);
        assert_eq!(update.focus, ROOT_NODE_ID);
    }

    #[test]
    fn project_reports_focus_if_semantic() {
        let (mut tree, root) = empty_tree();
        let go = tree.create_widget(Some(root), Style::default(), Paint::None);
        let mut store = SemanticStore::new();
        store.set_semantic(go, SemanticInfo::new(SemanticRole::Button, "Go"));
        tree.set_focusable(go, true);

        tree.set_focus(Some(go));
        let update = project_semantics(&tree, &store);
        let (go_id, _) = find_labeled(&update, "Go").expect("nodo Go");
        assert_eq!(update.focus, go_id);

        // Foco sobre un widget SIN semántica: contrato de AccessKit ⇒ raíz.
        let plain = tree.create_widget(Some(root), Style::default(), Paint::None);
        tree.set_focusable(plain, true);
        tree.set_focus(Some(plain));
        let update = project_semantics(&tree, &store);
        assert_eq!(update.focus, ROOT_NODE_ID);
    }

    #[test]
    fn project_maps_checked_and_disabled() {
        let (mut tree, root) = empty_tree();
        let check = tree.create_widget(Some(root), Style::default(), Paint::None);
        let mut store = SemanticStore::new();
        store.set_semantic(
            check,
            SemanticInfo::new(SemanticRole::Checkbox, "Remember me")
                .with_checked(true)
                .with_value("on")
                .with_disabled(true),
        );

        let update = project_semantics(&tree, &store);
        let (_, node) = find_labeled(&update, "Remember me").expect("nodo checkbox");
        assert_eq!(node.role(), Role::CheckBox);
        assert_eq!(node.toggled(), Some(Toggled::True));
        assert_eq!(node.value(), Some("on"));
        assert!(node.is_disabled());
    }

    #[test]
    fn store_is_opt_in() {
        let (mut tree, root) = empty_tree();
        let child = tree.create_widget(Some(root), Style::default(), Paint::None);
        let store = SemanticStore::new();

        let update = project_semantics(&tree, &store);
        // Sin metadata no hay nodos de contenido: solo la raíz sintética.
        assert_eq!(update.nodes.len(), 1);
        assert_eq!(update.nodes[0].0, ROOT_NODE_ID);
        assert_eq!(update.nodes[0].1.role(), Role::Window);
        assert!(update.nodes[0].1.children().is_empty());
        assert_eq!(update.focus, ROOT_NODE_ID);
        assert!(update.tree.is_some());

        // El store no tocó el árbol.
        assert!(store.is_empty());
        assert!(store.semantic(child).is_none());
        assert!(store.node_id(child).is_none());
    }

    #[test]
    fn store_reuses_node_id_on_replace_and_clears() {
        let (mut tree, root) = empty_tree();
        let child = tree.create_widget(Some(root), Style::default(), Paint::None);
        let mut store = SemanticStore::new();

        store.set_semantic(child, SemanticInfo::new(SemanticRole::Button, "A"));
        let first = store.node_id(child).expect("node id asignado");
        assert_ne!(first, ROOT_NODE_ID);
        store.set_semantic(child, SemanticInfo::new(SemanticRole::Button, "B"));
        assert_eq!(
            store.node_id(child),
            Some(first),
            "reemplazar conserva el id"
        );

        store.clear_semantic(child);
        assert!(store.semantic(child).is_none());
        assert!(store.node_id(child).is_none());
        assert!(store.is_empty());

        let update = project_semantics(&tree, &store);
        assert_eq!(update.nodes.len(), 1);
    }

    #[test]
    fn project_bounds_are_absolute_logical_px() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let child = tree.create_widget(
            Some(root),
            Style {
                size: Size {
                    width: length(100.0),
                    height: length(50.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        tree.compute_layout(
            root,
            Size {
                width: 800.0,
                height: 600.0,
            },
        );

        let mut store = SemanticStore::new();
        store.set_semantic(child, SemanticInfo::new(SemanticRole::Container, "Box"));

        let update = project_semantics(&tree, &store);
        let (_, node) = find_labeled(&update, "Box").expect("nodo Box");
        assert_eq!(node.bounds(), Some(Rect::new(0.0, 0.0, 100.0, 50.0)));
    }

    #[test]
    fn project_bounds_follow_scroll_offset() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scroller = tree.create_widget(
            Some(root),
            Style {
                size: Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        let child = tree.create_widget(
            Some(scroller),
            Style {
                size: Size {
                    width: length(100.0),
                    height: length(300.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(scroller, true);
        tree.compute_layout(
            root,
            Size {
                width: 800.0,
                height: 600.0,
            },
        );
        let mut store = SemanticStore::new();
        store.set_semantic(child, SemanticInfo::new(SemanticRole::Text, "Row"));

        let before = project_semantics(&tree, &store);
        let (_, before_node) = find_labeled(&before, "Row").expect("nodo Row antes de scroll");
        assert_eq!(before_node.bounds().unwrap().y0, 0.0);

        tree.set_scroll_offset(scroller, [0.0, 40.0]);
        let update = project_semantics(&tree, &store);
        let (_, node) = find_labeled(&update, "Row").expect("nodo Row");
        let bounds = node.bounds().expect("bounds del texto");
        assert_eq!(bounds.y0, -40.0);
        assert_eq!(bounds.height(), 300.0);
    }

    #[test]
    fn scroll_view_publishes_role_metrics_actions_and_scrolls_by_page() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scroller = tree.create_widget(
            Some(root),
            Style {
                size: Size {
                    width: length(100.0),
                    height: length(100.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        let child = tree.create_widget(
            Some(scroller),
            Style {
                size: Size {
                    width: length(100.0),
                    height: length(300.0),
                },
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(scroller, true);
        tree.compute_layout(
            root,
            Size {
                width: 200.0,
                height: 200.0,
            },
        );
        let mut store = SemanticStore::new();
        store.set_semantic(
            scroller,
            SemanticInfo::new(SemanticRole::ScrollView, "List"),
        );
        store.set_semantic(child, SemanticInfo::new(SemanticRole::Text, "Row"));

        let update = project_semantics(&tree, &store);
        let (scroll_id, node) = find_labeled(&update, "List").expect("nodo scroll");
        assert_eq!(node.role(), Role::ScrollView);
        assert!(node.supports_action(Action::ScrollDown));
        assert!(node.supports_action(Action::ScrollUp));
        assert!(node.child_supports_action(Action::ScrollIntoView));
        assert_eq!(node.scroll_y(), Some(0.0));
        assert_eq!(node.scroll_y_min(), Some(0.0));
        assert_eq!(node.scroll_y_max(), Some(200.0));

        let mut physical = update.clone();
        scale_tree_update_bounds(&mut physical, 2.625, [0.0, 0.0]);
        let (_, physical_scroll) = find_labeled(&physical, "List").expect("scroll físico");
        assert_eq!(physical_scroll.scroll_y_max(), Some(525.0));

        assert!(store.route_action(&mut tree, scroll_id, Action::ScrollDown));
        assert_eq!(tree.scroll_offset(scroller)[1], 100.0);
        assert!(store.route_action(&mut tree, scroll_id, Action::ScrollUp));
        assert_eq!(tree.scroll_offset(scroller)[1], 0.0);
    }

    #[test]
    fn retain_live_removes_exactly_the_dead_leaf() {
        let (mut tree, root) = empty_tree();
        let leaf = tree.create_widget(Some(root), Style::default(), Paint::None);
        let sibling = tree.create_widget(Some(root), Style::default(), Paint::None);
        let mut store = SemanticStore::new();
        store.set_semantic(root, SemanticInfo::new(SemanticRole::Container, "Root"));
        store.set_semantic(leaf, SemanticInfo::new(SemanticRole::Button, "Leaf"));
        store.set_semantic(sibling, SemanticInfo::new(SemanticRole::Text, "Sibling"));

        assert_eq!(store.retain_live(&tree), 0, "todos vivos: no retira nada");

        tree.remove(leaf);
        assert_eq!(store.retain_live(&tree), 1, "solo la hoja muerta");
        assert!(store.semantic(leaf).is_none());
        assert!(store.node_id(leaf).is_none());
        assert!(store.semantic(root).is_some());
        assert!(store.semantic(sibling).is_some());
        assert_eq!(store.len(), 2);
    }

    #[test]
    fn retain_live_removes_dead_subtree_and_nothing_else() {
        let (mut tree, root) = empty_tree();
        let branch = tree.create_widget(Some(root), Style::default(), Paint::None);
        let leaf_a = tree.create_widget(Some(branch), Style::default(), Paint::None);
        let leaf_b = tree.create_widget(Some(branch), Style::default(), Paint::None);
        let other = tree.create_widget(Some(root), Style::default(), Paint::None);
        let mut store = SemanticStore::new();
        for (id, label) in [
            (root, "Root"),
            (branch, "Branch"),
            (leaf_a, "LeafA"),
            (leaf_b, "LeafB"),
            (other, "Other"),
        ] {
            store.set_semantic(id, SemanticInfo::new(SemanticRole::Text, label));
        }

        tree.remove(branch);
        assert_eq!(
            store.retain_live(&tree),
            3,
            "branch y sus dos descendientes"
        );
        assert_eq!(store.len(), 2);
        assert!(store.semantic(root).is_some());
        assert!(store.semantic(other).is_some());
        for id in [branch, leaf_a, leaf_b] {
            assert!(store.semantic(id).is_none());
            assert!(store.node_id(id).is_none());
        }
    }

    #[test]
    fn retain_live_preserves_detached_widgets_when_root_is_removed() {
        let (mut tree, root) = empty_tree();
        let root_child = tree.create_widget(Some(root), Style::default(), Paint::None);
        let detached = tree.create_widget(Some(root), Style::default(), Paint::None);
        let detached_child = tree.create_widget(Some(detached), Style::default(), Paint::None);
        // Keep-alive deliberado: `detached` y su subárbol siguen VIVOS sin
        // padre y sin raíz tras el descolgue.
        tree.set_children(root, &[root_child]);
        assert_eq!(tree.parent(detached), None);

        let mut store = SemanticStore::new();
        store.set_semantic(root, SemanticInfo::new(SemanticRole::Container, "Root"));
        store.set_semantic(root_child, SemanticInfo::new(SemanticRole::Text, "Child"));
        store.set_semantic(
            detached,
            SemanticInfo::new(SemanticRole::Dialog, "Detached"),
        );
        store.set_semantic(
            detached_child,
            SemanticInfo::new(SemanticRole::Text, "DetachedChild"),
        );

        tree.remove(root);
        assert!(!tree.contains(root));
        assert!(!tree.contains(root_child));
        assert!(tree.contains(detached));
        assert!(tree.contains(detached_child));

        assert_eq!(store.retain_live(&tree), 2, "solo los ids del árbol caído");
        assert!(store.semantic(root).is_none());
        assert!(store.semantic(root_child).is_none());
        assert!(store.semantic(detached).is_some());
        assert!(store.semantic(detached_child).is_some());
    }

    #[test]
    fn retain_live_preserves_hidden_live_entries() {
        let (mut tree, root) = empty_tree();
        let hidden = tree.create_widget(Some(root), hidden_style(), Paint::None);
        let mut store = SemanticStore::new();
        store.set_semantic(hidden, SemanticInfo::new(SemanticRole::Text, "Hidden"));

        // Vivo pero oculto: la proyección lo omite, el store lo conserva.
        let update = project_semantics(&tree, &store);
        assert!(find_labeled(&update, "Hidden").is_none());
        assert_eq!(store.retain_live(&tree), 0);
        assert!(store.semantic(hidden).is_some());
    }

    #[test]
    fn retain_live_after_clear_empties_store_with_detached_widgets() {
        let (mut tree, root) = empty_tree();
        let detached = tree.create_widget(Some(root), Style::default(), Paint::None);
        let detached_child = tree.create_widget(Some(detached), Style::default(), Paint::None);
        tree.set_children(root, &[]);
        assert_eq!(tree.parent(detached), None);

        let mut store = SemanticStore::new();
        store.set_semantic(root, SemanticInfo::new(SemanticRole::Container, "Root"));
        store.set_semantic(
            detached,
            SemanticInfo::new(SemanticRole::Dialog, "Detached"),
        );
        store.set_semantic(
            detached_child,
            SemanticInfo::new(SemanticRole::Text, "DetachedChild"),
        );

        tree.clear();
        assert!(tree.is_empty());
        assert_eq!(store.retain_live(&tree), 3);
        assert!(store.is_empty());
    }

    #[test]
    fn retain_live_is_idempotent_and_keeps_survivor_node_ids() {
        let (mut tree, root) = empty_tree();
        let dead = tree.create_widget(Some(root), Style::default(), Paint::None);
        let alive = tree.create_widget(Some(root), Style::default(), Paint::None);
        let mut store = SemanticStore::new();
        store.set_semantic(root, SemanticInfo::new(SemanticRole::Container, "Root"));
        store.set_semantic(dead, SemanticInfo::new(SemanticRole::Button, "Dead"));
        store.set_semantic(alive, SemanticInfo::new(SemanticRole::Text, "Alive"));
        let root_id = store.node_id(root).expect("id de Root");
        let alive_id = store.node_id(alive).expect("id de Alive");

        tree.remove(dead);
        assert_eq!(store.retain_live(&tree), 1);
        assert_eq!(store.node_id(root), Some(root_id), "id vivo estable");
        assert_eq!(store.node_id(alive), Some(alive_id), "id vivo estable");

        assert_eq!(store.retain_live(&tree), 0, "segunda pasada sin cambios");
        assert_eq!(store.node_id(root), Some(root_id));
        assert_eq!(store.node_id(alive), Some(alive_id));
    }

    #[test]
    fn retain_live_does_not_reuse_ids_and_keeps_projection() {
        let (mut tree, root) = empty_tree();
        let dead = tree.create_widget(Some(root), Style::default(), Paint::None);
        let alive = tree.create_widget(Some(root), Style::default(), Paint::None);
        let mut store = SemanticStore::new();
        store.set_semantic(root, SemanticInfo::new(SemanticRole::Container, "Root"));
        store.set_semantic(dead, SemanticInfo::new(SemanticRole::Button, "Dead"));
        store.set_semantic(alive, SemanticInfo::new(SemanticRole::Text, "Alive"));
        let dead_id = store.node_id(dead).expect("id de Dead");

        tree.remove(dead);
        let before = project_semantics(&tree, &store);
        assert_eq!(store.retain_live(&tree), 1);
        let after = project_semantics(&tree, &store);
        assert_eq!(before, after, "podar muertos no cambia la proyección viva");

        // Un widget instalado tras la poda acuña un id NUEVO, no reutiliza el
        // del muerto (el contador sigue siendo monótono).
        let fresh = tree.create_widget(Some(root), Style::default(), Paint::None);
        store.set_semantic(fresh, SemanticInfo::new(SemanticRole::Button, "Fresh"));
        let fresh_id = store.node_id(fresh).expect("id de Fresh");
        assert_ne!(fresh_id, dead_id);
        assert!(fresh_id > dead_id);
        assert_eq!(
            store.semantic(alive).map(|info| info.label.as_str()),
            Some("Alive")
        );
    }

    #[test]
    fn handle_clones_share_writes_and_stable_node_ids() {
        let handle = SemanticsHandle::new();
        let clone = handle.clone();
        let (mut tree, root) = empty_tree();
        let child = tree.create_widget(Some(root), Style::default(), Paint::None);

        handle.with_store_mut(|store| {
            store.set_semantic(child, SemanticInfo::new(SemanticRole::Button, "A"));
        });
        let node_id = handle
            .with_store(|store| store.node_id(child))
            .expect("el handle asigna NodeId");
        assert_eq!(
            clone.with_store(|store| store.node_id(child)),
            Some(node_id),
            "los clones comparten la MISMA tabla de NodeId"
        );

        clone.with_store_mut(|store| {
            store.set_semantic(child, SemanticInfo::new(SemanticRole::Button, "B"));
        });
        assert_eq!(
            handle.with_store(|store| store.semantic(child).map(|info| info.label.clone())),
            Some(String::from("B")),
            "escribir por un clone es visible por el original"
        );
        assert_eq!(
            handle.with_store(|store| store.node_id(child)),
            Some(node_id),
            "reemplazar metadata conserva el NodeId a través del handle"
        );

        tree.remove(child);
        assert_eq!(clone.retain_live(&tree), 1);
        assert!(
            handle.with_store(SemanticStore::is_empty),
            "la poda de un clone vacía el store compartido"
        );
    }

    #[test]
    fn handle_allows_nested_reads() {
        let handle = SemanticsHandle::new();
        let (mut tree, root) = empty_tree();
        let child = tree.create_widget(Some(root), Style::default(), Paint::None);
        handle.with_store_mut(|store| {
            store.set_semantic(child, SemanticInfo::new(SemanticRole::Text, "Nested"));
        });

        handle.with_store(|store| {
            assert_eq!(store.len(), 1);
            handle.with_store(|nested| {
                assert_eq!(nested.len(), store.len(), "lectura/lectura anidada");
                assert_eq!(nested.semantic(child), store.semantic(child));
            });
        });
    }

    #[test]
    fn handle_rejects_reentrant_mutable_borrow() {
        let handle = SemanticsHandle::new();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            handle.with_store_mut(|_store| {
                // El contrato del tipo prohíbe reentrar en exclusiva.
                handle.with_store_mut(|_nested| {});
            });
        }));

        assert!(
            result.is_err(),
            "RefCell debe paniquear en reentrada mutable"
        );
        // El guard se libera durante el unwind: el handle sigue utilizable.
        assert_eq!(handle.with_store(SemanticStore::len), 0);
    }

    #[test]
    fn sync_is_o1_when_unchanged_and_prunes_when_dirty_or_removed() {
        let (mut tree, root) = empty_tree();
        let child = tree.create_widget(Some(root), Style::default(), Paint::None);
        let mut store = SemanticStore::new();
        store.set_semantic(root, SemanticInfo::new(SemanticRole::Container, "Root"));
        store.set_semantic(child, SemanticInfo::new(SemanticRole::Text, "Child"));

        // Primera sincronización: asocia y poda (completa).
        assert_eq!(store.sync_removals(&tree), Ok(0));
        assert_eq!(store.association(), Some(tree.id()));
        assert_eq!(store.full_prunes, 1);

        // Sin cambios: O(1), no recorre ni poda.
        assert_eq!(store.sync_removals(&tree), Ok(0));
        assert_eq!(store.full_prunes, 1);

        // Reemplazar metadata de un id presente NO invalida.
        store.set_semantic(root, SemanticInfo::new(SemanticRole::Button, "Root2"));
        assert_eq!(store.sync_removals(&tree), Ok(0));
        assert_eq!(store.full_prunes, 1);

        // Un borrado invalida por época: poda completa.
        let dead = tree.create_widget(Some(root), Style::default(), Paint::None);
        tree.remove(dead);
        assert_eq!(store.sync_removals(&tree), Ok(0));
        assert_eq!(store.full_prunes, 2);

        // Inserción de un id no presente marca `dirty`: poda sin nuevo borrado.
        store.set_semantic(dead, SemanticInfo::new(SemanticRole::Text, "Dead"));
        assert_eq!(store.sync_removals(&tree), Ok(1));
        assert_eq!(store.full_prunes, 3);
        assert!(store.semantic(dead).is_none());
    }

    #[test]
    fn saturation_forces_full_prune_every_call_and_keeps_synced_none() {
        let (mut tree, root) = empty_tree();
        let mut store = SemanticStore::new();
        store.set_semantic(root, SemanticInfo::new(SemanticRole::Container, "Root"));
        tree.set_removal_epoch_for_test(u64::MAX);

        assert_eq!(store.sync_removals(&tree), Ok(0));
        assert_eq!(store.association(), Some(tree.id()));
        assert_eq!(store.synced, None, "saturado: nunca queda sincronizado");
        let after_first = store.full_prunes;

        // Sin `remove` ni `dirty`, cada llamada vuelve a podar.
        assert_eq!(store.sync_removals(&tree), Ok(0));
        assert_eq!(store.full_prunes, after_first + 1);
        assert_eq!(store.synced, None);

        // Y sigue podando entradas muertas normalmente.
        let dead = tree.create_widget(Some(root), Style::default(), Paint::None);
        store.set_semantic(dead, SemanticInfo::new(SemanticRole::Text, "Dead"));
        tree.remove(dead);
        assert_eq!(store.sync_removals(&tree), Ok(1));
        assert_eq!(store.synced, None);
        assert!(store.semantic(root).is_some());
    }
}
