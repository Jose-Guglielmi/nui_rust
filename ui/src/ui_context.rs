//! `UiContext` — fachada de corta vida que agrupa árbol visual, scope y padre.
//!
//! El contexto elimina la triple repetición `(tree, scope, parent)` de la capa
//! de composición SIN cambiar el modelo del motor: sigue siendo un préstamo
//! mutable (`&mut WidgetTree`) y un [`Scope`] clonado (Rc), sin
//! `Rc<RefCell<WidgetTree>>`, sin estado global y sin `unsafe`.
//!
//! # Padre visual vs owner lógico
//!
//! Son dos relaciones INDEPENDIENTES:
//!
//! * El **padre visual** ([`WidgetTree::set_children`] / `create_widget`) es
//!   dónde se dibuja y se layouta el nodo.
//! * El **owner lógico** ([`Scope`]) decide cuándo se destruye: `dismount`
//!   remueve los widgets registrados con [`Scope::own`], independientemente
//!   de dónde cuelguen visualmente.
//!
//! Un contexto creado con `new(tree, scope, parent)` solo fija el padre
//! visual; el owner es el scope recibido. `with_scope` cambia el owner sin
//! cambiar el padre visual y `with_parent` cambia el padre sin cambiar el
//! owner.
//!
//! # Padre detached (keep-alive)
//!
//! Un padre puede seguir VIVO en el árbol aunque no sea alcanzable desde la
//! raíz (`tree.contains == true`, `parent() == None`). Montar bajo él es
//! válido y crea un subárbol keep-alive: no recibe interacción ni layout
//! visible hasta que se reconecte con
//! [`WidgetTree::set_children`]. El contexto NO impone que el padre sea
//! alcanzable; solo exige que exista en ESTE árbol.
//!
//! # Handles muertos
//!
//! `mount_container`/`mount_text` NUNCA entran en pánico por padre obsoleto o
//! scope desmontado: devuelven el mismo handle muerto que
//! [`crate::compose`] (`alive() == false`, operaciones no-op). Para
//! construirlo se delega en `compose` con un [`Scope`] temporal YA desmontado:
//! en `compose.rs:355-361/396-401` ese camino retorna antes de
//! `create_widget`, así que NO crea ningún nodo. Un fallo de prevalidación de
//! hijos se detecta ANTES de crear nada (ver abajo).
//!
//! # Hijos de un contenedor
//!
//! [`WidgetTree::set_children`] panica con ids obsoletos, hijos duplicados o
//! ciclos. Por eso `mount_container` prevalida `ContainerProps::children`
//! antes de crear el nodo: cada hijo debe existir, no puede repetirse y no
//! puede ser el padre ni un ancestro del padre (lo que colocaría al padre
//! dentro de su propio subárbol). La variante con error explícito
//! (`try_mount_container`, privada) devuelve
//! [`UiContextError::InvalidChildren`] sin tocar el árbol.
//!
//! ADVERTENCIA: pasar en `ContainerProps::children` nodos owned por otro
//! [`Scope`] los re-parenta visualmente, pero su ownership NO cambia: el
//! `dismount` de ese otro scope los elimina del contenedor. Se recomienda no
//! pasar nodos ajenos; este contexto no asume su ciclo de vida.
//!
//! # API de bajo nivel
//!
//! [`UiContext::tree_mut`] expone el árbol mutable. Lo creado por esa vía NO
//! adquiere ownership: el consumidor debe registrarlo con
//! [`Scope::own`] (o `own_listener`, etc.). Si el scope se desmontó, `own`
//! RECHAZA el registro (no destruye el nodo) y el consumidor debe comprobar
//! `disposed()` y removerlo con [`WidgetTree::remove`].
//!
//! # Listeners
//!
//! [`UiContext::listen`] valida el scope y el nodo destino, ejecuta el
//! registro y solo retiene el [`ListenerId`] en el scope si el listener sigue
//! existiendo y el scope no se desmontó durante el registro. En ese caso
//! tardío lo remueve con [`WidgetTree::remove_listener`] y devuelve `None`.
//! Nunca se mantiene prestado el `RefCell` interno del scope mientras corre
//! `register`: los callbacks pueden reentrar sin pánico.
//!
//! # Limitaciones (2A)
//!
//! * [`WidgetId`] NO identifica su árbol: dos `WidgetTree` nuevos pueden
//!   generar el MISMO primer id y `tree.contains(otro_id)` puede devolver
//!   `true`. Todos los ids, handles y scopes usados con este contexto deben
//!   pertenecer al árbol y al scope del contexto; no hay comprobación
//!   cruzada.
//! * Un panic dentro de una closure NO se captura (`catch_unwind` no forma
//!   parte de la API) y no hay rollback: lo ya montado queda registrado en el
//!   scope y se libera con su `dismount`. El contexto exterior sigue siendo
//!   válido porque el hijo es un reborrow, no una mutación de `self.parent`.
//! * No hay `impl Drop`: salir del contexto no desmonta nada.
//!
//! # ContextStore opcional (2B)
//!
//! El contexto puede transportar un [`ContextStore`] PRESTADO
//! ([`UiContext::with_context_store`]) para que la capa de composición lo
//! consuma sin recibirlo como parámetro adicional:
//!
//! * NO es estado global: cada `UiContext` guarda su propio
//!   `Option<&'t ContextStore>` y solo lo ve quien reciba ese contexto.
//! * El store NO es propiedad del contexto: se guarda por referencia
//!   (`Option<&T>` es `Copy`) y NUNCA se clona el store ni su contenido.
//! * El contexto NO crea stores: si se necesita uno, lo crea y provee el
//!   consumidor y lo inyecta explícitamente. El contexto solo lo hereda.
//! * `new`/`root` dejan `store: None`: las aplicaciones existentes y todas
//!   las garantías y limitaciones de 2A (préstamo del árbol, padre detached,
//!   handles muertos, ownership del scope) siguen intactas.
//! * Los contextos hijos (`with_parent`, `with_scope`,
//!   `mount_container_with`) HEREDAN el store copiando la referencia, así que
//!   el nivel más profundo resuelve contra el mismo almacén.
//! * Queda preparado para Fase 3 (temas: inyectar el store en la raíz y
//!   resolver `Theme` en los builders) sin implementar todavía temas nuevos.
//!
//! `'t` une árbol y store: el store debe vivir al menos tanto como el
//! préstamo mutable del árbol. Crearlo en un bloque más corto que el contexto
//! no compila:
//!
//! ```compile_fail,E0597
//! use engine::taffy::Style;
//! use engine::tree::{Paint, WidgetTree};
//! use ui::{ContextStore, Scope, UiContext};
//!
//! let mut tree = WidgetTree::new();
//! let root = tree.create_widget(None, Style::default(), Paint::None);
//! let scope = Scope::new();
//! let mut cx = UiContext::new(&mut tree, &scope, root).unwrap();
//! {
//!     let store = ContextStore::new();
//!     // ERROR E0597: `store` no vive tanto como el préstamo de `cx`.
//!     cx.set_context_store(&store);
//! }
//! let _ = cx.parent();
//! ```
//!
//! # Ejemplo
//!
//! ```no_run
//! use engine::taffy::Style;
//! use engine::tree::{Paint, WidgetTree};
//! use ui::Scope;
//! use ui::UiContext;
//!
//! let mut tree = WidgetTree::new();
//! let root = tree.create_widget(None, Style::default(), Paint::None);
//! let scope = Scope::new();
//! let mut cx = UiContext::new(&mut tree, &scope, root).expect("padre válido");
//! let text = cx.mount_text("hola", Style::default(), Paint::None);
//! assert!(text.alive(cx.tree()));
//! assert_eq!(cx.parent(), root);
//! drop(cx);
//! assert!(text.alive(&tree));
//!
//! let mut scope = scope;
//! scope.dismount(&mut tree);
//! assert!(!text.alive(&tree));
//! ```
//!
//! El contexto no puede sobrevivir al préstamo del árbol ni coexistir con un
//! acceso directo al árbol:
//!
//! ```compile_fail
//! use engine::taffy::Style;
//! use engine::tree::{Paint, WidgetTree};
//! use ui::Scope;
//! use ui::UiContext;
//!
//! let mut tree = WidgetTree::new();
//! let root = tree.create_widget(None, Style::default(), Paint::None);
//! let scope = Scope::new();
//! let cx = UiContext::new(&mut tree, &scope, root).unwrap();
//! // ERROR: `tree` sigue prestado mutuamente por `cx`.
//! let _ = tree.len();
//! let _ = cx.parent();
//! ```

use std::collections::HashSet;
use std::fmt;

use engine::taffy::Style;
use engine::tree::{Paint, TreeId, WidgetId, WidgetTree};
use engine::{ClickHandler, ListenerId};

use crate::compose::{self, ContainerHandle, ContainerProps, TextHandle};
use crate::context::ContextStore;
use crate::scope::{Scope, ScopeBindError};

/// Error tipado de construcción/validación de un [`UiContext`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiContextError {
    /// El padre visual no pertenece al árbol (id obsoleto, de otro árbol o
    /// centinela).
    ParentNotFound(WidgetId),
    /// El scope lógico ya fue desmontado.
    ScopeDisposed,
    /// El árbol no tiene raíz (`WidgetTree::root() == None`).
    NoRoot,
    /// La lista de hijos es inválida para `WidgetTree::set_children`: hijo
    /// obsoleto, duplicado o ciclo con el padre.
    InvalidChildren,
    /// Se pidió un [`ContextStore`] obligatorio pero el contexto no tiene uno
    /// configurado.
    MissingContextStore,
}

impl fmt::Display for UiContextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ParentNotFound(id) => {
                write!(f, "el padre visual {id:?} no pertenece al árbol")
            }
            Self::ScopeDisposed => f.write_str("el scope lógico está desmontado"),
            Self::NoRoot => f.write_str("el árbol no tiene raíz"),
            Self::InvalidChildren => {
                f.write_str("lista de hijos inválida (id obsoleto, duplicado o ciclo con el padre)")
            }
            Self::MissingContextStore => f.write_str(
                "el builder requiere un ContextStore: configuralo con UiContext::with_context_store",
            ),
        }
    }
}

impl std::error::Error for UiContextError {}

/// Error tipado de [`UiContext::try_new`] y [`UiContext::try_root`].
///
/// Distingue el desajuste de árbol (que [`UiContextError`] no puede expresar
/// sin romper su API exhaustiva) de los errores de construcción heredados.
/// `#[non_exhaustive]`: pueden añadirse variantes sin romper a los
/// consumidores; la garantía de §5.7 aplica a los caminos `Err` (sin pánico y
/// sin efectos).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiMountError {
    /// Error de construcción heredado (scope desmontado, padre/raíz
    /// inexistente, etc.).
    Context(UiContextError),
    /// El scope ya pertenece a otro árbol: `bind` lo rechazó.
    TreeMismatch {
        /// Árbol al que la familia de scopes ya estaba vinculada.
        expected: TreeId,
        /// Árbol sobre el que se intentó construir el contexto.
        found: TreeId,
    },
}

impl fmt::Display for UiMountError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Context(error) => write!(f, "{error}"),
            Self::TreeMismatch { expected, found } => write!(
                f,
                "el scope pertenece a otro árbol ({expected:?} ≠ {found:?})"
            ),
        }
    }
}

impl std::error::Error for UiMountError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Context(error) => Some(error),
            Self::TreeMismatch { .. } => None,
        }
    }
}

impl From<UiContextError> for UiMountError {
    fn from(error: UiContextError) -> Self {
        Self::Context(error)
    }
}

/// Contexto de montaje de corta vida: árbol + scope + padre visual.
///
/// Se construye con [`UiContext::new`] (padre explícito) o
/// [`UiContext::root`] (raíz actual del árbol) y NO es RAII: salir del
/// contexto no desmonta nada. Ver la doc del módulo para el contrato completo
/// y las limitaciones.
pub struct UiContext<'t> {
    tree: &'t mut WidgetTree,
    scope: Scope,
    parent: WidgetId,
    /// [`ContextStore`] heredado por referencia (nunca clonado ni creado
    /// aquí). `None` en `new`/`root`; lo fija `with_context_store`/
    /// `set_context_store`.
    store: Option<&'t ContextStore>,
}

impl<'t> UiContext<'t> {
    /// Crea un contexto sobre `parent`, con `scope` como owner lógico.
    ///
    /// Valida `!scope.disposed()` y `tree.contains(parent)`. Clona el `Scope`
    /// (Rc, barato): el contexto comparte identidad con el scope recibido.
    ///
    /// Si el scope ya pertenece a otro árbol devuelve
    /// [`UiContextError::ParentNotFound`] (con diagnóstico en debug); usá
    /// [`Self::try_new`] para distinguir el desajuste como
    /// [`UiMountError::TreeMismatch`].
    pub fn new(
        tree: &'t mut WidgetTree,
        scope: &Scope,
        parent: WidgetId,
    ) -> Result<Self, UiContextError> {
        match Self::try_new(tree, scope, parent) {
            Ok(context) => Ok(context),
            Err(UiMountError::Context(error)) => Err(error),
            Err(UiMountError::TreeMismatch { .. }) => {
                debug_assert!(false, "UiContext::new: el scope pertenece a otro árbol");
                Err(UiContextError::ParentNotFound(parent))
            }
        }
    }

    /// Variante de [`Self::new`] con error tipado de desajuste de árbol.
    ///
    /// Mismo orden de comprobaciones que `new`: scope desmontado →
    /// [`UiMountError::Context`]`(`[`UiContextError::ScopeDisposed`]`)`, padre
    /// ausente → [`UiContextError::ParentNotFound`], y después `bind`, que
    /// reporta [`UiMountError::TreeMismatch`] si la familia ya está vinculada a
    /// otro árbol. Nunca entra en pánico por estas condiciones (§5.7) y los
    /// caminos `Err` no crean nodos ni registran recursos en el scope.
    pub fn try_new(
        tree: &'t mut WidgetTree,
        scope: &Scope,
        parent: WidgetId,
    ) -> Result<Self, UiMountError> {
        if scope.disposed() {
            return Err(UiMountError::Context(UiContextError::ScopeDisposed));
        }
        if !tree.contains(parent) {
            return Err(UiMountError::Context(UiContextError::ParentNotFound(
                parent,
            )));
        }
        Self::bind_context(tree, scope, parent)
    }

    /// Crea un contexto sobre la raíz actual del árbol.
    ///
    /// No crea ni reemplaza la raíz: si no existe, devuelve
    /// [`UiContextError::NoRoot`]. Valida también que el scope esté vivo.
    ///
    /// Si el scope ya pertenece a otro árbol devuelve
    /// [`UiContextError::ParentNotFound`] (con diagnóstico en debug); usá
    /// [`Self::try_root`] para distinguir el desajuste como
    /// [`UiMountError::TreeMismatch`].
    pub fn root(tree: &'t mut WidgetTree, scope: &Scope) -> Result<Self, UiContextError> {
        if scope.disposed() {
            return Err(UiContextError::ScopeDisposed);
        }
        let parent = tree.root().ok_or(UiContextError::NoRoot)?;
        match Self::bind_context(tree, scope, parent) {
            Ok(context) => Ok(context),
            Err(UiMountError::Context(error)) => Err(error),
            Err(UiMountError::TreeMismatch { .. }) => {
                debug_assert!(false, "UiContext::root: el scope pertenece a otro árbol");
                Err(UiContextError::ParentNotFound(parent))
            }
        }
    }

    /// Variante de [`Self::root`] con error tipado de desajuste de árbol.
    ///
    /// Mismo orden de comprobaciones que `root`: scope desmontado →
    /// [`UiMountError::Context`]`(`[`UiContextError::ScopeDisposed`]`)`, árbol
    /// sin raíz → [`UiContextError::NoRoot`], y después `bind`, que reporta
    /// [`UiMountError::TreeMismatch`] si la familia ya está vinculada a otro
    /// árbol. Nunca entra en pánico por estas condiciones (§5.7) y los caminos
    /// `Err` no crean nodos ni registran recursos en el scope.
    pub fn try_root(tree: &'t mut WidgetTree, scope: &Scope) -> Result<Self, UiMountError> {
        if scope.disposed() {
            return Err(UiMountError::Context(UiContextError::ScopeDisposed));
        }
        let parent = tree
            .root()
            .ok_or(UiMountError::Context(UiContextError::NoRoot))?;
        Self::bind_context(tree, scope, parent)
    }

    /// `bind` + construcción del contexto; comparte la lógica de las cuatro
    /// entradas (`new`/`root` y sus variantes `try_*`).
    fn bind_context(
        tree: &'t mut WidgetTree,
        scope: &Scope,
        parent: WidgetId,
    ) -> Result<Self, UiMountError> {
        match scope.bind(tree) {
            Ok(()) => Ok(Self {
                tree,
                scope: scope.clone(),
                parent,
                store: None,
            }),
            Err(ScopeBindError::Disposed) => {
                Err(UiMountError::Context(UiContextError::ScopeDisposed))
            }
            Err(ScopeBindError::TreeMismatch { expected, found }) => {
                Err(UiMountError::TreeMismatch { expected, found })
            }
        }
    }

    /// Añade el [`ContextStore`] al contexto recién creado (builder).
    ///
    /// Operación explícita, típicamente en la raíz: el store se guarda por
    /// REFERENCIA (`Option<&T>` es `Copy`), no se clona ni pasa a ser
    /// propiedad del contexto. Los contextos hijos lo heredan.
    #[must_use]
    pub fn with_context_store(mut self, store: &'t ContextStore) -> Self {
        self.store = Some(store);
        self
    }

    /// Reemplaza el store heredado por `store`.
    pub fn set_context_store(&mut self, store: &'t ContextStore) {
        self.store = Some(store);
    }

    /// Store heredado, si lo hay.
    ///
    /// Devuelve `&'t ContextStore` (no acotado a `&self`): leer el campo no
    /// mantiene prestado el contexto, así que puede convivir con
    /// [`Self::tree_mut`] (campos disjuntos).
    #[must_use]
    pub fn context_store(&self) -> Option<&'t ContextStore> {
        self.store
    }

    /// Store obligatorio del contexto.
    ///
    /// # Errors
    /// [`UiContextError::MissingContextStore`] si no se configuró con
    /// [`Self::with_context_store`] ni [`Self::set_context_store`].
    pub fn require_context_store(&self) -> Result<&'t ContextStore, UiContextError> {
        self.store.ok_or(UiContextError::MissingContextStore)
    }

    /// Árbol visual en solo lectura.
    #[must_use]
    pub fn tree(&self) -> &WidgetTree {
        self.tree
    }

    /// Árbol visual mutable (API de bajo nivel).
    ///
    /// Los nodos creados por esta vía NO se registran solos en el scope: el
    /// consumidor debe llamar [`Scope::own`] (o el registro que corresponda).
    /// Sobre un scope desmontado `own` rechaza el registro sin destruir el
    /// nodo; en ese caso el consumidor debe comprobar `disposed()` y removerlo
    /// con [`WidgetTree::remove`].
    pub fn tree_mut(&mut self) -> &mut WidgetTree {
        self.tree
    }

    /// Padre visual fijado por el contexto.
    #[must_use]
    pub fn parent(&self) -> WidgetId {
        self.parent
    }

    /// Scope owner del contexto (misma identidad Rc que el recibido).
    #[must_use]
    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    /// `Scroll` de `view!`: participa en la restauración con su `key`.
    #[doc(hidden)]
    pub fn __view_restore_scroll(&mut self, key: &str, widget: WidgetId) {
        crate::restore::__view_scroll(self, key, widget);
    }

    /// Valida el estado vivo del scope y del padre.
    pub(crate) fn validate(&self) -> Result<(), UiContextError> {
        if self.scope.disposed() {
            return Err(UiContextError::ScopeDisposed);
        }
        if !self.tree.contains(self.parent) {
            return Err(UiContextError::ParentNotFound(self.parent));
        }
        Ok(())
    }

    /// Prevalidación de `children` según el contrato de
    /// `WidgetTree::set_children`: ids vivos, sin duplicados y sin que ningún
    /// hijo sea el padre ni un ancestro del padre.
    fn validate_children(&self, children: &[WidgetId]) -> bool {
        // Mismo umbral que `WidgetTree::set_children`: las listas pequeñas no
        // asignan y conservan el escaneo lineal; las grandes usan `HashSet`.
        const LINEAR_SCAN_MAX: usize = 8;
        if children.len() > LINEAR_SCAN_MAX {
            let mut seen = HashSet::with_capacity(children.len());
            for &child in children {
                if !self.tree.contains(child) || !seen.insert(child) {
                    return false;
                }
            }
            // La cadena de ancestros del padre (incluido él) se materializa
            // UNA vez: cualquier hijo en ella crearía un ciclo.
            let mut ancestors = HashSet::new();
            let mut cursor = Some(self.parent);
            while let Some(id) = cursor {
                ancestors.insert(id);
                cursor = self.tree.parent(id);
            }
            return children.iter().all(|child| !ancestors.contains(child));
        }
        for (index, child) in children.iter().enumerate() {
            if !self.tree.contains(*child) {
                return false;
            }
            if children[..index].contains(child) {
                return false;
            }
        }
        for child in children {
            let mut cursor = Some(self.parent);
            while let Some(id) = cursor {
                if id == *child {
                    return false;
                }
                cursor = self.tree.parent(id);
            }
        }
        true
    }

    /// Monta un contenedor bajo el padre del contexto; delega en
    /// [`compose::mount_container`] con `Some(self.parent)`.
    ///
    /// Prevalida scope, padre e hijos. Ante cualquier fallo devuelve un
    /// [`ContainerHandle`] MUERTO sin crear nodo (misma política que
    /// `compose` para un scope desmontado). Tras el montaje, si el scope
    /// quedó desmontado y el nodo sigue vivo sin owner, lo remueve y devuelve
    /// un handle muerto.
    #[must_use]
    pub fn mount_container(&mut self, props: ContainerProps) -> ContainerHandle {
        match self.try_mount_container(props) {
            Ok(handle) => handle,
            Err(_) => dead_container(self.tree),
        }
    }

    /// Variante con error explícito de [`Self::mount_container`].
    pub(crate) fn try_mount_container(
        &mut self,
        props: ContainerProps,
    ) -> Result<ContainerHandle, UiContextError> {
        self.validate()?;
        if !self.validate_children(&props.children) {
            return Err(UiContextError::InvalidChildren);
        }
        let handle = compose::mount_container(self.tree, &self.scope, Some(self.parent), props);
        if self.scope.disposed() {
            let id = handle.id();
            if self.tree.contains(id) {
                // Descolgar los hijos preexistentes recibidos por
                // `props.children` antes de borrar el contenedor para que no
                // se destruyan con él: quedan detached vivos (keep-alive). NO
                // se restaura su padre original.
                self.tree.set_children(id, &[]);
                self.tree.remove(id);
            }
            return Err(UiContextError::ScopeDisposed);
        }
        Ok(handle)
    }

    /// Monta un texto bajo el padre del contexto; delega en
    /// [`compose::mount_text`] con `Some(self.parent)`.
    ///
    /// Prevalida scope y padre. Ante un fallo devuelve un [`TextHandle`]
    /// MUERTO sin crear nodo. Tras el montaje, si el scope quedó desmontado y
    /// el nodo sigue vivo sin owner, lo remueve y devuelve un handle muerto.
    #[must_use]
    pub fn mount_text(
        &mut self,
        text: impl Into<String>,
        style: Style,
        paint: Paint,
    ) -> TextHandle {
        match self.try_mount_text(text, style, paint) {
            Ok(handle) => handle,
            Err(_) => dead_text(self.tree),
        }
    }

    /// Variante con error explícito de [`Self::mount_text`].
    pub(crate) fn try_mount_text(
        &mut self,
        text: impl Into<String>,
        style: Style,
        paint: Paint,
    ) -> Result<TextHandle, UiContextError> {
        self.validate()?;
        let handle = compose::mount_text(
            self.tree,
            &self.scope,
            Some(self.parent),
            text,
            style,
            paint,
        );
        if self.scope.disposed() {
            let id = handle.id();
            if self.tree.contains(id) {
                self.tree.remove(id);
            }
            return Err(UiContextError::ScopeDisposed);
        }
        Ok(handle)
    }

    /// Ejecuta `build` con un contexto hijo que cambia el padre visual y
    /// conserva owner, árbol, scope y store heredado.
    ///
    /// Valida scope y `parent` ANTES de ejecutar la closure: si falla, la
    /// closure no corre. No toca `self.parent`; el contexto exterior sigue
    /// válido (incluso si la closure panica).
    pub fn with_parent<R>(
        &mut self,
        parent: WidgetId,
        build: impl FnOnce(&mut UiContext<'_>) -> R,
    ) -> Result<R, UiContextError> {
        self.validate()?;
        if !self.tree.contains(parent) {
            return Err(UiContextError::ParentNotFound(parent));
        }
        let scope = self.scope.clone();
        let store = self.store;
        let tree = &mut *self.tree;
        let mut child = UiContext {
            tree,
            scope,
            parent,
            store,
        };
        Ok(build(&mut child))
    }

    /// Ejecuta `build` con un contexto hijo que cambia el owner lógico y
    /// conserva el mismo padre visual, el árbol y el store heredado.
    ///
    /// Valida el scope recibido y el padre vivo; no crea scopes ni revive un
    /// contexto inválido. Si la validación falla, la closure no corre.
    ///
    /// El scope se vincula con `bind` ANTES de construir el contexto hijo (y
    /// por tanto antes de ejecutar la closure): un scope fresco queda asociado
    /// al árbol y uno desmontado reporta [`UiContextError::ScopeDisposed`]. Un
    /// scope de otro árbol conserva el mapeo documentado de `new`/`root`:
    /// diagnóstico en debug y [`UiContextError::ParentNotFound`] en release
    /// (el enum es exhaustivo). Usá [`Self::try_with_scope`] para distinguir
    /// el desajuste como [`UiMountError::TreeMismatch`].
    pub fn with_scope<R>(
        &mut self,
        scope: &Scope,
        build: impl FnOnce(&mut UiContext<'_>) -> R,
    ) -> Result<R, UiContextError> {
        match self.try_with_scope(scope, build) {
            Ok(value) => Ok(value),
            Err(UiMountError::Context(error)) => Err(error),
            Err(UiMountError::TreeMismatch { .. }) => {
                debug_assert!(
                    false,
                    "UiContext::with_scope: el scope pertenece a otro árbol"
                );
                Err(UiContextError::ParentNotFound(self.parent))
            }
        }
    }

    /// Monta una instancia con una clave propia, dentro de su scope.
    ///
    /// `view!` ya distingue los componentes por su `key` y las filas de `for`
    /// por la clave del elemento. Hace falta `with_key` cuando el código Rust
    /// monta varias veces lo mismo a mano, o cuando la clave de una fila no es
    /// un entero y su estado debe sobrevivir a una recompilación:
    ///
    /// ```ignore
    /// ui.with_key("entrega", |ui| direccion(ui))?;
    /// ui.with_key("facturacion", |ui| direccion(ui))?;
    /// ```
    ///
    /// La clave debe ser estable y única entre hermanas. `nui dev` la escribe
    /// en el snapshot de desarrollo: no uses datos privados ni lo que escribió
    /// el usuario.
    pub fn with_key<R>(
        &mut self,
        key: impl AsRef<str>,
        build: impl FnOnce(&mut UiContext<'_>) -> R,
    ) -> Result<R, UiContextError> {
        let scope = self.scope.child_explicit(key.as_ref());
        #[cfg(debug_assertions)]
        let _signals = crate::hot::keyed_signal_group(key.as_ref());
        self.with_scope(&scope, build)
    }

    /// Variante de [`Self::with_scope`] con error tipado de desajuste de
    /// árbol.
    ///
    /// Misma forma de closure. Nunca entra en pánico por estas condiciones:
    /// scope desmontado → [`UiMountError::Context`]`(`[`UiContextError::ScopeDisposed`]`)`,
    /// padre ausente → [`UiMountError::Context`]`(`[`UiContextError::ParentNotFound`]`)`,
    /// y `bind`, que reporta [`UiMountError::TreeMismatch`] si la familia ya
    /// está vinculada a otro árbol. Los caminos `Err` no ejecutan la closure
    /// ni crean nodos.
    pub fn try_with_scope<R>(
        &mut self,
        scope: &Scope,
        build: impl FnOnce(&mut UiContext<'_>) -> R,
    ) -> Result<R, UiMountError> {
        if scope.disposed() {
            return Err(UiMountError::Context(UiContextError::ScopeDisposed));
        }
        self.validate().map_err(UiMountError::Context)?;
        match scope.bind(self.tree) {
            Ok(()) => {}
            Err(ScopeBindError::Disposed) => {
                return Err(UiMountError::Context(UiContextError::ScopeDisposed));
            }
            Err(ScopeBindError::TreeMismatch { expected, found }) => {
                return Err(UiMountError::TreeMismatch { expected, found });
            }
        }
        let parent = self.parent;
        let scope = scope.clone();
        let store = self.store;
        let tree = &mut *self.tree;
        let mut child = UiContext {
            tree,
            scope,
            parent,
            store,
        };
        Ok(build(&mut child))
    }

    /// Monta un contenedor y ejecuta `build` en un contexto cuyo padre es el
    /// contenedor recién montado.
    ///
    /// El contexto de la closure hereda el store del contexto actual (vía
    /// `with_parent`).
    ///
    /// Si el montaje falla devuelve `Err` y NO ejecuta la closure. Si el
    /// montaje tiene éxito pero `with_parent` falla, el contenedor queda
    /// registrado en el scope (se libera en su `dismount`) y la closure no
    /// corre.
    pub fn mount_container_with<R>(
        &mut self,
        props: ContainerProps,
        build: impl FnOnce(&mut UiContext<'_>) -> R,
    ) -> Result<(ContainerHandle, R), UiContextError> {
        let handle = self.try_mount_container(props)?;
        let value = self.with_parent(handle.id(), build)?;
        Ok((handle, value))
    }

    /// Registra un listener sobre `target` y lo retiene en el scope.
    ///
    /// Precondiciones: scope vivo y `tree.contains(target)`. Si no se cumplen
    /// devuelve `None` sin ejecutar `register`. Tras ejecutarlo comprueba que
    /// el listener exista y RE-comprueba `scope.disposed()`: si el scope se
    /// desmontó durante el registro, remueve el listener con
    /// [`WidgetTree::remove_listener`] y devuelve `None`. Nunca mantiene
    /// prestado el `RefCell` del scope mientras corre `register`.
    pub fn listen(
        &mut self,
        target: WidgetId,
        register: impl FnOnce(&mut WidgetTree, WidgetId) -> ListenerId,
    ) -> Option<ListenerId> {
        if self.scope.disposed() || !self.tree.contains(target) {
            return None;
        }
        let id = register(self.tree, target);
        if !self.tree.has_listener(id) {
            return None;
        }
        if self.scope.disposed() {
            let _ = self.tree.remove_listener(id);
            return None;
        }
        match self.scope.own_listener_in(self.tree, id) {
            Ok(id) => Some(id),
            Err(_) => {
                let _ = self.tree.remove_listener(id);
                None
            }
        }
    }

    /// Atajo de [`Self::listen`] para un click en fase Observer.
    pub fn listen_click(&mut self, target: WidgetId, handler: ClickHandler) -> Option<ListenerId> {
        self.listen(target, |tree, id| tree.add_click_listener(id, handler))
    }
}

/// Handle muerto de contenedor: delega en `compose` con un scope YA
/// desmontado. Ese camino retorna `WidgetId::dangling()` ANTES de
/// `create_widget`, así que no crea ni remueve nodos.
fn dead_container(tree: &mut WidgetTree) -> ContainerHandle {
    let mut dead = Scope::new();
    // Scope recién creado y vivo: `bind` no puede fallar (solo falla con
    // `Disposed` o `TreeMismatch`, y aquí no hay vínculo previo).
    dead.bind(tree)
        .expect("el scope del handle muerto debe poder vincularse");
    dead.dismount(tree);
    compose::mount_container(tree, &dead, None, ContainerProps::new(Style::default()))
}

/// Handle muerto de texto: mismo camino que [`dead_container`] (el scope
/// desmontado hace que `compose::mount_text` retorne antes de crear nada).
fn dead_text(tree: &mut WidgetTree) -> TextHandle {
    let mut dead = Scope::new();
    // Scope recién creado y vivo: `bind` no puede fallar (sin vínculo previo).
    dead.bind(tree)
        .expect("el scope del handle muerto debe poder vincularse");
    dead.dismount(tree);
    compose::mount_text(tree, &dead, None, "", Style::default(), Paint::None)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::panic::AssertUnwindSafe;
    use std::rc::Rc;

    use super::*;

    fn root(tree: &mut WidgetTree) -> WidgetId {
        tree.create_widget(None, Style::default(), Paint::None)
    }

    fn node(tree: &mut WidgetTree, parent: WidgetId) -> WidgetId {
        tree.create_widget(Some(parent), Style::default(), Paint::None)
    }

    fn container_with(children: Vec<WidgetId>) -> ContainerProps {
        let mut props = ContainerProps::new(Style::default());
        props.children = children;
        props
    }

    /// 1. Contexto válido: conserva padre y scope, y expone el árbol.
    #[test]
    fn ui_context_2a_new_valid_returns_context() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();

        let cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");

        assert_eq!(cx.parent(), root);
        assert_eq!(cx.tree().root(), Some(root));
        assert_eq!(cx.scope().stats(), scope.stats());
        assert!(!cx.scope().disposed());
    }

    /// 2. Scope desmontado: `new` falla antes de tocar el árbol.
    #[test]
    fn ui_context_2a_new_disposed_scope_returns_error() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let mut scope = Scope::new();
        scope.bind(&tree).expect("bind de test");
        scope.dismount(&mut tree);

        let result = UiContext::new(&mut tree, &scope, root);

        assert_eq!(result.err(), Some(UiContextError::ScopeDisposed));
        assert_eq!(tree.len(), 1);
    }

    /// 3. Padre inexistente y padre obsoleto devuelven `ParentNotFound`.
    #[test]
    fn ui_context_2a_new_unknown_parent_returns_error() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let dangling = WidgetId::dangling();

        let result = UiContext::new(&mut tree, &scope, dangling);
        assert_eq!(result.err(), Some(UiContextError::ParentNotFound(dangling)));

        let doomed = node(&mut tree, root);
        tree.remove(doomed);
        let result = UiContext::new(&mut tree, &scope, doomed);
        assert_eq!(result.err(), Some(UiContextError::ParentNotFound(doomed)));
    }

    /// 4. Árbol sin raíz: `root()` devuelve `NoRoot` sin crear una raíz.
    #[test]
    fn ui_context_2a_root_without_root_returns_no_root() {
        let mut tree = WidgetTree::new();
        let scope = Scope::new();

        let result = UiContext::root(&mut tree, &scope);

        assert_eq!(result.err(), Some(UiContextError::NoRoot));
        assert_eq!(tree.len(), 0);
        assert_eq!(tree.root(), None);
    }

    /// 5. `root()` usa la raíz existente y no la reemplaza.
    #[test]
    fn ui_context_2a_root_uses_tree_root() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();

        let cx = UiContext::root(&mut tree, &scope).expect("árbol con raíz");
        assert_eq!(cx.parent(), root);
        assert_eq!(cx.tree().root(), Some(root));
        assert_eq!(cx.tree().len(), 1);
    }

    /// 6. Varios contextos consecutivos comparten árbol sin corromper estado.
    #[test]
    fn ui_context_2a_consecutive_contexts() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let baseline = tree.len();

        for index in 0..3 {
            let scope = Scope::new();
            {
                let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto consecutivo");
                let text = cx.mount_text(format!("texto {index}"), Style::default(), Paint::None);
                assert!(text.alive(cx.tree()));
                assert_eq!(cx.tree().parent(text.id()), Some(root));
            }
            let mut owned = scope.clone();
            owned.dismount(&mut tree);
            assert_eq!(tree.len(), baseline);
        }
    }

    /// 7. Montaje de contenedor y texto; ambos quedan owned por el scope.
    #[test]
    fn ui_context_2a_mount_container_and_text() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();

        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        let container = cx.mount_container(ContainerProps::new(Style::default()));
        let text = cx.mount_text("hola", Style::default(), Paint::None);

        assert!(container.alive(cx.tree()));
        assert!(text.alive(cx.tree()));
        assert_eq!(cx.tree().parent(container.id()), Some(root));
        assert_eq!(cx.tree().parent(text.id()), Some(root));
        let expected = [container.id(), text.id()];
        assert_eq!(cx.tree().children(root), expected.as_slice());
        assert_eq!(cx.scope().stats().widgets, 2);
    }

    /// 8. Escenario anidado completo de la especificación: dentro de la
    ///    closure sobre `outer` se monta `inner`, dentro de una closure sobre
    ///    `inner` se monta `title` y, al volver al contexto de `outer`, se
    ///    monta `footer`. `footer` debe ser hermano de `inner`, no hijo.
    #[test]
    fn ui_context_2a_sibling_order_nested_footer() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");

        let outer = cx.mount_container(ContainerProps::new(Style::default()));
        let (inner_id, title, footer) = cx
            .with_parent(outer.id(), |ui| {
                let inner = ui.mount_container(ContainerProps::new(Style::default()));
                let title = ui
                    .with_parent(inner.id(), |ui| {
                        ui.mount_text("title", Style::default(), Paint::None)
                    })
                    .expect("padre interno válido");
                let footer = ui.mount_text("footer", Style::default(), Paint::None);
                (inner.id(), title, footer)
            })
            .expect("padre exterior válido");

        let expected = [inner_id, footer.id()];
        assert_eq!(
            cx.tree().children(outer.id()),
            expected.as_slice(),
            "footer queda como hermano del inner, dentro de outer"
        );
        assert_eq!(
            cx.tree().children(inner_id),
            [title.id()].as_slice(),
            "title cuelga del inner"
        );
        assert_eq!(cx.tree().parent(footer.id()), Some(outer.id()));
        assert_eq!(cx.parent(), root, "el contexto exterior conserva la raíz");
    }

    /// 9. `with_parent` no modifica el padre del contexto exterior.
    #[test]
    fn ui_context_2a_outer_parent_preserved() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let outer = node(&mut tree, root);
        let inner = node(&mut tree, outer);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, outer).expect("contexto válido");

        let nested = cx
            .with_parent(inner, |child| {
                child.mount_text("anidado", Style::default(), Paint::None)
            })
            .expect("padre interno válido");

        assert_eq!(cx.parent(), outer, "el contexto exterior conserva su padre");
        let own = cx.mount_text("propio", Style::default(), Paint::None);
        assert_eq!(cx.tree().parent(nested.id()), Some(inner));
        assert_eq!(cx.tree().parent(own.id()), Some(outer));
    }

    /// 10. Una closure puede devolver handles que siguen vivos al soltar el
    ///     contexto y conservan su `WidgetId`.
    #[test]
    fn ui_context_2a_closure_returns_handles() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");

        let (handle, id) = cx
            .with_parent(root, |child| {
                let handle = child.mount_text("retornado", Style::default(), Paint::None);
                let id = handle.id();
                (handle, id)
            })
            .expect("padre válido");
        drop(cx);

        assert_eq!(handle.id(), id);
        assert!(handle.alive(&tree));
        assert_eq!(tree.parent(id), Some(root));
    }

    /// 11. Padre destruido por `tree_mut`: handle muerto y ningún nodo nuevo.
    #[test]
    fn ui_context_2a_parent_destroyed_via_tree_mut_returns_dead_handle() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let parent = node(&mut tree, root);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, parent).expect("contexto válido");

        cx.tree_mut().remove(parent);
        let baseline = cx.tree().len();
        let handle = cx.mount_container(ContainerProps::new(Style::default()));

        assert!(!handle.alive(cx.tree()));
        assert_eq!(cx.tree().len(), baseline, "no se creó ningún nodo");
        assert_eq!(cx.tree().stats().total, baseline);
    }

    /// 12. Scope desmontado después de crear el contexto: montaje posterior
    ///     devuelve handle muerto y no crea nodos.
    #[test]
    fn ui_context_2a_scope_disposed_after_context_returns_dead_handle() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        let baseline = cx.tree().len();

        let mut doomed = scope.clone();
        doomed.dismount(cx.tree_mut());

        let container = cx.mount_container(ContainerProps::new(Style::default()));
        let text = cx.mount_text("tarde", Style::default(), Paint::None);

        assert!(!container.alive(cx.tree()));
        assert!(!text.alive(cx.tree()));
        assert_eq!(cx.tree().len(), baseline);
    }

    /// 13. Panic en closure anidada: el contexto exterior sigue válido y los
    ///     nodos previos del scope permanecen.
    #[test]
    fn ui_context_2a_panic_in_nested_closure_keeps_outer_valid() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        let previous = cx.mount_text("previo", Style::default(), Paint::None);
        let inner = cx
            .mount_container(ContainerProps::new(Style::default()))
            .id();

        let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let _: () = cx
                .with_parent(inner, |_| panic!("panic de prueba"))
                .expect("padre válido");
        }));

        assert!(outcome.is_err(), "la closure paniqueó");
        assert_eq!(cx.parent(), root, "el padre exterior no cambió");
        assert!(previous.alive(cx.tree()), "los nodos previos siguen vivos");
        let after = cx.mount_text("después", Style::default(), Paint::None);
        assert!(after.alive(cx.tree()));
        assert_eq!(cx.tree().parent(after.id()), Some(root));
    }

    /// 14. Padre detached: se puede montar (keep-alive) y reconectar con
    ///     `set_children`.
    #[test]
    fn ui_context_2a_detached_parent_reconnect() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let parent = node(&mut tree, root);
        tree.set_children(root, &[]);
        assert!(tree.contains(parent));
        assert_eq!(tree.parent(parent), None);

        let scope = Scope::new();
        let child_id = {
            let mut cx = UiContext::new(&mut tree, &scope, parent).expect("padre detached válido");
            cx.mount_container(ContainerProps::new(Style::default()))
                .id()
        };

        assert!(tree.contains(child_id));
        assert_eq!(tree.parent(child_id), Some(parent));
        assert_eq!(tree.stats().detached, 2, "padre e hijo keep-alive");

        tree.set_children(root, &[parent]);
        assert_eq!(tree.children(root), [parent].as_slice());
        assert_eq!(tree.parent(child_id), Some(parent));
        assert_eq!(tree.stats().detached, 0, "reconectado a la raíz");
    }

    /// 15. Hijos inválidos (obsoleto, duplicado, ciclo con el padre y el
    ///     propio padre): handle muerto sin nodo nuevo.
    #[test]
    fn ui_context_2a_invalid_children_return_dead_handle_without_node() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let outer = node(&mut tree, root);
        let inner = node(&mut tree, outer);
        let child = node(&mut tree, root);
        let scope = Scope::new();
        let baseline = tree.len();

        let mut cx = UiContext::new(&mut tree, &scope, inner).expect("contexto válido");

        let stale = cx.mount_container(container_with(vec![WidgetId::dangling()]));
        assert!(!stale.alive(cx.tree()));
        assert_eq!(cx.tree().len(), baseline);

        let duplicate = cx.mount_container(container_with(vec![child, child]));
        assert!(!duplicate.alive(cx.tree()));
        assert_eq!(cx.tree().len(), baseline);

        let cycle = cx.mount_container(container_with(vec![outer]));
        assert!(!cycle.alive(cx.tree()));
        assert_eq!(cx.tree().len(), baseline);

        let self_child = cx.mount_container(container_with(vec![inner]));
        assert!(!self_child.alive(cx.tree()));
        assert_eq!(cx.tree().len(), baseline);
    }

    /// 16. `mount_container_with` fallido devuelve `Err` y NO ejecuta la
    ///     closure.
    #[test]
    fn ui_context_2a_mount_container_with_failed_does_not_run_closure() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        let baseline = cx.tree().len();
        let ran = Cell::new(false);

        let result = cx.mount_container_with(container_with(vec![WidgetId::dangling()]), |_| {
            ran.set(true);
            42_i32
        });

        assert!(matches!(result, Err(UiContextError::InvalidChildren)));
        assert!(!ran.get(), "la closure no debe ejecutarse");
        assert_eq!(cx.tree().len(), baseline);
    }

    /// 17. `with_scope` cambia el owner: desmontar B elimina solo lo suyo y no
    ///     se crean subscopes.
    #[test]
    fn ui_context_2a_with_scope_changes_owner() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope_a = Scope::new();
        let scope_b = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope_a, root).expect("contexto válido");

        let a = cx.mount_text("A", Style::default(), Paint::None);
        let b = cx
            .with_scope(&scope_b, |inner| {
                inner.mount_text("B", Style::default(), Paint::None)
            })
            .expect("scope B válido");
        let (a_id, b_id) = (a.id(), b.id());
        assert_eq!(scope_a.stats().children, 0, "with_scope no crea subscopes");
        assert_eq!(scope_b.stats().children, 0, "with_scope no crea subscopes");
        drop(cx);

        let mut owned_b = scope_b.clone();
        owned_b.dismount(&mut tree);
        assert!(tree.contains(a_id), "A pertenece a scope_a y sigue vivo");
        assert!(!tree.contains(b_id), "B pertenece a scope_b y se desmontó");

        let mut owned_a = scope_a.clone();
        owned_a.dismount(&mut tree);
        assert!(!tree.contains(a_id));
    }

    /// 18. `with_scope` con scope desmontado devuelve error sin ejecutar la
    ///     closure.
    #[test]
    fn ui_context_2a_with_scope_disposed_does_not_run_closure() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let mut dead = Scope::new();
        dead.bind(&tree).expect("bind de test");
        dead.dismount(&mut tree);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        let ran = Cell::new(false);

        let result = cx.with_scope(&dead, |_| {
            ran.set(true);
            1_i32
        });

        assert_eq!(result, Err(UiContextError::ScopeDisposed));
        assert!(!ran.get());
    }

    /// 19. `listen` sobre nodo inexistente devuelve `None` sin ejecutar el
    ///     registro.
    #[test]
    fn ui_context_2a_listen_missing_target_returns_none() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");

        let result = cx.listen(WidgetId::dangling(), |_, _| {
            panic!("register no debe ejecutarse con un target inexistente")
        });

        assert_eq!(result, None);
    }

    /// 20. Scope desmontado DURANTE `register`: se remueve el listener y se
    ///     devuelve `None`.
    #[test]
    fn ui_context_2a_listen_disposed_during_register_returns_none() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let target = node(&mut tree, root);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        let captured = Rc::new(Cell::new(None));
        let captured_in_register = Rc::clone(&captured);
        let doomed = scope.clone();

        let result = cx.listen(target, move |tree, id| {
            let listener = tree.add_click_listener(id, Box::new(|_, _| {}));
            captured_in_register.set(Some(listener));
            let mut doomed = doomed.clone();
            doomed.dismount(tree);
            listener
        });

        assert_eq!(result, None);
        let listener = captured.get().expect("register sí se ejecutó");
        assert!(
            !cx.tree().has_listener(listener),
            "el listener tardío se removió del árbol"
        );
        assert!(cx.tree().contains(target), "el nodo externo sigue vivo");
    }

    /// 21. `listen` válido retiene el listener y el dismount del scope lo
    ///     libera.
    #[test]
    fn ui_context_2a_listen_valid_removed_on_dismount() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let target = node(&mut tree, root);
        let scope = Scope::new();

        let listener = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.listen(target, |tree, id| {
                tree.add_click_listener(id, Box::new(|_, _| {}))
            })
            .expect("target válido")
        };

        assert!(tree.has_listener(listener));
        let mut owned = scope.clone();
        owned.dismount(&mut tree);
        assert!(!tree.has_listener(listener));
        assert!(tree.contains(target), "el nodo externo no era owned");
    }

    /// 22. `listen_click` registra un handler que el árbol puede invocar y el
    ///     scope lo libera al desmontarse.
    #[test]
    fn ui_context_2a_listen_click_registers_handler() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let target = node(&mut tree, root);
        let scope = Scope::new();
        let hits = Rc::new(Cell::new(0_u32));

        let listener = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            let hits = Rc::clone(&hits);
            cx.listen_click(target, Box::new(move |_tree, _id| hits.set(hits.get() + 1)))
                .expect("target válido")
        };

        assert!(tree.try_invoke_on_click(target));
        assert_eq!(hits.get(), 1);
        let mut owned = scope.clone();
        owned.dismount(&mut tree);
        assert!(!tree.has_listener(listener));
    }

    /// 23. N ciclos de montaje/dismonte vuelven al conteo inicial.
    #[test]
    fn ui_context_2a_mount_dismount_repeat_returns_to_baseline() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let baseline = tree.len();

        for _ in 0..25 {
            let scope = Scope::new();
            {
                let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
                let container = cx.mount_container(ContainerProps::new(Style::default()));
                let text = cx.mount_text("ciclo", Style::default(), Paint::None);
                assert!(container.alive(cx.tree()));
                assert!(text.alive(cx.tree()));
            }
            let mut owned = scope.clone();
            owned.dismount(&mut tree);
            assert_eq!(tree.len(), baseline, "el árbol vuelve al conteo inicial");
        }
    }

    /// 24. Coexistencia con el `mount_container` clásico en el mismo árbol y
    ///     scope.
    #[test]
    fn ui_context_2a_coexists_with_classic_mount() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();

        let classic = compose::mount_container(
            &mut tree,
            &scope,
            Some(root),
            ContainerProps::new(Style::default()),
        );
        let modern = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.mount_text("moderno", Style::default(), Paint::None)
        };

        assert!(classic.alive(&tree));
        assert!(modern.alive(&tree));

        let mut owned = scope.clone();
        owned.dismount(&mut tree);
        assert!(!classic.alive(&tree));
        assert!(!modern.alive(&tree));
    }

    /// 25. `tree_mut` no adquiere ownership: lo creado por esa vía sobrevive
    ///     al dismount del scope.
    #[test]
    fn ui_context_2a_tree_mut_does_not_own_created_nodes() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let orphan = {
            let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
            cx.tree_mut()
                .create_widget(Some(root), Style::default(), Paint::None)
        };

        let mut owned = scope.clone();
        owned.dismount(&mut tree);
        assert!(
            tree.contains(orphan),
            "tree_mut no registra ownership en el scope"
        );
        assert_eq!(scope.stats().widgets, 0);
    }

    /// 26. Caracterización de la limitación: dos `WidgetTree` nuevos comparten
    ///     la primera clave, así que `contains` de un id ajeno puede ser
    ///     `true`. No hay identidad de árbol en `WidgetId`.
    #[test]
    fn ui_context_2a_two_new_trees_first_id_collides() {
        let mut tree_a = WidgetTree::new();
        let id_a = tree_a.create_widget(None, Style::default(), Paint::None);
        let mut tree_b = WidgetTree::new();
        let id_b = tree_b.create_widget(None, Style::default(), Paint::None);

        assert_eq!(id_a, id_b, "misma clave generacional en árboles nuevos");
        assert!(
            tree_b.contains(id_a),
            "limitación 2A: contains no distingue árboles"
        );
    }

    /// 27. `with_parent` inválido devuelve error sin ejecutar la closure y sin
    ///     tocar el padre exterior.
    #[test]
    fn ui_context_2a_with_parent_invalid_does_not_run_closure() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        let dangling = WidgetId::dangling();
        let ran = Cell::new(false);

        let result = cx.with_parent(dangling, |_| {
            ran.set(true);
            1_i32
        });

        assert_eq!(result, Err(UiContextError::ParentNotFound(dangling)));
        assert!(!ran.get());
        assert_eq!(cx.parent(), root);
    }

    /// 28. Re-parentar como hijo un descendiente VÁLIDO del padre (no
    ///     ancestro) monta el contenedor y conserva la lista pedida.
    #[test]
    fn ui_context_2a_reparents_valid_descendant_in_order() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let parent = node(&mut tree, root);
        let first = node(&mut tree, parent);
        let second = node(&mut tree, parent);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, parent).expect("contexto válido");

        let container = cx.mount_container(container_with(vec![second, first]));

        assert!(container.alive(cx.tree()));
        assert_eq!(cx.tree().parent(second), Some(container.id()));
        assert_eq!(cx.tree().parent(first), Some(container.id()));
        assert_eq!(
            cx.tree().children(container.id()),
            [second, first].as_slice(),
            "el orden pedido se conserva"
        );
        assert_eq!(cx.tree().children(parent), [container.id()].as_slice());
    }

    /// 29. `with_scope` + `mount_container_with`: lo montado pertenece a B;
    ///     el dismount de B lo elimina y deja intacto lo de A.
    #[test]
    fn ui_context_2a_with_scope_mount_container_with_owned_by_b() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope_a = Scope::new();
        let scope_b = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope_a, root).expect("contexto válido");
        let a = cx.mount_text("A", Style::default(), Paint::None);

        let (container, text) = cx
            .with_scope(&scope_b, |inner| {
                inner.mount_container_with(ContainerProps::new(Style::default()), |child| {
                    child.mount_text("B", Style::default(), Paint::None)
                })
            })
            .expect("scope B válido")
            .expect("montaje válido");

        let (a_id, b_id, b_text_id) = (a.id(), container.id(), text.id());
        assert!(container.alive(cx.tree()));
        assert!(text.alive(cx.tree()));
        assert_eq!(cx.tree().parent(b_text_id), Some(b_id));
        drop(cx);

        let mut owned_b = scope_b.clone();
        owned_b.dismount(&mut tree);
        assert!(!tree.contains(b_id), "el contenedor pertenece a scope B");
        assert!(!tree.contains(b_text_id), "el texto pertenece a scope B");
        assert!(tree.contains(a_id), "A pertenece a scope A y sigue vivo");
        assert_eq!(tree.parent(a_id), Some(root));

        let mut owned_a = scope_a.clone();
        owned_a.dismount(&mut tree);
        assert!(!tree.contains(a_id));
    }

    /// 30. Lista > 8 con duplicado: handle muerto sin nodo nuevo.
    #[test]
    fn ui_context_2a_large_children_with_duplicate_returns_dead_handle() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        let children: Vec<WidgetId> = (0..9).map(|_| node(cx.tree_mut(), root)).collect();
        let mut requested = children.clone();
        requested.push(children[0]);
        let baseline = cx.tree().len();

        let handle = cx.mount_container(container_with(requested));

        assert!(!handle.alive(cx.tree()));
        assert_eq!(cx.tree().len(), baseline, "no se creó ningún nodo");
        assert_eq!(cx.tree().children(root), children.as_slice());
    }

    /// 31. Lista > 8 válida: monta el contenedor y conserva el orden.
    #[test]
    fn ui_context_2a_large_valid_children_mount_in_order() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        let children: Vec<WidgetId> = (0..9).map(|_| node(cx.tree_mut(), root)).collect();

        let container = cx.mount_container(container_with(children.clone()));

        assert!(container.alive(cx.tree()));
        assert_eq!(cx.tree().children(container.id()), children.as_slice());
        for child in &children {
            assert_eq!(cx.tree().parent(*child), Some(container.id()));
        }
    }

    // -- 2B: ContextStore opcional -----------------------------------------

    /// Tipo propio para comprobar provide/resolve en el nivel más profundo.
    #[derive(Debug, Clone, PartialEq)]
    struct Marker(u32);

    /// 32. `new`/`root` dejan `store: None` y `require_context_store` falla
    ///     con un mensaje explícito.
    #[test]
    fn ui_context_2b_store_defaults_to_none() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();

        let cx = UiContext::new(&mut tree, &scope, root).expect("contexto válido");
        assert!(cx.context_store().is_none(), "new no configura store");
        assert_eq!(
            cx.require_context_store().err(),
            Some(UiContextError::MissingContextStore)
        );
        drop(cx);

        let cx = UiContext::root(&mut tree, &scope).expect("árbol con raíz");
        assert!(cx.context_store().is_none(), "root no configura store");
        assert_eq!(
            cx.require_context_store().err(),
            Some(UiContextError::MissingContextStore)
        );

        assert_eq!(
            UiContextError::MissingContextStore.to_string(),
            "el builder requiere un ContextStore: configuralo con UiContext::with_context_store"
        );
    }

    /// 33. `with_context_store` inyecta y `set_context_store` reemplaza; en
    ///     ambos casos se guarda la MISMA referencia (`ptr::eq`).
    #[test]
    fn ui_context_2b_with_and_set_context_store() {
        let store_a = ContextStore::new();
        let store_b = ContextStore::new();
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();

        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store_a);
        assert!(std::ptr::eq(cx.context_store().unwrap(), &store_a));
        assert!(std::ptr::eq(
            cx.require_context_store().expect("store presente"),
            &store_a
        ));

        cx.set_context_store(&store_b);
        assert!(std::ptr::eq(cx.context_store().unwrap(), &store_b));
        assert!(std::ptr::eq(
            cx.require_context_store().expect("store reemplazado"),
            &store_b
        ));
    }

    /// 34. `with_parent` hereda el mismo store a 3 niveles (copia de la
    ///     referencia, no del store).
    #[test]
    fn ui_context_2b_store_propagates_through_with_parent_at_depth_3() {
        let store = ContextStore::new();
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let level1 = node(&mut tree, root);
        let level2 = node(&mut tree, level1);
        let level3 = node(&mut tree, level2);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);

        let mut inherited = Vec::new();
        cx.with_parent(level1, |cx| {
            inherited.push(std::ptr::eq(
                cx.context_store().expect("store en nivel 1"),
                &store,
            ));
            cx.with_parent(level2, |cx| {
                inherited.push(std::ptr::eq(
                    cx.context_store().expect("store en nivel 2"),
                    &store,
                ));
                cx.with_parent(level3, |cx| {
                    inherited.push(std::ptr::eq(
                        cx.context_store().expect("store en nivel 3"),
                        &store,
                    ));
                })
                .expect("nivel 3 válido");
            })
            .expect("nivel 2 válido");
        })
        .expect("nivel 1 válido");

        assert_eq!(inherited, [true, true, true]);
        assert!(std::ptr::eq(
            cx.context_store().expect("el exterior conserva su store"),
            &store
        ));
    }

    /// 35. `with_scope` hereda el mismo store a 3 niveles sin cambiar el padre.
    #[test]
    fn ui_context_2b_store_propagates_through_with_scope_at_depth_3() {
        let store = ContextStore::new();
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope_a = Scope::new();
        let scope_b = Scope::new();
        let scope_c = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope_a, root)
            .expect("contexto válido")
            .with_context_store(&store);

        let mut inherited = Vec::new();
        cx.with_scope(&scope_b, |cx| {
            inherited.push(std::ptr::eq(
                cx.context_store().expect("store en scope B"),
                &store,
            ));
            cx.with_scope(&scope_c, |cx| {
                inherited.push(std::ptr::eq(
                    cx.context_store().expect("store en scope C"),
                    &store,
                ));
                let scope_d = Scope::new();
                cx.with_scope(&scope_d, |cx| {
                    inherited.push(std::ptr::eq(
                        cx.context_store().expect("store en scope D"),
                        &store,
                    ));
                    assert_eq!(cx.parent(), root, "with_scope conserva el padre");
                })
                .expect("scope D válido");
            })
            .expect("scope C válido");
        })
        .expect("scope B válido");

        assert_eq!(inherited, [true, true, true]);
    }

    /// 36. `mount_container_with` hereda el mismo store a 3 contenedores.
    #[test]
    fn ui_context_2b_store_propagates_through_mount_container_with_at_depth_3() {
        let store = ContextStore::new();
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, root)
            .expect("contexto válido")
            .with_context_store(&store);

        let mut inherited = Vec::new();
        let (top, (middle, (bottom, ()))) = cx
            .mount_container_with(ContainerProps::new(Style::default()), |cx| {
                inherited.push(std::ptr::eq(
                    cx.context_store().expect("store en contenedor 1"),
                    &store,
                ));
                cx.mount_container_with(ContainerProps::new(Style::default()), |cx| {
                    inherited.push(std::ptr::eq(
                        cx.context_store().expect("store en contenedor 2"),
                        &store,
                    ));
                    cx.mount_container_with(ContainerProps::new(Style::default()), |cx| {
                        inherited.push(std::ptr::eq(
                            cx.context_store().expect("store en contenedor 3"),
                            &store,
                        ));
                    })
                    .expect("contenedor 3 válido")
                })
                .expect("contenedor 2 válido")
            })
            .expect("contenedor 1 válido");

        assert_eq!(inherited, [true, true, true]);
        assert!(top.alive(cx.tree()));
        assert!(middle.alive(cx.tree()));
        assert!(bottom.alive(cx.tree()));
    }

    /// 37. Sin store, todo lo de 2A sigue funcionando y los hijos heredan
    ///     `None`.
    #[test]
    fn ui_context_2b_without_store_keeps_2a_behavior() {
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let parent = node(&mut tree, root);
        let scope = Scope::new();
        let mut cx = UiContext::new(&mut tree, &scope, parent).expect("contexto válido");

        let container = cx.mount_container(ContainerProps::new(Style::default()));
        let text = cx.mount_text("sin store", Style::default(), Paint::None);
        assert!(container.alive(cx.tree()));
        assert!(text.alive(cx.tree()));
        assert_eq!(cx.tree().parent(text.id()), Some(parent));

        let nested_none = cx
            .with_parent(container.id(), |child| child.context_store().is_none())
            .expect("padre válido");
        assert!(nested_none, "el hijo hereda None");
        let scoped_none = cx
            .with_scope(&scope, |child| child.context_store().is_none())
            .expect("scope válido");
        assert!(scoped_none, "el hijo hereda None");
        assert!(cx.context_store().is_none());
    }

    /// 38. El store se resuelve en el nivel más profundo y las mutaciones se
    ///     ven fuera: es el MISMO store heredado, no una copia.
    #[test]
    fn ui_context_2b_store_resolves_at_deepest_level() {
        let store = ContextStore::new();
        store.provide(Marker(7));
        let mut tree = WidgetTree::new();
        let root = root(&mut tree);
        let level1 = node(&mut tree, root);
        let level2 = node(&mut tree, level1);
        let level3 = node(&mut tree, level2);
        let scope = Scope::new();

        let handle = {
            let mut cx = UiContext::new(&mut tree, &scope, root)
                .expect("contexto válido")
                .with_context_store(&store);

            cx.with_parent(level1, |cx| {
                cx.with_parent(level2, |cx| {
                    cx.with_parent(level3, |cx| {
                        let inherited = cx.require_context_store().expect("store heredado");
                        assert!(std::ptr::eq(inherited, &store));
                        assert_eq!(inherited.resolve::<Marker>().unwrap(), Marker(7));
                        // El `ContextStore::provide` muta por `&self`: el
                        // cambio debe verse fuera porque no hay clon.
                        inherited.provide(Marker(9));
                        cx.mount_text("profundo", Style::default(), Paint::None)
                    })
                    .expect("nivel 3 válido")
                })
                .expect("nivel 2 válido")
            })
            .expect("nivel 1 válido")
        };

        assert!(handle.alive(&tree));
        assert_eq!(store.resolve::<Marker>().unwrap(), Marker(9));
    }

    /// 39. 2D.0 release: `with_scope` con scope de otro árbol conserva el
    ///     mapeo exhaustivo de `new`/`root` (`ParentNotFound`) y no ejecuta la
    ///     closure.
    #[cfg(not(debug_assertions))]
    #[test]
    fn ui_context_2d0_with_scope_foreign_scope_release() {
        let mut a = WidgetTree::new();
        let root_a = root(&mut a);
        let mut b = WidgetTree::new();
        let _root_b = root(&mut b);
        let scope_a = Scope::new();
        let mut cx = UiContext::new(&mut a, &scope_a, root_a).expect("contexto de A");
        let foreign = Scope::new();
        foreign.bind(&b).expect("scope de B");
        let baseline = cx.tree().len();
        let ran = Cell::new(false);

        let result = cx.with_scope(&foreign, |_| ran.set(true));

        assert_eq!(result, Err(UiContextError::ParentNotFound(root_a)));
        assert!(!ran.get(), "la closure no debe ejecutarse");
        assert_eq!(cx.tree().len(), baseline, "no se creó ningún nodo");
    }

    /// 40. 2D.0 debug: `with_scope` diagnostica el scope ajeno y sigue sin
    ///     ejecutar la closure ni crear nodos.
    #[cfg(debug_assertions)]
    #[test]
    fn ui_context_2d0_with_scope_foreign_scope_debug() {
        let mut a = WidgetTree::new();
        let root_a = root(&mut a);
        let mut b = WidgetTree::new();
        let _root_b = root(&mut b);
        let scope_a = Scope::new();
        let mut cx = UiContext::new(&mut a, &scope_a, root_a).expect("contexto de A");
        let foreign = Scope::new();
        foreign.bind(&b).expect("scope de B");
        let baseline = cx.tree().len();
        let ran = Cell::new(false);

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            cx.with_scope(&foreign, |_| ran.set(true))
        }));

        assert!(
            result.is_err(),
            "se esperaba el diagnóstico del scope ajeno"
        );
        assert!(!ran.get(), "la closure no debe ejecutarse");
        assert_eq!(cx.tree().len(), baseline, "no se creó ningún nodo");
    }

    /// 41. `try_with_scope` reporta `TreeMismatch` sin panic en ambos
    ///     perfiles y deja operar después con un scope del árbol correcto.
    #[test]
    fn ui_context_2d0_try_with_scope_foreign_scope_reports_tree_mismatch() {
        let mut a = WidgetTree::new();
        let root_a = root(&mut a);
        let mut b = WidgetTree::new();
        let _root_b = root(&mut b);
        let b_id = b.id();
        let scope_a = Scope::new();
        let mut cx = UiContext::new(&mut a, &scope_a, root_a).expect("contexto de A");
        let foreign = Scope::new();
        foreign.bind(&b).expect("scope de B");
        let baseline = cx.tree().len();
        let ran = Cell::new(false);

        let result = cx.try_with_scope(&foreign, |_| {
            ran.set(true);
            0_u8
        });

        match result {
            Err(UiMountError::TreeMismatch { expected, found }) => {
                assert_eq!(expected, b_id);
                assert_eq!(found, cx.tree().id());
            }
            other => panic!("se esperaba TreeMismatch, llegó {other:?}"),
        }
        assert!(!ran.get(), "la closure no debe ejecutarse");
        assert_eq!(cx.tree().len(), baseline, "no se creó ningún nodo");

        let fresh = Scope::new();
        let text = cx
            .try_with_scope(&fresh, |inner| {
                inner.mount_text("ok", Style::default(), Paint::None)
            })
            .expect("scope fresco vinculable");
        assert!(cx.tree().contains(text.id()));
    }
}
