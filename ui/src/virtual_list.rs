//! Listas virtuales retained-mode sobre [`KeyedList`].
//!
//! Una lista virtual mantiene DOS cosas separadas:
//!
//! * el **modelo** completo (claves en orden, longitud `model_len`);
//! * la **ventana montada**: solo las filas que el viewport necesita, más un
//!   `overscan` a cada lado.
//!
//! El árbol visual solo contiene las filas de la ventana. El resto del alto se
//! representa con dos spacers hermanos del contenedor de filas:
//!
//! ```text
//! scroll_container
//! └── content (columna, ancho 100 %)
//!     ├── top_spacer    (alto = offset del primer índice montado)
//!     ├── rows          (columna; solo las filas montadas)
//!     ├── bottom_spacer (alto restante hasta el total del modelo)
//!     └── tail          (opcional; SIEMPRE último hijo de `content`)
//! ```
//!
//! # Contrato de altura y medición
//!
//! Mientras una clave no haya sido medida, su altura es
//! [`VirtualListOptions::estimated_item_height`]. Tras un layout, el dueño
//! llama a [`VirtualList::refine`]: mide los nodos raíz montados con la
//! geometría vigente y guarda la altura **por clave**. Un cambio de ancho
//! (tolerancia [`HEIGHT_EPSILON`]) invalida todas las medidas: las filas
//! pueden reflowar y las alturas viejas dejarían de ser ciertas. Tras ese
//! cambio, el llamador debe re-ejecutar `compute_layout` antes del siguiente
//! `refine`. Un cambio de tema/fuente puede usar
//! [`VirtualList::invalidate_measurements`] explícitamente.
//!
//! `refine` usa una tolerancia de `0.5` px para no reescribir alturas por
//! ruido de redondeo, pero registra la PRIMERA medición de cada clave aunque
//! caiga dentro de esa tolerancia. [`VirtualRefine::changed`] solo es `true`
//! si el prefijo numérico cambió más de [`HEIGHT_EPSILON`]; `measured` puede
//! ser `> 0` con `changed == false` cuando la primera medida coincide con la
//! estimación.
//!
//! Las medidas se sanean (`NaN`, infinitos y negativos cuentan como `0`) y el
//! prefijo/spacers se mantienen finitos. La raíz virtualizada NO debe usar
//! márgenes externos: el avance vertical debe venir de su tamaño y del
//! `item_gap`. `refine` mide el border-box de la raíz y no suma márgenes.
//!
//! # Ownership del scroll y montaje
//!
//! [`VirtualList::mount`] exige un scroll container VIVO, DEDICADO y SIN
//! HIJOS. Todas las validaciones corren antes de crear o adoptar cualquier
//! nodo; un segundo `mount` sobre el mismo scroll falla atómicamente (sin
//! nodos nuevos). El `content` y el `rows` quedan expuestos en read-only con
//! [`VirtualList::content`] y [`VirtualList::rows_container`].
//!
//! El llamador sigue siendo dueño de `set_scrollable`, del offset, del fling
//! y de interpretar [`VirtualListSync::offset_request`] como una corrección de
//! ancla (NO como un gesto de scroll). La lista NUNCA llama a
//! `set_scroll_offset`.
//!
//! [`VirtualList::mount_with_tail`] permite un `tail` opcional que queda como
//! ÚLTIMO hijo de `content` (top/rows/bottom/tail). Es el punto de anclaje
//! para el spacer de IME, que exige ser el último descendiente del scroll. La
//! lista ADOPTA ese nodo: lo re-parenta bajo `content` y lo destruye al
//! desmontarse. Si no se usa `tail`, v1 no soporta un spacer de IME dentro del
//! scroll: no se descolgará nada en silencio.
//!
//! # Identidad, contenido y desmontaje
//!
//! Las filas se reconcilian con [`KeyedList`]: la clave es la identidad y las
//! claves que siguen en la ventana conservan su [`WidgetId`]. [`VirtualList::sync`]
//! es ESTRUCTURAL: si claves y ventana no cambian no re-ejecuta
//! `update_item`, para que un scroll dentro del overscan no toque el árbol.
//! Para refrescar contenido con las MISMAS claves usa
//! [`VirtualList::sync_with_revision`] (revisión distinta) o
//! [`VirtualList::refresh_mounted`]: actualizan solo la ventana montada y
//! conservan los ids.
//!
//! Antes de desmontar una fila que sale de la ventana, si el foco de teclado
//! vive en su subárbol se limpia con `set_focus(None)`; nunca se deja un id
//! muerto. [`VirtualList::dismount`] desmonta el scope de la lista y limpia
//! modelo/medidas/índice/ventana: los getters reflejan `0`/`None` después.
//!
//! # Complejidad
//!
//! `K: Eq + Hash + Clone` permite:
//!
//! * duplicados O(n) con `HashSet` al cambiar el modelo;
//! * `key_index: HashMap<K, usize>` O(1) para navegación y ancla;
//! * `measured: HashMap<K, f32>` O(1) para alturas.
//!
//! `sync`/`sync_with_revision` calculan las claves UNA vez por item. Para
//! demos/modelos grandes se recomienda explícitamente precomputar `Vec<K>` una
//! vez y llamar a [`VirtualList::sync_keyed`] /
//! [`VirtualList::sync_keyed_with_revision`]: evitan `key_of` por frame. El
//! prefijo se reconstruye O(n) y la búsqueda de rango es O(log n).

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::hash::Hash;
use std::ops::Range;

use engine::taffy::prelude::{FlexDirection, auto, length, percent};
use engine::taffy::{Size, Style};
use engine::tree::{WidgetId, WidgetTree};
use engine::unwind::FirstPanic;

use crate::compose::{ContainerHandle, ContainerProps, mount_container};
use crate::list::KeyedList;
use crate::scope::{Scope, ensure_tree};

/// Altura estimada por defecto de una fila no medida (px lógicos).
pub const DEFAULT_ESTIMATED_ITEM_HEIGHT: f32 = 32.0;

/// `overscan` por defecto: filas extra montadas antes y después del viewport.
pub const DEFAULT_OVERSCAN: usize = 2;

/// Tolerancia de medida/ancla de altura en px lógicos.
///
/// Una medición que difiera de la guardada en `<= HEIGHT_EPSILON` no la
/// reescribe; el ancla visual tampoco se corrige por debajo de esta
/// tolerancia.
pub const HEIGHT_EPSILON: f32 = 0.5;

/// Opciones de una [`VirtualList`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VirtualListOptions {
    /// Altura estimada (px lógicos) de una fila aún no medida. Debe ser
    /// finita y `> 0`; [`VirtualList::mount`] sustituye un valor inválido por
    /// [`DEFAULT_ESTIMATED_ITEM_HEIGHT`].
    pub estimated_item_height: f32,
    /// Separación vertical entre filas (px lógicos). Debe ser finita y
    /// `>= 0`; un valor inválido se sustituye por `0`.
    pub item_gap: f32,
    /// Número de filas extra que se montan antes y después de la ventana
    /// visible. `0` monta solo el rango que intersecta el viewport.
    pub overscan: usize,
}

impl Default for VirtualListOptions {
    fn default() -> Self {
        Self {
            estimated_item_height: DEFAULT_ESTIMATED_ITEM_HEIGHT,
            item_gap: 0.0,
            overscan: DEFAULT_OVERSCAN,
        }
    }
}

impl VirtualListOptions {
    /// Opciones explícitas. Los valores se sanean al montar la lista (ver los
    /// campos); esta constructora no entra en pánico.
    #[must_use]
    pub fn new(estimated_item_height: f32, item_gap: f32, overscan: usize) -> Self {
        Self {
            estimated_item_height,
            item_gap,
            overscan,
        }
    }

    /// Devuelve unas opciones saneadas (estimación finita `> 0`, gap finito
    /// `>= 0`).
    fn sanitized(self) -> Self {
        let estimated_item_height =
            if self.estimated_item_height.is_finite() && self.estimated_item_height > 0.0 {
                self.estimated_item_height
            } else {
                DEFAULT_ESTIMATED_ITEM_HEIGHT
            };
        let item_gap = if self.item_gap.is_finite() && self.item_gap >= 0.0 {
            self.item_gap
        } else {
            0.0
        };
        Self {
            estimated_item_height,
            item_gap,
            overscan: self.overscan,
        }
    }
}

/// Viewport lógico que consume [`VirtualList::sync`]: offset vertical actual,
/// alto visible y ancho de contenido (px lógicos).
///
/// El ancho se usa para invalidar las alturas medidas cuando cambia. Los
/// valores no finitos o negativos se sanean a `0` (el alto a `0`); el offset
/// se clampa contra el total de la lista.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VirtualViewport {
    /// Offset vertical del scroll (px lógicos; `0` = arriba del modelo).
    pub offset_y: f32,
    /// Alto del viewport (px lógicos).
    pub height: f32,
    /// Ancho del contenido (px lógicos); un cambio `> HEIGHT_EPSILON` resetea
    /// las alturas medidas.
    pub width: f32,
}

impl VirtualViewport {
    /// Viewport explícito.
    #[must_use]
    pub fn new(offset_y: f32, height: f32, width: f32) -> Self {
        Self {
            offset_y,
            height,
            width,
        }
    }
}

impl Default for VirtualViewport {
    fn default() -> Self {
        Self::new(0.0, 0.0, 0.0)
    }
}

/// Parámetros de sincronización con revisión de contenido.
///
/// Agrupa viewport y revisión para evitar firmas posicionales largas. La
/// revisión es del namespace del llamador: debe cambiar cuando cambien datos
/// con las MISMAS claves.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VirtualListSyncParams {
    /// Viewport lógico de esta sincronización.
    pub viewport: VirtualViewport,
    /// Revisión de contenido del llamador.
    pub revision: u64,
}

impl VirtualListSyncParams {
    /// Parámetros explícitos.
    #[must_use]
    pub fn new(viewport: VirtualViewport, revision: u64) -> Self {
        Self { viewport, revision }
    }
}

/// Solicitud privada del core de sincronización.
#[derive(Debug, Clone, Copy)]
struct SyncRequest {
    viewport: VirtualViewport,
    revision: Option<u64>,
    force_update: bool,
}

/// Resultado de [`VirtualList::sync`].
///
/// Describe la ventana y la geometría aplicadas. `offset_request` es la única
/// vía por la que la lista PIDE un cambio de scroll: es una corrección de
/// ancla, no un gesto; el llamador decide si la aplica con
/// `WidgetTree::set_scroll_offset` antes del siguiente frame. La lista nunca
/// mueve el offset ni cancela un fling.
#[derive(Debug, Clone, PartialEq)]
pub struct VirtualListSync {
    /// Rango de índices del modelo actualmente montado (ventana + overscan).
    pub range: Range<usize>,
    /// Longitud del modelo completo.
    pub model_len: usize,
    /// Filas realmente montadas (debe coincidir con `range.len()` salvo un
    /// fallo de reconciliación).
    pub mounted: usize,
    /// Alto total del modelo con las alturas vigentes (medidas o estimadas).
    pub total_height: f32,
    /// Alto aplicado al spacer superior.
    pub spacer_top: f32,
    /// Alto aplicado al spacer inferior.
    pub spacer_bottom: f32,
    /// Offset efectivo usado para calcular la ventana (saneado y clampado al
    /// máximo de scroll; puede superar `total_height` si hay `tail`).
    pub offset: f32,
    /// Offset corregido que el llamador debería aplicar si difiere del
    /// solicitado (ancla al insertar/quitar/reordenar antes de la ventana o
    /// clamp del total). La lista no mueve el scroll.
    pub offset_request: Option<f32>,
    /// `true` si esta llamada cambió el rango montado.
    pub range_changed: bool,
}

/// Resultado de [`VirtualList::refine`] / [`VirtualList::invalidate_measurements`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VirtualRefine {
    /// Número de filas cuya medida se registró o actualizó en esta pasada.
    /// `invalidate_measurements` devuelve `0` (vacía medidas, no mide).
    pub measured: usize,
    /// `true` SOLO si el prefijo numérico (o el alto medido del `tail`)
    /// cambió más de [`HEIGHT_EPSILON`] y los spacers se re-aplicaron cuando
    /// correspondía. Una primera medida igual a la estimación puede dar
    /// `measured > 0` con `changed == false`.
    pub changed: bool,
    /// Alto total del modelo tras la operación.
    pub total_height: f32,
    /// Offset sugerido para conservar el ancla visible, ya clampado al máximo
    /// vigente con el último alto de viewport. El llamador lo aplica; la
    /// lista no toca el scroll.
    pub offset_request: Option<f32>,
}

/// Lista virtual retained-mode: modelo completo + ventana montada con
/// [`KeyedList`] (ver la doc del módulo).
///
/// La lista es dueña de un scope hijo del scope padre recibido en
/// [`VirtualList::mount`] y de los nodos estructurales (`content`, spacers y
/// contenedor de filas; también el `tail` si se adoptó). Las filas viven en
/// subscopes de su [`KeyedList`]. Tras [`VirtualList::dismount`] los handles
/// internos quedan obsoletos y los getters de modelo/ventana/medidas pasan a
/// `0`/`None`; `sync` y `refine` pasan a ser no-op. Soltar la lista SIN
/// `dismount` no destruye los nodos (el `Drop` de `Scope` solo cancela lo
/// RAII): el dueño debe desmontar explícitamente o desmontar el scope padre.
pub struct VirtualList<K: Eq + Hash + Clone + 'static, H> {
    /// Scope dueño de la estructura y padre del scope de la lista de claves.
    scope: Scope,
    /// Scroll container adoptado en `mount` (solo lectura).
    scroll_container: WidgetId,
    /// Contenedor interno que agrupa spacers, filas y tail opcional.
    content: ContainerHandle,
    /// Contenedor de las filas montadas (hijos = raíces de cada item).
    rows: ContainerHandle,
    /// Spacer superior (alto = offset del primer índice montado).
    top_spacer: ContainerHandle,
    /// Spacer inferior (alto restante hasta el total).
    bottom_spacer: ContainerHandle,
    /// Tail opcional adoptado (siempre último hijo de `content`).
    tail: Option<WidgetId>,
    /// Alto medido del tail (extensión de scroll fuera del modelo).
    tail_height: f32,
    /// Reconciliación por clave de las filas de la ventana.
    keyed: KeyedList<K, H>,
    /// Opciones saneadas.
    options: VirtualListOptions,
    /// Claves del modelo completo en orden (la ventana es un subrango).
    keys: Vec<K>,
    /// Índice O(1) clave → posición del modelo.
    key_index: HashMap<K, usize>,
    /// Alturas medidas por clave. Se poda al cambiar el modelo y se vacía al
    /// cambiar el ancho o al invalidar medidas.
    measured: HashMap<K, f32>,
    /// Prefijo acumulado: `prefix[i]` es el offset del inicio del item `i`;
    /// `prefix[i + 1] - prefix[i] == altura(i) + item_gap`.
    prefix: Vec<f32>,
    /// Último ancho de viewport usado (para el reset por reflow).
    width: f32,
    /// Último offset efectivo (entrada de `sync` o ancla aplicada por
    /// `offset_request`).
    last_offset: f32,
    /// Último alto de viewport usado (para resolver ancla y clamp).
    last_viewport_height: f32,
    /// Última ventana montada.
    range: Range<usize>,
    /// Alto actualmente aplicado al spacer superior.
    spacer_top: f32,
    /// Alto actualmente aplicado al spacer inferior.
    spacer_bottom: f32,
    /// Última revisión de contenido vista por `sync_with_revision`.
    last_revision: Option<u64>,
}

impl<K: Eq + Hash + Clone + 'static, H> VirtualList<K, H> {
    /// Lista muerta para un montaje rechazado por procedencia: no crea nodos
    /// ni registra subscopes en el scope del llamador.
    fn dead(tree: &mut WidgetTree, options: VirtualListOptions) -> Self {
        let mut scope = Scope::new();
        // Invariante: un scope fresco, vivo, siempre puede vincularse.
        scope
            .bind(tree)
            .expect("VirtualList::dead: un scope fresco debe poder vincularse");
        scope.dismount(tree);
        let keyed = KeyedList::new(&scope);
        Self {
            scope,
            scroll_container: WidgetId::dangling(),
            content: ContainerHandle::dead(tree.id()),
            rows: ContainerHandle::dead(tree.id()),
            top_spacer: ContainerHandle::dead(tree.id()),
            bottom_spacer: ContainerHandle::dead(tree.id()),
            tail: None,
            tail_height: 0.0,
            keyed,
            options,
            keys: Vec::new(),
            key_index: HashMap::new(),
            measured: HashMap::new(),
            prefix: vec![0.0],
            width: 0.0,
            last_offset: 0.0,
            last_viewport_height: 0.0,
            range: 0..0,
            spacer_top: 0.0,
            spacer_bottom: 0.0,
            last_revision: None,
        }
    }

    /// Monta la estructura de una lista virtual bajo `scroll_container`.
    ///
    /// El scroll container debe estar VIVO, DEDICADO y SIN HIJOS. La
    /// validación ocurre antes de crear/adoptar cualquier nodo: si falla, el
    /// árbol queda intacto. Crea y registra en un scope hijo de
    /// `parent_scope`:
    ///
    /// * un `content` columna de ancho `100 %`;
    /// * `top_spacer`, `rows` y `bottom_spacer` como hijos de `content`, en
    ///   ese orden.
    ///
    /// El `scroll_container` queda ADOPTADO: su lista de hijos pasa a ser
    /// exactamente `[content]`. La lista no llama a
    /// `WidgetTree::set_scrollable` ni a `set_scroll_offset`.
    ///
    /// # Panics
    ///
    /// Si `scroll_container` no pertenece al árbol o ya tiene hijos (por
    /// ejemplo, un segundo `mount` sobre el mismo scroll).
    #[must_use]
    pub fn mount(
        tree: &mut WidgetTree,
        parent_scope: &Scope,
        scroll_container: WidgetId,
        options: VirtualListOptions,
    ) -> Self {
        Self::mount_with_tail(tree, parent_scope, scroll_container, options, None)
    }

    /// Igual que [`VirtualList::mount`], con un `tail` opcional adoptado como
    /// ÚLTIMO hijo de `content` (`top/rows/bottom/tail`).
    ///
    /// `tail` debe estar vivo y no puede ser el scroll container ni un
    /// ancestro suyo. La lista lo re-parenta y lo destruye al desmontarse
    /// (ownership transferido). Es el punto de anclaje para el spacer de IME
    /// (último descendiente del scroll). No debe desmontarse por un scope
    /// externo: si `sync`/`refine`/`invalidate` detectan que ya no está vivo,
    /// limpian el tail y su alto antes de calcular. Su alto se mide en
    /// [`VirtualList::refine`] y se suma al máximo de scroll; llama a `refine`
    /// tras el layout que lo dimensione.
    ///
    /// # Panics
    ///
    /// Si el scroll no está vivo o no está dedicado/vacío, o si `tail` está
    /// muerto, es el scroll o es un ancestro del scroll.
    #[must_use]
    pub fn mount_with_tail(
        tree: &mut WidgetTree,
        parent_scope: &Scope,
        scroll_container: WidgetId,
        options: VirtualListOptions,
        tail: Option<WidgetId>,
    ) -> Self {
        let options = options.sanitized();
        // Procedencia primero: un scope desmontado o de otro árbol no crea
        // nodos, subscopes ni adopta el tail (2D.0 §5.2-5.5).
        if parent_scope.disposed() || !ensure_tree(parent_scope, tree, "VirtualList::mount") {
            return Self::dead(tree, options);
        }
        assert!(
            tree.contains(scroll_container),
            "VirtualList::mount: scroll_container obsoleto ({scroll_container:?})"
        );
        assert!(
            tree.children(scroll_container).is_empty(),
            "VirtualList::mount: scroll_container debe estar dedicado y sin hijos"
        );
        if let Some(tail) = tail {
            assert!(
                tree.contains(tail),
                "VirtualList::mount_with_tail: tail obsoleto ({tail:?})"
            );
            assert!(
                tail != scroll_container,
                "VirtualList::mount_with_tail: tail no puede ser el scroll container"
            );
            assert!(
                !is_ancestor_or_self(tree, tail, scroll_container),
                "VirtualList::mount_with_tail: tail no puede ser ancestro del scroll"
            );
        }

        let scope = parent_scope.child();

        let content = mount_container(
            tree,
            &scope,
            Some(scroll_container),
            ContainerProps::new(content_style()),
        );
        let top_spacer = mount_container(
            tree,
            &scope,
            Some(content.id()),
            ContainerProps::new(spacer_style(0.0)),
        );
        let rows = mount_container(
            tree,
            &scope,
            Some(content.id()),
            ContainerProps::new(rows_style(options.item_gap)),
        );
        let bottom_spacer = mount_container(
            tree,
            &scope,
            Some(content.id()),
            ContainerProps::new(spacer_style(0.0)),
        );
        // Los nodos estructurales de la lista nacen `NONE` y NO son tab stops.
        // No se toca el tail externo ni las filas/controles montados por el
        // caller.
        let mut content_children = vec![top_spacer.id(), rows.id(), bottom_spacer.id()];
        if let Some(tail) = tail {
            // La procedencia ya se validó: un error de `own_in` es una
            // invariante rota. Se deshace la estructura recién creada y la
            // lista nace muerta.
            match scope.own_in(tree, tail) {
                Ok(owned) => {
                    debug_assert_eq!(owned, tail, "Scope::own_in devuelve el mismo id");
                }
                Err(error) => {
                    debug_assert!(
                        false,
                        "VirtualList::mount: own_in(tail) falló tras validar procedencia ({error})"
                    );
                    if tree.contains(content.id()) {
                        tree.remove(content.id());
                    }
                    let mut scope = scope;
                    scope.dismount(tree);
                    return Self::dead(tree, options);
                }
            }
            content_children.push(tail);
        }
        tree.set_children(content.id(), &content_children);
        tree.set_children(scroll_container, &[content.id()]);

        // Crear el scope de la lista de claves ANTES del literal que mueve
        // `scope`; el orden lógico (subscope del scope de la lista) no cambia.
        let keyed = KeyedList::new(&scope);
        Self {
            scope,
            scroll_container,
            content,
            rows,
            top_spacer,
            bottom_spacer,
            tail,
            tail_height: 0.0,
            keyed,
            options,
            keys: Vec::new(),
            key_index: HashMap::new(),
            measured: HashMap::new(),
            prefix: vec![0.0],
            width: 0.0,
            last_offset: 0.0,
            last_viewport_height: 0.0,
            range: 0..0,
            spacer_top: 0.0,
            spacer_bottom: 0.0,
            last_revision: None,
        }
    }

    /// Desmonta la lista de forma idempotente: subscopes de filas, filas,
    /// spacers, `content` y `tail` adoptado salen del árbol. El
    /// `scroll_container` permanece vivo (solo pierde sus hijos). Después,
    /// modelo/medidas/índice/ventana quedan vacíos y los getters reflejan
    /// `0`/`None`.
    pub fn dismount(&mut self, tree: &mut WidgetTree) {
        // Procedencia primero: con otro árbol no se desmonta ni se vacía el
        // estado de la lista viva (release: no-op total).
        if !ensure_tree(&self.scope, tree, "VirtualList::dismount") {
            return;
        }
        let mut panics = FirstPanic::new();
        panics.run(|| self.scope.dismount(tree));
        self.keyed.clear_disposed_items();
        self.keys.clear();
        self.key_index.clear();
        self.measured.clear();
        self.prefix = vec![0.0];
        self.width = 0.0;
        self.last_offset = 0.0;
        self.last_viewport_height = 0.0;
        self.range = 0..0;
        self.spacer_top = 0.0;
        self.spacer_bottom = 0.0;
        self.last_revision = None;
        self.tail = None;
        self.tail_height = 0.0;
        panics.resume();
    }

    /// Sincroniza el modelo y la ventana con `viewport` (ESTRUCTURAL).
    ///
    /// Calcula las claves UNA vez por item y delega en la misma ruta que
    /// [`VirtualList::sync_keyed`]. No re-ejecuta `update_item` si las claves,
    /// la ventana y la revisión no cambian: un scroll dentro del overscan no
    /// toca el árbol. Para contenido con las MISMAS claves usa
    /// [`VirtualList::sync_with_revision`] o
    /// [`VirtualList::refresh_mounted`].
    ///
    /// # Panics
    ///
    /// Si `items` contiene dos claves iguales (mismo contrato atómico de
    /// [`KeyedList::set_items`]) o si el árbol denuncia un id estructural
    /// obsoleto (error de programación).
    #[must_use]
    pub fn sync<T, FM, FU>(
        &mut self,
        tree: &mut WidgetTree,
        items: &[T],
        key_of: impl Fn(&T) -> K,
        mount_item: FM,
        update_item: FU,
        viewport: VirtualViewport,
    ) -> VirtualListSync
    where
        K: fmt::Debug,
        FM: Fn(&mut WidgetTree, &Scope, Option<WidgetId>, &K, &T) -> H,
        FU: Fn(&mut WidgetTree, &mut H, &T),
    {
        // Validar ANTES de ejecutar `key_of` (closure del llamador).
        if !ensure_tree(&self.scope, tree, "VirtualList::sync") {
            return self.disposed_sync();
        }
        let keys: Vec<K> = items.iter().map(key_of).collect();
        self.sync_impl(
            tree,
            items,
            &keys,
            mount_item,
            update_item,
            SyncRequest {
                viewport,
                revision: None,
                force_update: false,
            },
        )
    }

    /// Igual que [`VirtualList::sync`], pero si la revisión de `params`
    /// difiere de la última vista re-ejecuta `update_item` sobre la ventana
    /// montada aunque claves y rango no cambien. Conserva los `WidgetId`.
    #[must_use]
    pub fn sync_with_revision<T, FM, FU>(
        &mut self,
        tree: &mut WidgetTree,
        items: &[T],
        key_of: impl Fn(&T) -> K,
        mount_item: FM,
        update_item: FU,
        params: VirtualListSyncParams,
    ) -> VirtualListSync
    where
        K: fmt::Debug,
        FM: Fn(&mut WidgetTree, &Scope, Option<WidgetId>, &K, &T) -> H,
        FU: Fn(&mut WidgetTree, &mut H, &T),
    {
        // Validar ANTES de ejecutar `key_of` (closure del llamador).
        if !ensure_tree(&self.scope, tree, "VirtualList::sync_with_revision") {
            return self.disposed_sync();
        }
        let keys: Vec<K> = items.iter().map(key_of).collect();
        self.sync_impl(
            tree,
            items,
            &keys,
            mount_item,
            update_item,
            SyncRequest {
                viewport: params.viewport,
                revision: Some(params.revision),
                force_update: false,
            },
        )
    }

    /// Atajo de refresco de contenido: fuerza `update_item` sobre las claves
    /// que sigan en la ventana (conservan su `WidgetId`) SIN consumir una
    /// revisión del namespace del llamador. Si el modelo de claves cambió, se
    /// reconcilia como un [`VirtualList::sync`] normal. `last_revision` queda
    /// intacta.
    #[must_use]
    pub fn refresh_mounted<T, FM, FU>(
        &mut self,
        tree: &mut WidgetTree,
        items: &[T],
        key_of: impl Fn(&T) -> K,
        mount_item: FM,
        update_item: FU,
        viewport: VirtualViewport,
    ) -> VirtualListSync
    where
        K: fmt::Debug,
        FM: Fn(&mut WidgetTree, &Scope, Option<WidgetId>, &K, &T) -> H,
        FU: Fn(&mut WidgetTree, &mut H, &T),
    {
        // Validar ANTES de ejecutar `key_of` (closure del llamador).
        if !ensure_tree(&self.scope, tree, "VirtualList::refresh_mounted") {
            return self.disposed_sync();
        }
        let keys: Vec<K> = items.iter().map(key_of).collect();
        self.sync_impl(
            tree,
            items,
            &keys,
            mount_item,
            update_item,
            SyncRequest {
                viewport,
                revision: None,
                force_update: true,
            },
        )
    }

    /// Sincroniza con claves ya precomputadas (misma longitud que `items`).
    ///
    /// No vuelve a llamar a un `key_of`. Valida `len` y duplicados ANTES de
    /// mutar; una entrada inconsistente entra en pánico y deja lista y árbol
    /// intactos. Es ESTRUCTURAL como [`VirtualList::sync`]. **Recomendada para
    /// modelos grandes/demos**: precomputa `Vec<K>` una vez y evita `key_of`
    /// por frame.
    #[must_use]
    pub fn sync_keyed<T, FM, FU>(
        &mut self,
        tree: &mut WidgetTree,
        items: &[T],
        keys: &[K],
        mount_item: FM,
        update_item: FU,
        viewport: VirtualViewport,
    ) -> VirtualListSync
    where
        K: fmt::Debug,
        FM: Fn(&mut WidgetTree, &Scope, Option<WidgetId>, &K, &T) -> H,
        FU: Fn(&mut WidgetTree, &mut H, &T),
    {
        self.sync_impl(
            tree,
            items,
            keys,
            mount_item,
            update_item,
            SyncRequest {
                viewport,
                revision: None,
                force_update: false,
            },
        )
    }

    /// `sync_keyed` con revisión de contenido. Ver
    /// [`VirtualList::sync_with_revision`].
    #[must_use]
    pub fn sync_keyed_with_revision<T, FM, FU>(
        &mut self,
        tree: &mut WidgetTree,
        items: &[T],
        keys: &[K],
        mount_item: FM,
        update_item: FU,
        params: VirtualListSyncParams,
    ) -> VirtualListSync
    where
        K: fmt::Debug,
        FM: Fn(&mut WidgetTree, &Scope, Option<WidgetId>, &K, &T) -> H,
        FU: Fn(&mut WidgetTree, &mut H, &T),
    {
        self.sync_impl(
            tree,
            items,
            keys,
            mount_item,
            update_item,
            SyncRequest {
                viewport: params.viewport,
                revision: Some(params.revision),
                force_update: false,
            },
        )
    }

    fn sync_impl<T, FM, FU>(
        &mut self,
        tree: &mut WidgetTree,
        items: &[T],
        keys: &[K],
        mount_item: FM,
        update_item: FU,
        request: SyncRequest,
    ) -> VirtualListSync
    where
        K: fmt::Debug,
        FM: Fn(&mut WidgetTree, &Scope, Option<WidgetId>, &K, &T) -> H,
        FU: Fn(&mut WidgetTree, &mut H, &T),
    {
        let SyncRequest {
            viewport,
            revision,
            force_update,
        } = request;
        // Procedencia primero: con otro árbol no se ejecutan closures, no se
        // montan/actualizan filas ni se toca el foco o los spacers.
        if !ensure_tree(&self.scope, tree, "VirtualList::sync") {
            return self.disposed_sync();
        }
        if !self.is_live() || !tree.contains(self.rows.id()) {
            return self.disposed_sync();
        }
        assert_eq!(
            items.len(),
            keys.len(),
            "VirtualList: items y keys deben tener la misma longitud ({} vs {})",
            items.len(),
            keys.len()
        );

        let revision_changed =
            revision.is_some_and(|revision| self.last_revision != Some(revision));
        let model_changed = keys.len() != self.keys.len()
            || keys
                .iter()
                .zip(self.keys.iter())
                .any(|(key, current)| key != current);
        if model_changed {
            validate_unique_keys(keys);
        }
        let _ = self.prune_dead_tail(tree);

        let height = finite_non_negative(viewport.height);
        let width = finite_non_negative(viewport.width);
        let input_offset = finite_non_negative(viewport.offset_y);
        let width_changed = (width - self.width).abs() > HEIGHT_EPSILON;

        // Ancla visible ANTES de reemplazar claves o medidas.
        let (old_anchor_index, within_anchor) =
            self.first_visible(self.last_offset, self.last_viewport_height);
        let anchor_key = self.keys.get(old_anchor_index).cloned();
        let old_last_offset = self.last_offset;

        if width_changed {
            self.measured.clear();
        }
        self.width = width;

        if model_changed {
            // Los clones de K ocurren SOLO al cambiar el modelo: `keys` y su
            // índice O(1) necesitan dos copias propias. El camino de scroll no
            // clona claves.
            let mut new_keys = Vec::with_capacity(keys.len());
            let mut new_index: HashMap<K, usize> = HashMap::with_capacity(keys.len());
            for (index, key) in keys.iter().enumerate() {
                new_keys.push(key.clone());
                new_index.insert(key.clone(), index);
            }
            self.keys = new_keys;
            self.key_index = new_index;
            let mut measured = std::mem::take(&mut self.measured);
            measured.retain(|key, _| self.key_index.contains_key(key));
            self.measured = measured;
            self.rebuild_prefix();
        } else if width_changed {
            self.rebuild_prefix();
        }

        let total = self.total_height();
        let model_max_offset = (total - height).max(0.0);
        let scroll_total = total + self.tail_height;
        let max_offset = (scroll_total - height).max(0.0);
        let mut effective_offset = input_offset.min(max_offset);
        let anchor_target = anchor_key
            .as_ref()
            .and_then(|anchor| self.key_index.get(anchor).map(|index| (anchor, *index)));
        if (model_changed || width_changed)
            && (input_offset - old_last_offset).abs() <= HEIGHT_EPSILON
            && input_offset <= model_max_offset + HEIGHT_EPSILON
            && let Some((anchor, index)) = anchor_target
        {
            let item_height = self.height_for_key(anchor);
            let within = within_anchor.min(item_height.max(0.0));
            effective_offset = (self.prefix[index] + within).max(0.0).min(max_offset);
        }
        let offset_request =
            ((effective_offset - input_offset).abs() > HEIGHT_EPSILON).then_some(effective_offset);

        let range = self.range_for_offset(effective_offset, height);
        let range_changed = range != self.range;
        let should_reconcile = model_changed
            || range_changed
            || revision_changed
            || force_update
            || self.keyed.len() != range.len();

        if should_reconcile {
            let rows = self.rows.id();
            let target_keys: Vec<K> = self.keys[range.clone()].to_vec();
            self.clear_focus_for_removed(tree, &target_keys);
            if !tree.contains(rows) {
                return self.disposed_sync();
            }
            self.keyed.set_items_keyed(
                tree,
                rows,
                &items[range.clone()],
                &keys[range.clone()],
                mount_item,
                update_item,
            );
        }

        if let Some(revision) = revision {
            self.last_revision = Some(revision);
        }
        self.range = range.clone();
        self.last_offset = effective_offset;
        self.last_viewport_height = height;
        self.apply_spacers(tree);

        VirtualListSync {
            range,
            model_len: self.keys.len(),
            mounted: self.keyed.len(),
            total_height: total,
            spacer_top: self.spacer_top,
            spacer_bottom: self.spacer_bottom,
            offset: effective_offset,
            offset_request,
            range_changed,
        }
    }

    /// Mide los nodos raíz montados tras un layout y refina el prefijo.
    ///
    /// Debe llamarse DESPUÉS de `WidgetTree::compute_layout` (y antes de
    /// construir la escena del frame). Mide cada raíz viva del subárbol de
    /// cada fila con su `layout.size.height` (border-box; los márgenes
    /// externos de la raíz NO se suman y las raíces virtualizadas no deben
    /// usarlos); si una fila tiene varias raíces, su altura es la suma de esas
    /// raíces más los `item_gap` internos (el `gap` del contenedor de filas se
    /// aplica entre nodos hermanos).
    ///
    /// La primera medición de una clave se registra siempre. Las siguientes
    /// solo si difieren en más de [`HEIGHT_EPSILON`]. También mide el `tail`
    /// opcional (extensión de scroll fuera del modelo). `changed` es `true`
    /// solo si el prefijo numérico o el tail cambiaron; los spacers se
    /// re-aplican si cambió el prefijo. Devuelve un `offset_request` para
    /// conservar el ancla visible, ya clampado al máximo vigente (modelo +
    /// tail − último viewport). La lista no mueve el scroll.
    ///
    /// Sin layout computado (`WidgetTree::layout` devuelve `None`) no mide
    /// nada. Es no-op si la lista ya fue desmontada.
    #[must_use]
    pub fn refine(&mut self, tree: &mut WidgetTree) -> VirtualRefine {
        // Procedencia primero: no medir, ni tocar spacers, con otro árbol.
        if !ensure_tree(&self.scope, tree, "VirtualList::refine") {
            return self.empty_refine();
        }
        if !self.is_live() || !tree.contains(self.rows.id()) {
            return self.empty_refine();
        }
        let mut tail_changed = self.prune_dead_tail(tree);

        let (old_anchor_index, within_anchor) =
            self.first_visible(self.last_offset, self.last_viewport_height);
        let anchor_key = self.keys.get(old_anchor_index).cloned();
        tail_changed |= self.update_tail_height(tree);

        let mut updates: Vec<(K, f32)> = Vec::new();
        for (index, item) in self.keyed.iter().enumerate() {
            let roots = self.keyed.item_roots_at(index).unwrap_or(&[]);
            let mut roots_height = 0.0;
            let mut measured_roots = 0_usize;
            for root in roots {
                if !tree.contains(*root) {
                    continue;
                }
                if let Some(layout) = tree.layout(*root) {
                    roots_height += finite_non_negative(layout.size.height);
                    measured_roots += 1;
                }
            }
            if measured_roots == 0 {
                continue;
            }
            let height = finite_non_negative(
                roots_height + self.options.item_gap * (measured_roots.saturating_sub(1) as f32),
            );
            let existing_measured = self.measured.get(&item.key).copied();
            // La PRIMERA medida se acepta siempre; una existente solo se
            // reemplaza si difiere más de la tolerancia.
            let should_update =
                existing_measured.is_none_or(|old| (height - old).abs() > HEIGHT_EPSILON);
            if should_update {
                updates.push((item.key.clone(), height));
            }
        }

        let measured = updates.len();
        let mut prefix_changed = false;
        if measured > 0 {
            let old_prefix = self.prefix.clone();
            for (key, height) in updates {
                self.set_measured(key, height);
            }
            // Toda medida aceptada se refleja en el prefijo, aunque su delta
            // individual sea menor que la tolerancia.
            self.rebuild_prefix();
            prefix_changed = !prefixes_close(&old_prefix, &self.prefix);
        }

        let changed = prefix_changed || tail_changed;
        if !changed {
            return VirtualRefine {
                measured,
                changed: false,
                total_height: self.total_height(),
                offset_request: None,
            };
        }

        let total = self.total_height();
        let offset_request = self.anchor_offset_request(total, anchor_key.as_ref(), within_anchor);
        if prefix_changed {
            self.apply_spacers(tree);
        }

        VirtualRefine {
            measured,
            changed,
            total_height: total,
            offset_request,
        }
    }

    /// Vacía TODAS las medidas (cambio de tema/fuente/reflow externo),
    /// reconstruye prefijo/spacers y devuelve el estado.
    ///
    /// `changed` compara el prefijo anterior con el reconstruido (y el alto
    /// del tail) con [`HEIGHT_EPSILON`]; el `offset_request` se clampa igual
    /// que en [`VirtualList::refine`] usando el último alto de viewport.
    /// Después de invalidar, el llamador debe re-ejecutar layout y
    /// [`VirtualList::refine`] para volver a medir.
    #[must_use]
    pub fn invalidate_measurements(&mut self, tree: &mut WidgetTree) -> VirtualRefine {
        // Procedencia primero: no invalidar medidas ni tocar spacers con otro
        // árbol.
        if !ensure_tree(&self.scope, tree, "VirtualList::invalidate_measurements") {
            return self.empty_refine();
        }
        if !self.is_live() || !tree.contains(self.rows.id()) {
            return self.empty_refine();
        }
        let mut tail_changed = self.prune_dead_tail(tree);
        let (old_anchor_index, within_anchor) =
            self.first_visible(self.last_offset, self.last_viewport_height);
        let anchor_key = self.keys.get(old_anchor_index).cloned();
        tail_changed |= self.update_tail_height(tree);
        let old_prefix = self.prefix.clone();

        self.measured.clear();
        self.rebuild_prefix();
        let prefix_changed = !prefixes_close(&old_prefix, &self.prefix);
        let changed = prefix_changed || tail_changed;
        let total = self.total_height();
        let offset_request = self.anchor_offset_request(total, anchor_key.as_ref(), within_anchor);
        self.apply_spacers(tree);

        VirtualRefine {
            measured: 0,
            changed,
            total_height: total,
            offset_request: if changed { offset_request } else { None },
        }
    }

    /// Offset de ancla para el prefijo/total actuales.
    ///
    /// Si el último offset vive en la región del `tail`, no se re-ancla (para
    /// no pelear con la evitación de IME); solo se pide clamp si el nuevo
    /// máximo de scroll quedó por debajo.
    fn anchor_offset_request(
        &self,
        total: f32,
        anchor_key: Option<&K>,
        within_anchor: f32,
    ) -> Option<f32> {
        let model_max = (total - self.last_viewport_height).max(0.0);
        let max_offset = (total + self.tail_height - self.last_viewport_height).max(0.0);
        if self.last_offset > max_offset + HEIGHT_EPSILON {
            return Some(max_offset);
        }
        if self.last_offset > model_max + HEIGHT_EPSILON {
            return None;
        }
        let anchor = anchor_key?;
        let index = *self.key_index.get(anchor)?;
        let item_height = self.height_for_key(anchor);
        let within = within_anchor.min(item_height.max(0.0));
        let desired = (self.prefix[index] + within).max(0.0).min(max_offset);
        ((desired - self.last_offset).abs() > HEIGHT_EPSILON).then_some(desired)
    }

    /// Limpia el tail si el árbol ya no lo contiene (desmontado por un scope
    /// externo o por el usuario). A partir de aquí no infla el scroll.
    fn prune_dead_tail(&mut self, tree: &WidgetTree) -> bool {
        let mut changed = false;
        if self.tail.is_some_and(|tail| !tree.contains(tail)) {
            self.tail = None;
            changed = true;
        }
        if self.tail.is_none() && self.tail_height != 0.0 {
            self.tail_height = 0.0;
            changed = true;
        }
        changed
    }

    /// Mide el tail (si existe) y actualiza su contribución al scroll.
    /// Devuelve `true` si el alto cambió más de [`HEIGHT_EPSILON`].
    fn update_tail_height(&mut self, tree: &WidgetTree) -> bool {
        let Some(tail) = self.tail else {
            self.tail_height = 0.0;
            return false;
        };
        if !tree.contains(tail) {
            return false;
        }
        let Some(layout) = tree.layout(tail) else {
            return false;
        };
        let height = finite_non_negative(layout.size.height);
        if (height - self.tail_height).abs() > HEIGHT_EPSILON {
            self.tail_height = height;
            true
        } else {
            false
        }
    }

    /// Longitud del modelo completo (claves), no de la ventana montada.
    #[must_use]
    pub fn model_len(&self) -> usize {
        if self.is_live() { self.keys.len() } else { 0 }
    }

    /// Rango de índices del modelo montado en la última reconciliación.
    #[must_use]
    pub fn mounted_range(&self) -> Range<usize> {
        if self.is_live() {
            self.range.clone()
        } else {
            0..0
        }
    }

    /// Número de claves registradas en la ventana de la última
    /// reconciliación. Tras [`VirtualList::dismount`] es `0`.
    #[must_use]
    pub fn mounted_count(&self) -> usize {
        if self.is_live() { self.keyed.len() } else { 0 }
    }

    /// Alto total vigente del modelo (medidas + estimaciones + gaps). NO
    /// incluye el `tail`: usa [`VirtualList::scroll_extent`] para la extensión
    /// scrolleable completa.
    #[must_use]
    pub fn total_height(&self) -> f32 {
        if !self.is_live() || self.keys.is_empty() {
            0.0
        } else {
            finite_non_negative(self.prefix[self.keys.len()] - self.options.item_gap)
        }
    }

    /// Extensión scrolleable total: alto del modelo + alto medido del `tail`.
    #[must_use]
    pub fn scroll_extent(&self) -> f32 {
        if self.is_live() {
            finite_non_negative(self.total_height() + self.tail_height)
        } else {
            0.0
        }
    }

    /// Opciones saneadas con las que se montó la lista.
    #[must_use]
    pub fn options(&self) -> VirtualListOptions {
        self.options
    }

    /// Vista READ-ONLY de la reconciliación por clave de la ventana.
    #[must_use]
    pub fn keyed(&self) -> &KeyedList<K, H> {
        &self.keyed
    }

    /// Scroll container adoptado en [`VirtualList::mount`].
    #[must_use]
    pub fn scroll_container(&self) -> WidgetId {
        self.scroll_container
    }

    /// Contenedor interno `content` (read-only), o `None` tras
    /// [`VirtualList::dismount`]. No mutes su lista de hijos por fuera de la
    /// lista: `top/rows/bottom/tail` son contrato interno.
    #[must_use]
    pub fn content(&self) -> Option<WidgetId> {
        self.is_live().then_some(self.content.id())
    }

    /// Contenedor de filas montadas (read-only), o `None` tras
    /// [`VirtualList::dismount`]. No mutes sus hijos.
    #[must_use]
    pub fn rows_container(&self) -> Option<WidgetId> {
        self.is_live().then_some(self.rows.id())
    }

    /// Tail adoptado, si se montó con [`VirtualList::mount_with_tail`].
    ///
    /// Getter sin árbol: devuelve `None` tras [`VirtualList::dismount`]. Si el
    /// tail fue desmontado externamente, `sync`/`refine`/`invalidate` lo
    /// detectan y limpian antes de calcular.
    #[must_use]
    pub fn tail(&self) -> Option<WidgetId> {
        if self.is_live() { self.tail } else { None }
    }

    /// Clave de la posición `index` del modelo.
    pub(crate) fn key_at(&self, index: usize) -> Option<&K> {
        if self.is_live() {
            self.keys.get(index)
        } else {
            None
        }
    }

    /// Claves del modelo, en orden.
    pub(crate) fn model_keys(&self) -> &[K] {
        if self.is_live() { &self.keys } else { &[] }
    }

    /// Índice O(1) de `key` en el modelo completo, o `None` si no existe o la
    /// lista está desmontada.
    #[must_use]
    pub fn index_of(&self, key: &K) -> Option<usize> {
        if self.is_live() {
            self.key_index.get(key).copied()
        } else {
            None
        }
    }

    /// Offset del inicio del item `index`, o `None` fuera de rango/desmontado.
    #[must_use]
    pub fn offset_for_index(&self, index: usize) -> Option<f32> {
        if self.is_live() && index < self.keys.len() {
            self.prefix.get(index).copied()
        } else {
            None
        }
    }

    /// Offset del inicio de `key`, o `None` si no existe/desmontado.
    #[must_use]
    pub fn offset_for_key(&self, key: &K) -> Option<f32> {
        let index = self.index_of(key)?;
        self.offset_for_index(index)
    }

    fn is_live(&self) -> bool {
        !self.scope.disposed()
    }

    fn empty_refine(&self) -> VirtualRefine {
        VirtualRefine {
            measured: 0,
            changed: false,
            total_height: self.total_height(),
            offset_request: None,
        }
    }

    /// Resultado no-op para una lista ya desmontada.
    fn disposed_sync(&self) -> VirtualListSync {
        VirtualListSync {
            range: self.mounted_range(),
            model_len: self.model_len(),
            mounted: 0,
            total_height: self.total_height(),
            spacer_top: self.spacer_top,
            spacer_bottom: self.spacer_bottom,
            offset: self.last_offset,
            offset_request: None,
            range_changed: false,
        }
    }

    /// Limpia el foco si vive en el subárbol de una fila que ya no está en
    /// `target_keys`. Se llama ANTES de `KeyedList::set_items`, que desmonta
    /// esas filas.
    fn clear_focus_for_removed(&self, tree: &mut WidgetTree, target_keys: &[K]) {
        let Some(focus) = tree.focused() else {
            return;
        };
        if !tree.contains(focus) {
            tree.set_focus(None);
            return;
        }
        let mut clears = false;
        for (index, item) in self.keyed.iter().enumerate() {
            if target_keys.iter().any(|key| key == &item.key) {
                continue;
            }
            let roots = self.keyed.item_roots_at(index).unwrap_or(&[]);
            if roots
                .iter()
                .any(|root| subtree_contains(tree, *root, focus))
            {
                clears = true;
                break;
            }
        }
        if clears {
            tree.set_focus(None);
        }
    }

    /// Altura vigente de una clave: medida si existe, estimada si no.
    fn height_for_key(&self, key: &K) -> f32 {
        finite_non_negative(
            self.measured
                .get(key)
                .copied()
                .unwrap_or(self.options.estimated_item_height),
        )
    }

    /// Registra o reemplaza la medida de una clave, saneada.
    fn set_measured(&mut self, key: K, height: f32) {
        self.measured.insert(key, finite_non_negative(height));
    }

    /// Reconstruye `prefix` a partir de claves, medidas y opciones. El
    /// resultado es siempre finito y monótono.
    fn rebuild_prefix(&mut self) {
        let mut prefix = Vec::with_capacity(self.keys.len() + 1);
        prefix.push(0.0);
        for key in &self.keys {
            let previous = prefix[prefix.len() - 1];
            let next = previous + self.height_for_key(key) + self.options.item_gap;
            prefix.push(if next.is_finite() {
                next.max(previous)
            } else {
                f32::MAX
            });
        }
        self.prefix = prefix;
    }

    /// Primer item visible (SIN overscan) para un offset y alto de viewport.
    /// Devuelve su índice y el offset del viewport respecto a su inicio.
    fn first_visible(&self, offset: f32, viewport_height: f32) -> (usize, f32) {
        let len = self.keys.len();
        if len == 0 {
            return (0, 0.0);
        }
        let total = self.total_height();
        let offset = finite_non_negative(offset).min((total - viewport_height).max(0.0));
        let gap = self.options.item_gap;
        let start = if offset <= 0.0 {
            0
        } else {
            self.prefix[1..].partition_point(|&start_plus_gap| start_plus_gap <= offset + gap)
        };
        let start = start.min(len - 1);
        let within = finite_non_negative(offset - self.prefix[start]);
        (start, within)
    }

    /// Rango visible + overscan para un offset y alto de viewport.
    fn range_for_offset(&self, offset: f32, viewport_height: f32) -> Range<usize> {
        let len = self.keys.len();
        if len == 0 {
            return 0..0;
        }
        let total = self.total_height();
        let offset = finite_non_negative(offset).min((total - viewport_height).max(0.0));
        let gap = self.options.item_gap;
        let mut start = if offset <= 0.0 {
            0
        } else {
            self.prefix[1..].partition_point(|&start_plus_gap| start_plus_gap <= offset + gap)
        };
        start = start.min(len);

        let visible_end = offset + viewport_height;
        let mut end = self
            .prefix
            .partition_point(|&start_offset| start_offset < visible_end)
            .min(len);
        if end < start {
            end = start;
        }

        let overscan = self.options.overscan;
        start = start.saturating_sub(overscan);
        end = end.saturating_add(overscan).min(len);
        if end < start {
            end = start;
        }
        start..end
    }

    /// Altos de spacer superior/inferior para el rango dado, finitos.
    fn spacers_for_range(&self, range: &Range<usize>) -> (f32, f32) {
        let len = self.keys.len();
        let total = self.total_height();
        let start = range.start.min(len);
        let end = range.end.min(len).max(start);
        let top = finite_non_negative(self.prefix.get(start).copied().unwrap_or(0.0));
        if end == start {
            return (top, finite_non_negative(total - top));
        }
        let rows_height =
            finite_non_negative(self.prefix[end] - self.prefix[start] - self.options.item_gap);
        (top, finite_non_negative(total - top - rows_height))
    }

    /// Aplica los spacers del rango actual, evitando `set_style` si el alto
    /// no cambió (un scroll dentro del overscan no debe pedir layout).
    fn apply_spacers(&mut self, tree: &mut WidgetTree) {
        let (top, bottom) = self.spacers_for_range(&self.range);
        if (top - self.spacer_top).abs() > f32::EPSILON {
            self.top_spacer.set_style(tree, spacer_style(top));
            self.spacer_top = top;
        }
        if (bottom - self.spacer_bottom).abs() > f32::EPSILON {
            self.bottom_spacer.set_style(tree, spacer_style(bottom));
            self.spacer_bottom = bottom;
        }
    }
}

/// ¿`candidate` es `node` o un ancestro suyo? Todos los ids deben estar vivos.
fn is_ancestor_or_self(tree: &WidgetTree, candidate: WidgetId, node: WidgetId) -> bool {
    let mut cursor = Some(node);
    while let Some(id) = cursor {
        if id == candidate {
            return true;
        }
        if !tree.contains(id) {
            return false;
        }
        cursor = tree.parent(id);
    }
    false
}

/// ¿`focus` es `root` o un descendiente suyo? Ambos deben estar vivos.
fn subtree_contains(tree: &WidgetTree, root: WidgetId, focus: WidgetId) -> bool {
    if !tree.contains(root) || !tree.contains(focus) {
        return false;
    }
    let mut cursor = Some(focus);
    while let Some(id) = cursor {
        if id == root {
            return true;
        }
        if !tree.contains(id) {
            return false;
        }
        cursor = tree.parent(id);
    }
    false
}

/// ¿Dos prefijos son numéricamente iguales dentro de [`HEIGHT_EPSILON`]?
fn prefixes_close(old: &[f32], new: &[f32]) -> bool {
    old.len() == new.len()
        && old
            .iter()
            .zip(new)
            .all(|(old, new)| (old - new).abs() <= HEIGHT_EPSILON)
}

/// Pre-validación atómica O(n) de claves duplicadas.
fn validate_unique_keys<K: Eq + Hash + fmt::Debug>(keys: &[K]) {
    let mut seen = HashSet::with_capacity(keys.len());
    for (index, key) in keys.iter().enumerate() {
        if !seen.insert(key) {
            panic!(
                "clave duplicada en VirtualList: {key:?} \
                 (índice {index} repite una clave anterior)"
            );
        }
    }
}

/// Sanea un `f32` de layout: no finito o negativo → `0`.
fn finite_non_negative(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

/// Estilo del contenedor de contenido (columna al ancho del scroll).
fn content_style() -> Style {
    Style {
        flex_direction: FlexDirection::Column,
        size: Size {
            width: percent(1.0),
            height: auto(),
        },
        flex_shrink: 0.0,
        ..Style::default()
    }
}

/// Estilo de contenedor de filas: columna con el gap de items.
fn rows_style(item_gap: f32) -> Style {
    Style {
        flex_direction: FlexDirection::Column,
        size: Size {
            width: percent(1.0),
            height: auto(),
        },
        gap: Size {
            width: length(0.0),
            height: length(item_gap),
        },
        flex_shrink: 0.0,
        ..Style::default()
    }
}

/// Estilo de un spacer transparente de alto fijo.
fn spacer_style(height: f32) -> Style {
    Style {
        size: Size {
            width: percent(1.0),
            height: length(finite_non_negative(height)),
        },
        flex_shrink: 0.0,
        ..Style::default()
    }
}

// ---------------------------------------------------------------------------
// Tests (100 % CPU: WidgetTree headless, sin señales ni runtime).
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::BTreeMap;
    use std::panic::AssertUnwindSafe;
    use std::rc::Rc;

    use engine::taffy::prelude::{FlexDirection, length, percent};
    use engine::taffy::{Size, Style};
    use engine::tree::Paint;

    use super::*;

    /// Fila de prueba: clave estable y altura fija.
    #[derive(Debug, Clone)]
    struct Row {
        key: String,
        height: f32,
    }

    /// Handle de una fila de prueba (raíz + etiqueta hija enfocable).
    #[derive(Debug, Clone, Copy)]
    struct RowHandle {
        root: WidgetId,
        label: WidgetId,
    }

    /// Handle de una fila con dos raíces.
    #[derive(Debug, Clone, Copy)]
    struct PairHandle {
        first: WidgetId,
        second: WidgetId,
    }

    fn rows(count: usize, height: f32) -> Vec<Row> {
        (0..count)
            .map(|index| Row {
                key: format!("item-{index}"),
                height,
            })
            .collect()
    }

    #[allow(clippy::ptr_arg)]
    fn mount_row(
        tree: &mut WidgetTree,
        scope: &Scope,
        parent: Option<WidgetId>,
        _key: &String,
        row: &Row,
    ) -> RowHandle {
        let root = tree.create_widget(
            parent,
            Style {
                flex_direction: FlexDirection::Column,
                size: Size {
                    width: percent(1.0),
                    height: length(row.height),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let _ = scope.own_in(tree, root).expect("scope de fila vinculado");
        let label = tree.create_widget(Some(root), Style::default(), Paint::None);
        let _ = scope.own_in(tree, label).expect("scope de fila vinculado");
        RowHandle { root, label }
    }

    #[allow(clippy::ptr_arg)]
    fn update_row(_tree: &mut WidgetTree, _handle: &mut RowHandle, _row: &Row) {}

    #[allow(clippy::ptr_arg)]
    fn mount_pair(
        tree: &mut WidgetTree,
        scope: &Scope,
        parent: Option<WidgetId>,
        _key: &String,
        row: &Row,
    ) -> PairHandle {
        let style = Style {
            size: Size {
                width: percent(1.0),
                height: length(row.height),
            },
            flex_shrink: 0.0,
            ..Style::default()
        };
        let first = tree.create_widget(parent, style.clone(), Paint::None);
        let _ = scope.own_in(tree, first).expect("scope de fila vinculado");
        let second = tree.create_widget(parent, style, Paint::None);
        let _ = scope.own_in(tree, second).expect("scope de fila vinculado");
        PairHandle { first, second }
    }

    #[allow(clippy::ptr_arg)]
    fn update_pair(_tree: &mut WidgetTree, _handle: &mut PairHandle, _row: &Row) {}

    /// Árbol de prueba: raíz → scroll container (viewport fijo) → lista.
    #[allow(dead_code)]
    struct Rig {
        tree: WidgetTree,
        root: WidgetId,
        scroll: WidgetId,
        parent: Scope,
        list: VirtualList<String, RowHandle>,
        width: f32,
        height: f32,
    }

    impl Rig {
        fn new(options: VirtualListOptions, width: f32, height: f32) -> Self {
            let mut tree = WidgetTree::new();
            let root = tree.create_widget(None, Style::default(), Paint::None);
            let scroll = tree.create_widget(
                Some(root),
                Style {
                    flex_direction: FlexDirection::Column,
                    size: Size {
                        width: length(width),
                        height: length(height),
                    },
                    flex_shrink: 0.0,
                    ..Style::default()
                },
                Paint::None,
            );
            tree.set_scrollable(scroll, true);
            let parent = Scope::new();
            let list = VirtualList::mount(&mut tree, &parent, scroll, options);
            Self {
                tree,
                root,
                scroll,
                parent,
                list,
                width,
                height,
            }
        }

        fn viewport(&self, offset: f32) -> VirtualViewport {
            VirtualViewport::new(offset, self.height, self.width)
        }

        fn viewport_size(&self) -> Size<f32> {
            Size {
                width: self.width,
                height: self.height,
            }
        }

        fn compute(&mut self) {
            let viewport = self.viewport_size();
            let _ = self.tree.compute_layout(self.root, viewport);
        }

        fn needs_layout(&self) -> bool {
            self.tree.needs_layout(self.viewport_size())
        }

        fn sync_rows(&mut self, values: &[Row], offset: f32) -> VirtualListSync {
            let viewport = self.viewport(offset);
            self.list.sync(
                &mut self.tree,
                values,
                |row| row.key.clone(),
                mount_row,
                update_row,
                viewport,
            )
        }

        fn sync_rows_viewport(
            &mut self,
            values: &[Row],
            viewport: VirtualViewport,
        ) -> VirtualListSync {
            self.list.sync(
                &mut self.tree,
                values,
                |row| row.key.clone(),
                mount_row,
                update_row,
                viewport,
            )
        }

        fn sync_rows_with<FM, FU>(
            &mut self,
            values: &[Row],
            offset: f32,
            mount: FM,
            update: FU,
        ) -> VirtualListSync
        where
            FM: Fn(&mut WidgetTree, &Scope, Option<WidgetId>, &String, &Row) -> RowHandle,
            FU: Fn(&mut WidgetTree, &mut RowHandle, &Row),
        {
            let viewport = self.viewport(offset);
            self.list.sync(
                &mut self.tree,
                values,
                |row| row.key.clone(),
                mount,
                update,
                viewport,
            )
        }

        fn sync_rows_with_revision<FM, FU>(
            &mut self,
            values: &[Row],
            offset: f32,
            revision: u64,
            mount: FM,
            update: FU,
        ) -> VirtualListSync
        where
            FM: Fn(&mut WidgetTree, &Scope, Option<WidgetId>, &String, &Row) -> RowHandle,
            FU: Fn(&mut WidgetTree, &mut RowHandle, &Row),
        {
            let params = VirtualListSyncParams::new(self.viewport(offset), revision);
            self.list.sync_with_revision(
                &mut self.tree,
                values,
                |row| row.key.clone(),
                mount,
                update,
                params,
            )
        }

        fn rows(&self) -> WidgetId {
            self.list
                .rows_container()
                .expect("la lista viva expone rows_container")
        }

        fn mounted_ids(&self) -> Vec<(String, WidgetId)> {
            self.list
                .keyed()
                .iter()
                .map(|item| (item.key.clone(), item.handle.root))
                .collect()
        }

        fn layout_height(&self, id: WidgetId) -> f32 {
            self.tree
                .layout(id)
                .map_or(0.0, |layout| layout.size.height)
        }

        fn set_row_height(&mut self, key: &str, height: f32) {
            let id = self
                .list
                .keyed()
                .iter()
                .find(|item| item.key == key)
                .map(|item| item.handle.root)
                .expect("la fila debe estar montada");
            let mut style = self.tree.style(id).clone();
            style.size.height = length(height);
            self.tree.set_style(id, style);
        }
    }

    /// 5000 items, viewport representativo: solo ventana + overscan.
    #[test]
    fn five_thousand_items_mount_only_window() {
        let options = VirtualListOptions::new(32.0, 0.0, 2);
        let mut rig = Rig::new(options, 400.0, 600.0);
        let model = rows(5000, 32.0);

        let sync = rig.sync_rows(&model, 0.0);

        assert_eq!(sync.model_len, 5000);
        assert_eq!(rig.list.model_len(), 5000);
        assert_eq!(rig.list.scroll_container(), rig.scroll);
        assert_eq!(sync.range, rig.list.mounted_range());
        assert_eq!(sync.mounted, rig.list.mounted_count());
        assert_eq!(sync.mounted, sync.range.len());
        assert!(sync.mounted <= 25);
        assert_eq!(sync.range.start, 0);
        assert_eq!(sync.range.end, sync.mounted);
        assert_eq!(rig.tree.children(rig.rows()).len(), sync.mounted);

        rig.compute();
        let top = rig.layout_height(rig.list.top_spacer.id());
        let rows_height = rig.layout_height(rig.rows());
        let bottom = rig.layout_height(rig.list.bottom_spacer.id());
        assert!((sync.total_height - 160_000.0).abs() < 0.01);
        assert!((top + rows_height + bottom - sync.total_height).abs() < 0.01);
        assert!((rows_height - sync.mounted as f32 * 32.0).abs() < 0.01);
    }

    /// Los nodos estructurales no son tab stops; las filas del caller sí
    /// conservan su focusability.
    #[test]
    fn structural_nodes_are_not_tab_stops() {
        let mut rig = Rig::new(VirtualListOptions::new(40.0, 0.0, 0), 300.0, 200.0);
        let model = rows(1, 40.0);
        rig.sync_rows(&model, 0.0);

        let content = rig.list.content().expect("content viva");
        let rows_id = rig.rows();
        for (name, id) in [
            ("content", content),
            ("rows", rows_id),
            ("top_spacer", rig.list.top_spacer.id()),
            ("bottom_spacer", rig.list.bottom_spacer.id()),
        ] {
            assert!(
                !rig.tree.widget_data(id).focusable(),
                "{name} no debe ser tab stop"
            );
        }

        let row = rig
            .list
            .keyed()
            .iter()
            .next()
            .expect("fila montada")
            .handle
            .root;
        rig.tree.set_focusable(row, true);
        assert!(
            rig.tree.widget_data(row).focusable(),
            "la fila del caller debe seguir siendo focusable"
        );
    }

    /// Extremos, medio y modelo vacío.
    #[test]
    fn range_search_at_extremes_and_middle() {
        let options = VirtualListOptions::new(32.0, 0.0, 2);
        let mut rig = Rig::new(options, 400.0, 600.0);
        let model = rows(5000, 32.0);

        let top = rig.sync_rows(&model, 0.0);
        assert_eq!(top.range.start, 0);

        let middle = rig.sync_rows(&model, 80_000.0);
        assert!(middle.range.start <= 2500 && middle.range.end > 2500);

        let max_offset = 5000.0 * 32.0 - 600.0;
        let bottom = rig.sync_rows(&model, max_offset);
        assert_eq!(bottom.range.end, 5000);
        assert!(bottom.offset_request.is_none());
        assert_eq!(bottom.mounted, bottom.range.len());
        assert_eq!(
            rig.list.keyed().iter().last().map(|item| item.key.as_str()),
            Some("item-4999")
        );

        let empty: Vec<Row> = Vec::new();
        let emptied = rig.sync_rows(&empty, 0.0);
        assert_eq!(emptied.range, 0..0);
        assert_eq!(emptied.mounted, 0);
        assert_eq!(emptied.total_height, 0.0);
        assert_eq!(rig.list.model_len(), 0);
    }

    /// Alturas 60/200 medidas en post-layout refinan el prefijo; los spacers
    /// y el layout coinciden después del refine.
    #[test]
    fn variable_heights_refine_prefix_and_range() {
        let options = VirtualListOptions::new(32.0, 0.0, 2);
        let mut rig = Rig::new(options, 300.0, 100.0);
        let model = vec![
            Row {
                key: String::from("item-0"),
                height: 60.0,
            },
            Row {
                key: String::from("item-1"),
                height: 200.0,
            },
            Row {
                key: String::from("item-2"),
                height: 60.0,
            },
            Row {
                key: String::from("item-3"),
                height: 200.0,
            },
        ];

        let initial = rig.sync_rows(&model, 0.0);
        assert_eq!(initial.range, 0..4);
        assert!((initial.total_height - 128.0).abs() < 0.01);

        rig.compute();
        let refined = rig.list.refine(&mut rig.tree);
        assert!(refined.changed);
        assert_eq!(refined.measured, 4);
        assert!((refined.total_height - 520.0).abs() < 0.01);
        assert!((rig.list.total_height() - 520.0).abs() < 0.01);
        assert!(refined.offset_request.is_none());
        assert!((rig.layout_height(rig.list.top_spacer.id())).abs() < 0.01);
        assert!((rig.layout_height(rig.rows()) - 520.0).abs() < 0.01);
        assert!((rig.layout_height(rig.list.bottom_spacer.id())).abs() < 0.01);

        let again = rig.list.refine(&mut rig.tree);
        assert!(!again.changed);
        assert_eq!(again.measured, 0);

        // Con overscan=2 el modelo de 4 filas sigue entero montado aunque el
        // offset caiga dentro del item 1: la ventana es 0..4 y los spacers no
        // cambian.
        let scrolled = rig.sync_rows(&model, 100.0);
        assert_eq!(scrolled.range, 0..4);

        rig.compute();
        assert!((rig.layout_height(rig.list.top_spacer.id())).abs() < 0.01);
        assert!((rig.layout_height(rig.rows()) - 520.0).abs() < 0.01);
        assert!((rig.layout_height(rig.list.bottom_spacer.id())).abs() < 0.01);
    }

    /// Primera medida igual a la estimación: measured > 0 pero changed false.
    #[test]
    fn first_measurement_equal_estimate_is_not_changed() {
        let options = VirtualListOptions::new(40.0, 0.0, 2);
        let mut rig = Rig::new(options, 300.0, 200.0);
        let model = rows(5, 40.0);

        rig.sync_rows(&model, 0.0);
        rig.compute();
        let refined = rig.list.refine(&mut rig.tree);
        assert_eq!(refined.measured, 5);
        assert!(!refined.changed);
        assert!((refined.total_height - 200.0).abs() < 0.01);
    }

    /// Primera medida sub-epsilon: el prefijo se reconstruye igualmente y no
    /// diverge de `measured`; `changed` depende del cambio agregado. Las
    /// alturas reales son enteras para respetar el layout redondeado.
    #[test]
    fn sub_epsilon_first_measurement_rebuilds_prefix() {
        let options = VirtualListOptions::new(31.8, 0.0, 0);
        let mut one = Rig::new(options, 300.0, 100.0);
        let model_one = rows(1, 32.0);
        one.sync_rows(&model_one, 0.0);
        one.compute();
        let refined = one.list.refine(&mut one.tree);
        assert_eq!(refined.measured, 1);
        assert!(!refined.changed);
        assert!((one.list.total_height() - 32.0).abs() < 0.001);
        assert!((one.list.prefix[1] - 32.0).abs() < 0.001);
        let measured0 = one
            .list
            .measured
            .get("item-0")
            .copied()
            .expect("medida de item-0");
        assert!((measured0 - 32.0).abs() < 0.001);

        let options = VirtualListOptions::new(31.4, 0.0, 0);
        let mut two = Rig::new(options, 300.0, 100.0);
        let model_two = rows(2, 32.0);
        two.sync_rows(&model_two, 0.0);
        two.compute();
        let refined = two.list.refine(&mut two.tree);
        assert_eq!(refined.measured, 2);
        assert!(
            refined.changed,
            "dos deltas de 0.6/1.2 superan la tolerancia en el prefijo"
        );
        assert!((two.list.total_height() - 64.0).abs() < 0.001);
        assert!((two.list.offset_for_index(1).unwrap() - 32.0).abs() < 0.001);
        assert!((two.list.prefix[2] - 64.0).abs() < 0.001);
    }

    /// Un cambio de ancho invalida las alturas medidas.
    #[test]
    fn width_change_resets_measured_heights() {
        let options = VirtualListOptions::new(32.0, 0.0, 2);
        let mut rig = Rig::new(options, 300.0, 100.0);
        let model = vec![
            Row {
                key: String::from("item-0"),
                height: 60.0,
            },
            Row {
                key: String::from("item-1"),
                height: 200.0,
            },
            Row {
                key: String::from("item-2"),
                height: 60.0,
            },
            Row {
                key: String::from("item-3"),
                height: 200.0,
            },
        ];

        rig.sync_rows(&model, 0.0);
        rig.compute();
        let refined = rig.list.refine(&mut rig.tree);
        assert!((refined.total_height - 520.0).abs() < 0.01);

        let resized = rig.list.sync(
            &mut rig.tree,
            &model,
            |row| row.key.clone(),
            mount_row,
            update_row,
            VirtualViewport::new(0.0, 100.0, 500.0),
        );
        assert!((resized.total_height - 128.0).abs() < 0.01);
    }

    /// `invalidate_measurements` vacía medidas y reconstruye prefijo/spacers;
    /// sirve para cambios de tema/fuente y de estilo de fila.
    #[test]
    fn invalidate_measurements_rebuilds_after_style_revision() {
        let options = VirtualListOptions::new(32.0, 0.0, 2);
        let mut rig = Rig::new(options, 300.0, 100.0);
        let model = vec![
            Row {
                key: String::from("item-0"),
                height: 60.0,
            },
            Row {
                key: String::from("item-1"),
                height: 200.0,
            },
            Row {
                key: String::from("item-2"),
                height: 60.0,
            },
            Row {
                key: String::from("item-3"),
                height: 200.0,
            },
        ];

        rig.sync_rows(&model, 0.0);
        rig.compute();
        assert!((rig.list.refine(&mut rig.tree).total_height - 520.0).abs() < 0.01);

        let invalidated = rig.list.invalidate_measurements(&mut rig.tree);
        assert!(invalidated.changed);
        assert!((invalidated.total_height - 128.0).abs() < 0.01);

        rig.compute();
        assert!((rig.list.refine(&mut rig.tree).total_height - 520.0).abs() < 0.01);

        rig.set_row_height("item-1", 300.0);
        let invalidated = rig.list.invalidate_measurements(&mut rig.tree);
        assert!(invalidated.changed);
        rig.compute();
        let refined = rig.list.refine(&mut rig.tree);
        assert!(refined.changed);
        assert!((refined.total_height - 620.0).abs() < 0.01);
    }

    /// El gap suma en total/spacers y el overscan usa las medidas.
    #[test]
    fn gap_overscan_and_measurements_agree() {
        let options = VirtualListOptions::new(40.0, 5.0, 1);
        let mut rig = Rig::new(options, 300.0, 100.0);
        let model = rows(10, 40.0);

        let initial = rig.sync_rows(&model, 0.0);
        assert_eq!(initial.range, 0..4);
        assert!((initial.total_height - 445.0).abs() < 0.01);
        rig.compute();
        let _ = rig.list.refine(&mut rig.tree);

        let scrolled = rig.sync_rows(&model, 95.0);
        assert_eq!(scrolled.range, 1..6);
        assert!((scrolled.total_height - 445.0).abs() < 0.01);
        rig.compute();
        let top = rig.layout_height(rig.list.top_spacer.id());
        let rows_height = rig.layout_height(rig.rows());
        let bottom = rig.layout_height(rig.list.bottom_spacer.id());
        assert!((top - 45.0).abs() < 0.01);
        assert!((rows_height - 220.0).abs() < 0.01);
        assert!((bottom - 180.0).abs() < 0.01);
        assert!((top + rows_height + bottom - 445.0).abs() < 0.01);
    }

    /// Insertar antes de la ventana conserva el ancla lógica.
    #[test]
    fn insert_before_window_preserves_logical_anchor() {
        let options = VirtualListOptions::new(40.0, 0.0, 0);
        let mut rig = Rig::new(options, 300.0, 200.0);
        let model = rows(200, 40.0);

        let before = rig.sync_rows(&model, 1000.0);
        assert_eq!(before.range, 25..30);
        let anchor_id = rig
            .list
            .keyed()
            .iter()
            .find(|item| item.key == "item-25")
            .map(|item| item.handle.root)
            .expect("item-25 montado");

        let mut with_new = vec![Row {
            key: String::from("item-new"),
            height: 40.0,
        }];
        with_new.extend(model.iter().cloned());

        let after = rig.sync_rows(&with_new, 1000.0);
        assert_eq!(after.offset_request, Some(1040.0));
        assert_eq!(after.offset, 1040.0);
        assert_eq!(after.range, 26..31);
        let anchor_after = rig
            .list
            .keyed()
            .iter()
            .find(|item| item.key == "item-25")
            .map(|item| item.handle.root)
            .expect("item-25 sigue montado");
        assert_eq!(anchor_after, anchor_id);
        assert!(rig.tree.contains(anchor_id));

        let stable = rig.sync_rows(&with_new, 1040.0);
        assert_eq!(stable.offset_request, None);
        assert_eq!(stable.range, 26..31);
    }

    /// Quitar antes de la ventana conserva el ancla lógica.
    #[test]
    fn remove_before_window_preserves_logical_anchor() {
        let options = VirtualListOptions::new(40.0, 0.0, 0);
        let mut rig = Rig::new(options, 300.0, 200.0);
        let model = rows(200, 40.0);

        let before = rig.sync_rows(&model, 1000.0);
        assert_eq!(before.range, 25..30);
        let anchor_id = rig
            .list
            .keyed()
            .iter()
            .find(|item| item.key == "item-25")
            .map(|item| item.handle.root)
            .expect("item-25 montado");

        let without_first: Vec<Row> = model.iter().skip(1).cloned().collect();
        let after = rig.sync_rows(&without_first, 1000.0);
        assert_eq!(after.offset_request, Some(960.0));
        assert_eq!(after.range, 24..29);
        let anchor_after = rig
            .list
            .keyed()
            .iter()
            .find(|item| item.key == "item-25")
            .map(|item| item.handle.root)
            .expect("item-25 sigue montado");
        assert_eq!(anchor_after, anchor_id);
        assert!(rig.tree.contains(anchor_id));
    }

    /// Reordenar antes de la ventana también conserva el ancla lógica.
    #[test]
    fn reorder_before_window_preserves_logical_anchor() {
        let options = VirtualListOptions::new(40.0, 0.0, 0);
        let mut rig = Rig::new(options, 300.0, 200.0);
        let model = rows(200, 40.0);

        let before = rig.sync_rows(&model, 1000.0);
        assert_eq!(before.range, 25..30);
        let anchor_id = rig
            .list
            .keyed()
            .iter()
            .find(|item| item.key == "item-25")
            .map(|item| item.handle.root)
            .expect("item-25 montado");

        let mut reordered = Vec::with_capacity(model.len());
        reordered.push(model[25].clone());
        for (index, row) in model.iter().enumerate() {
            if index != 25 {
                reordered.push(row.clone());
            }
        }

        let after = rig.sync_rows(&reordered, 1000.0);
        assert_eq!(after.offset_request, Some(0.0));
        assert_eq!(after.range, 0..5);
        let anchor_after = rig
            .list
            .keyed()
            .iter()
            .find(|item| item.key == "item-25")
            .map(|item| item.handle.root)
            .expect("item-25 sigue montado");
        assert_eq!(anchor_after, anchor_id);
    }

    /// Las claves que permanecen conservan su `WidgetId`.
    #[test]
    fn overlapping_window_keeps_widget_ids() {
        let options = VirtualListOptions::new(40.0, 0.0, 0);
        let mut rig = Rig::new(options, 300.0, 200.0);
        let model = rows(100, 40.0);

        rig.sync_rows(&model, 0.0);
        let before = rig.mounted_ids();
        assert_eq!(before.len(), 5);

        rig.sync_rows(&model, 40.0);
        let after = rig.mounted_ids();
        assert_eq!(after.len(), 5);

        let before_map: BTreeMap<_, _> = before.into_iter().collect();
        let after_map: BTreeMap<_, _> = after.into_iter().collect();
        for key in ["item-1", "item-2", "item-3", "item-4"] {
            assert_eq!(before_map.get(key), after_map.get(key));
        }
        assert!(!rig.tree.contains(*before_map.get("item-0").unwrap()));
    }

    /// El foco en una fila que sale de la ventana se limpia.
    #[test]
    fn focus_leaving_window_is_cleared_before_unmount() {
        let options = VirtualListOptions::new(40.0, 0.0, 0);
        let mut rig = Rig::new(options, 300.0, 200.0);
        let model = rows(100, 40.0);

        rig.sync_rows(&model, 0.0);
        let label = rig
            .list
            .keyed()
            .iter()
            .find(|item| item.key == "item-0")
            .map(|item| item.handle.label)
            .expect("item-0 montado");
        rig.tree.set_focusable(label, true);
        rig.tree.set_focus(Some(label));
        assert_eq!(rig.tree.focused(), Some(label));

        let same = rig.sync_rows(&model, 0.0);
        assert!(!same.range_changed);
        assert_eq!(rig.tree.focused(), Some(label));

        rig.sync_rows(&model, 2000.0);
        assert!(!rig.tree.contains(label));
        assert_eq!(rig.tree.focused(), None);
        if let Some(focused) = rig.tree.focused() {
            assert!(rig.tree.contains(focused));
        }
    }

    /// Scroll dentro del overscan: misma ventana, mismos ids, cero layout.
    #[test]
    fn scroll_inside_overscan_does_not_reconcile_or_layout() {
        let options = VirtualListOptions::new(32.0, 0.0, 2);
        let mut rig = Rig::new(options, 400.0, 600.0);
        let model = rows(5000, 32.0);

        let initial = rig.sync_rows(&model, 0.0);
        rig.compute();
        assert!(!rig.needs_layout());
        let before_ids = rig.mounted_ids();
        let before_children = rig.tree.children(rig.rows()).to_vec();
        let before_len = rig.tree.len();

        let inside = rig.sync_rows(&model, 4.0);
        assert_eq!(inside.range, initial.range);
        assert!(!inside.range_changed);
        assert_eq!(rig.mounted_ids(), before_ids);
        assert_eq!(rig.tree.children(rig.rows()), before_children.as_slice());
        assert_eq!(rig.tree.len(), before_len);
        assert!(!rig.needs_layout());

        let crossed = rig.sync_rows(&model, 40.0);
        assert!(crossed.range_changed);
        assert_ne!(crossed.range, initial.range);
        assert_eq!(crossed.range.end, initial.range.end + 1);
        assert!(rig.needs_layout());
    }

    /// `dismount` vuelve al baseline y los getters reflejan 0/None.
    #[test]
    fn dismount_returns_to_baseline_and_clears_state() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scroll = tree.create_widget(
            Some(root),
            Style {
                flex_direction: FlexDirection::Column,
                size: Size {
                    width: length(300.0),
                    height: length(200.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(scroll, true);
        let baseline = tree.len();
        let parent = Scope::new();
        let mut list: VirtualList<String, RowHandle> = VirtualList::mount(
            &mut tree,
            &parent,
            scroll,
            VirtualListOptions::new(40.0, 0.0, 0),
        );
        let model = rows(50, 40.0);
        let _ = list.sync(
            &mut tree,
            &model,
            |row| row.key.clone(),
            mount_row,
            update_row,
            VirtualViewport::new(0.0, 200.0, 300.0),
        );
        let mounted: Vec<WidgetId> = list.keyed().iter().map(|item| item.handle.root).collect();
        assert_eq!(mounted.len(), 5);

        list.dismount(&mut tree);
        assert_eq!(tree.len(), baseline);
        assert!(tree.children(scroll).is_empty());
        for id in mounted {
            assert!(!tree.contains(id));
        }
        assert_eq!(parent.stats().live_children, 0);
        assert_eq!(list.model_len(), 0);
        assert_eq!(list.mounted_range(), 0..0);
        assert_eq!(list.mounted_count(), 0);
        assert_eq!(list.total_height(), 0.0);
        assert_eq!(list.index_of(&String::from("item-0")), None);
        assert_eq!(list.offset_for_index(0), None);
        assert!(list.keyed().is_empty());
        assert_eq!(list.content(), None);
        assert_eq!(list.rows_container(), None);
        assert_eq!(list.tail(), None);

        list.dismount(&mut tree);
        assert_eq!(tree.len(), baseline);
    }

    /// Duplicados: pánico atómico, sin mutar lista ni árbol.
    #[test]
    fn duplicate_keys_panic_without_mutation() {
        let options = VirtualListOptions::new(40.0, 0.0, 10);
        let mut rig = Rig::new(options, 300.0, 200.0);
        let valid = vec![
            Row {
                key: String::from("A"),
                height: 40.0,
            },
            Row {
                key: String::from("B"),
                height: 40.0,
            },
        ];
        rig.sync_rows(&valid, 0.0);
        let before_range = rig.list.mounted_range();
        let before_ids = rig.mounted_ids();
        let before_len = rig.tree.len();
        let before_children = rig.tree.children(rig.rows()).to_vec();

        let duplicated = vec![
            Row {
                key: String::from("A"),
                height: 40.0,
            },
            Row {
                key: String::from("B"),
                height: 40.0,
            },
            Row {
                key: String::from("A"),
                height: 40.0,
            },
        ];
        let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let viewport = rig.viewport(0.0);
            let _ = rig.list.sync(
                &mut rig.tree,
                &duplicated,
                |row| row.key.clone(),
                mount_row,
                update_row,
                viewport,
            );
        }));

        let payload = outcome.expect_err("las claves duplicadas deben paniquear");
        let message = payload
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| payload.downcast_ref::<&str>().copied());
        assert!(
            message.is_some_and(|message| message.contains("clave duplicada en VirtualList")),
            "mensaje claro, obtuve {message:?}"
        );

        assert_eq!(rig.list.mounted_range(), before_range);
        assert_eq!(rig.mounted_ids(), before_ids);
        assert_eq!(rig.tree.len(), before_len);
        assert_eq!(rig.tree.children(rig.rows()), before_children.as_slice());
    }

    /// `sync_keyed` usa claves precomputadas y valida longitud atómicamente.
    #[test]
    fn sync_keyed_accepts_precomputed_keys_and_checks_len() {
        let options = VirtualListOptions::new(40.0, 0.0, 0);
        let mut rig = Rig::new(options, 300.0, 200.0);
        let model = rows(10, 40.0);
        let keys: Vec<String> = model.iter().map(|row| row.key.clone()).collect();
        let viewport = rig.viewport(0.0);

        let sync = rig.list.sync_keyed(
            &mut rig.tree,
            &model,
            &keys,
            mount_row,
            update_row,
            viewport,
        );
        assert_eq!(sync.range, 0..5);
        assert_eq!(sync.mounted, 5);

        let before_len = rig.tree.len();
        let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let viewport = rig.viewport(0.0);
            let _ = rig.list.sync_keyed(
                &mut rig.tree,
                &model,
                &keys[..2],
                mount_row,
                update_row,
                viewport,
            );
        }));
        assert!(outcome.is_err());
        assert_eq!(rig.tree.len(), before_len);

        let mut duplicated_keys = keys.clone();
        duplicated_keys[1] = duplicated_keys[0].clone();
        let before_range = rig.list.mounted_range();
        let before_ids = rig.mounted_ids();
        let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let viewport = rig.viewport(0.0);
            let _ = rig.list.sync_keyed(
                &mut rig.tree,
                &model,
                &duplicated_keys,
                mount_row,
                update_row,
                viewport,
            );
        }));
        assert!(outcome.is_err());
        assert_eq!(rig.tree.len(), before_len);
        assert_eq!(rig.list.mounted_range(), before_range);
        assert_eq!(rig.mounted_ids(), before_ids);
    }

    /// `sync` es estructural; revisión/refresh actualizan same-key sin
    /// remontar ni cambiar la ventana.
    #[test]
    fn same_key_revision_updates_mounted_rows_without_remount() {
        let options = VirtualListOptions::new(40.0, 0.0, 0);
        let mut rig = Rig::new(options, 300.0, 200.0);
        let model = rows(10, 40.0);
        let mounts = Rc::new(Cell::new(0_usize));
        let updates = Rc::new(Cell::new(0_usize));
        let mount_counter = Rc::clone(&mounts);
        let update_counter = Rc::clone(&updates);
        let mount = move |tree: &mut WidgetTree,
                          scope: &Scope,
                          parent: Option<WidgetId>,
                          key: &String,
                          row: &Row|
              -> RowHandle {
            mount_counter.set(mount_counter.get() + 1);
            mount_row(tree, scope, parent, key, row)
        };
        let update = move |tree: &mut WidgetTree, handle: &mut RowHandle, row: &Row| {
            update_counter.set(update_counter.get() + 1);
            update_row(tree, handle, row);
        };

        let initial = rig.sync_rows_with(&model, 0.0, &mount, &update);
        assert_eq!(mounts.get(), 5);
        assert_eq!(updates.get(), 0);
        let ids = rig.mounted_ids();

        let caller7 = rig.sync_rows_with_revision(&model, 0.0, 7, &mount, &update);
        assert_eq!(caller7.range, initial.range);
        assert_eq!(rig.mounted_ids(), ids);
        assert_eq!(mounts.get(), 5);
        assert_eq!(updates.get(), 5);

        rig.sync_rows_with_revision(&model, 0.0, 7, &mount, &update);
        assert_eq!(
            updates.get(),
            5,
            "misma revisión del caller no re-ejecuta update_item"
        );

        let viewport = rig.viewport(0.0);
        let _ = rig.list.refresh_mounted(
            &mut rig.tree,
            &model,
            |row| row.key.clone(),
            &mount,
            &update,
            viewport,
        );
        assert_eq!(rig.mounted_ids(), ids);
        assert_eq!(mounts.get(), 5);
        assert_eq!(updates.get(), 10, "refresh fuerza update_item");

        rig.sync_rows_with_revision(&model, 0.0, 7, &mount, &update);
        assert_eq!(
            updates.get(),
            10,
            "refresh no consumió la revisión 7 del caller"
        );
        rig.sync_rows_with_revision(&model, 0.0, 8, &mount, &update);
        assert_eq!(updates.get(), 15, "la revisión 8 del caller sí actualiza");
        assert_eq!(rig.mounted_ids(), ids);
        assert_eq!(mounts.get(), 5);
    }

    /// Navegación O(1) por clave y offsets por índice/clave.
    #[test]
    fn navigation_by_key_and_index() {
        let options = VirtualListOptions::new(40.0, 0.0, 0);
        let mut rig = Rig::new(options, 300.0, 200.0);
        let model = rows(10, 40.0);
        rig.sync_rows(&model, 0.0);

        let key = String::from("item-3");
        assert_eq!(rig.list.index_of(&key), Some(3));
        assert_eq!(rig.list.offset_for_index(3), Some(120.0));
        assert_eq!(rig.list.offset_for_key(&key), Some(120.0));
        assert_eq!(rig.list.index_of(&String::from("missing")), None);
        assert_eq!(rig.list.offset_for_index(99), None);

        let mut with_new = vec![Row {
            key: String::from("item-new"),
            height: 40.0,
        }];
        with_new.extend(model.iter().cloned());
        rig.sync_rows(&with_new, 0.0);
        assert_eq!(rig.list.index_of(&key), Some(4));
        assert_eq!(rig.list.offset_for_key(&key), Some(160.0));
    }

    /// Viewport 0 y viewport mayor que el total.
    #[test]
    fn zero_and_oversized_viewport_are_safe() {
        let options = VirtualListOptions::new(40.0, 0.0, 2);
        let mut rig = Rig::new(options, 300.0, 200.0);
        let model = rows(5, 40.0);

        let zero = rig.sync_rows_viewport(&model, VirtualViewport::new(0.0, 0.0, 300.0));
        assert_eq!(zero.range, 0..2);
        assert_eq!(zero.mounted, 2);
        assert_eq!(zero.offset, 0.0);
        assert!((zero.total_height - 200.0).abs() < 0.01);
        assert!((zero.spacer_top).abs() < 0.01);
        assert!((zero.spacer_bottom - 120.0).abs() < 0.01);

        let oversized = rig.sync_rows_viewport(&model, VirtualViewport::new(0.0, 1000.0, 300.0));
        assert_eq!(oversized.range, 0..5);
        assert_eq!(oversized.mounted, 5);
        assert_eq!(oversized.offset, 0.0);
        assert!((oversized.spacer_bottom).abs() < 0.01);
    }

    /// `refine` clampa la corrección de ancla al máximo del total encogido y
    /// no rebota al aplicar el offset.
    #[test]
    fn refine_clamps_anchor_request_after_total_shrink() {
        let options = VirtualListOptions::new(40.0, 0.0, 2);
        let mut rig = Rig::new(options, 300.0, 200.0);
        let model = rows(10, 40.0);

        rig.sync_rows(&model, 0.0);
        rig.compute();
        let _ = rig.list.refine(&mut rig.tree);
        rig.sync_rows(&model, 200.0);
        rig.compute();
        let _ = rig.list.refine(&mut rig.tree);

        for key in ["item-6", "item-7", "item-8", "item-9"] {
            rig.set_row_height(key, 10.0);
        }
        rig.compute();
        let refined = rig.list.refine(&mut rig.tree);
        assert!((refined.total_height - 280.0).abs() < 0.01);
        assert_eq!(refined.offset_request, Some(80.0));

        let applied = rig.sync_rows(&model, 80.0);
        assert_eq!(applied.offset_request, None);
        let stable = rig.sync_rows(&model, 80.0);
        assert_eq!(stable.offset_request, None);
    }

    /// Infinitos/NaN: opciones, viewport y medidas no contaminan prefijo ni
    /// spacers.
    #[test]
    fn non_finite_values_are_sanitized() {
        let options = VirtualListOptions::new(f32::NAN, f32::INFINITY, 2);
        let mut rig = Rig::new(options, 300.0, 200.0);
        assert_eq!(
            rig.list.options().estimated_item_height,
            DEFAULT_ESTIMATED_ITEM_HEIGHT
        );
        assert_eq!(rig.list.options().item_gap, 0.0);

        let model = rows(3, 40.0);
        let sync = rig.sync_rows_viewport(
            &model,
            VirtualViewport::new(f32::NAN, f32::INFINITY, f32::NAN),
        );
        assert!(sync.total_height.is_finite());
        assert!(sync.offset.is_finite());
        assert!(sync.spacer_top.is_finite());
        assert!(sync.spacer_bottom.is_finite());

        rig.list.set_measured(String::from("item-0"), f32::INFINITY);
        rig.list.set_measured(String::from("item-1"), f32::NAN);
        rig.list.rebuild_prefix();
        assert!(rig.list.total_height().is_finite());
        assert!(rig.list.prefix.iter().all(|value| value.is_finite()));
    }

    /// Varias raíces por fila + gap interno y gap entre items.
    #[test]
    fn multiple_roots_and_gaps_are_measured() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scroll = tree.create_widget(
            Some(root),
            Style {
                flex_direction: FlexDirection::Column,
                size: Size {
                    width: length(300.0),
                    height: length(500.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(scroll, true);
        let parent = Scope::new();
        let mut list: VirtualList<String, PairHandle> = VirtualList::mount(
            &mut tree,
            &parent,
            scroll,
            VirtualListOptions::new(40.0, 5.0, 0),
        );
        let model = rows(2, 40.0);
        let sync = list.sync(
            &mut tree,
            &model,
            |row| row.key.clone(),
            mount_pair,
            update_pair,
            VirtualViewport::new(0.0, 500.0, 300.0),
        );
        assert_eq!(sync.range, 0..2);
        let viewport = Size {
            width: 300.0,
            height: 500.0,
        };
        let _ = tree.compute_layout(root, viewport);
        let refined = list.refine(&mut tree);
        assert!(refined.changed);
        assert!((refined.total_height - 175.0).abs() < 0.01);
        assert!(
            (tree
                .layout(list.rows_container().expect("rows viva"))
                .map_or(0.0, |layout| layout.size.height)
                - 175.0)
                .abs()
                < 0.01
        );
        let roots = list
            .keyed()
            .item_roots(&String::from("item-0"))
            .expect("item-0");
        let pair = list
            .keyed()
            .iter()
            .find(|item| item.key == "item-0")
            .map(|item| item.handle)
            .expect("item-0");
        assert_eq!(roots.len(), 2);
        assert_eq!(roots[0], pair.first);
        assert_eq!(roots[1], pair.second);
    }

    /// Append al final conserva medidas e identidades de la ventana.
    #[test]
    fn append_after_window_retains_measurements_and_ids() {
        let options = VirtualListOptions::new(32.0, 0.0, 0);
        let mut rig = Rig::new(options, 300.0, 31.0);
        let mut model = rows(100, 40.0);

        rig.sync_rows(&model, 0.0);
        rig.compute();
        let measured = rig.list.refine(&mut rig.tree);
        assert!((measured.total_height - 3208.0).abs() < 0.01);
        let ids = rig.mounted_ids();

        model.push(Row {
            key: String::from("item-100"),
            height: 40.0,
        });
        let appended = rig.sync_rows(&model, 0.0);
        assert_eq!(rig.mounted_ids(), ids);
        assert_eq!(appended.model_len, 101);
        assert!(
            (appended.total_height - 3240.0).abs() < 0.01,
            "las medidas se conservan: {}",
            appended.total_height
        );
    }

    /// Un scroll con hijos previos rechaza el montaje sin crear nada; un
    /// segundo `mount` también falla atómicamente.
    #[test]
    fn mount_rejects_non_dedicated_scroll_atomically() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scroll = tree.create_widget(Some(root), Style::default(), Paint::None);
        let _child = tree.create_widget(Some(scroll), Style::default(), Paint::None);
        let parent = Scope::new();
        let before_len = tree.len();
        let before_children = tree.children(scroll).to_vec();
        let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let _: VirtualList<String, RowHandle> =
                VirtualList::mount(&mut tree, &parent, scroll, VirtualListOptions::default());
        }));
        assert!(outcome.is_err());
        assert_eq!(tree.len(), before_len);
        assert_eq!(tree.children(scroll), before_children.as_slice());

        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scroll = tree.create_widget(Some(root), Style::default(), Paint::None);
        let parent = Scope::new();
        let mut first: VirtualList<String, RowHandle> =
            VirtualList::mount(&mut tree, &parent, scroll, VirtualListOptions::default());
        let before_len = tree.len();
        let before_children = tree.children(scroll).to_vec();
        let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let _: VirtualList<String, RowHandle> =
                VirtualList::mount(&mut tree, &parent, scroll, VirtualListOptions::default());
        }));
        assert!(outcome.is_err());
        assert_eq!(tree.len(), before_len);
        assert_eq!(tree.children(scroll), before_children.as_slice());
        first.dismount(&mut tree);
    }

    /// Tail: mide y extiende el máximo de scroll; no reancla dentro del tail;
    /// al encoger pide clamp; si muere externamente se limpia y no infla.
    #[test]
    fn tail_height_extends_scroll_and_prunes_dead_tail() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scroll = tree.create_widget(
            Some(root),
            Style {
                flex_direction: FlexDirection::Column,
                size: Size {
                    width: length(300.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        tree.set_scrollable(scroll, true);
        let tail = tree.create_widget(
            Some(root),
            Style {
                size: Size {
                    width: percent(1.0),
                    height: length(100.0),
                },
                flex_shrink: 0.0,
                ..Style::default()
            },
            Paint::None,
        );
        let parent = Scope::new();
        let mut list: VirtualList<String, RowHandle> = VirtualList::mount_with_tail(
            &mut tree,
            &parent,
            scroll,
            VirtualListOptions::new(40.0, 0.0, 0),
            Some(tail),
        );
        let model = rows(10, 40.0);
        let viewport_size = Size {
            width: 300.0,
            height: 100.0,
        };

        let initial = list.sync(
            &mut tree,
            &model,
            |row| row.key.clone(),
            mount_row,
            update_row,
            VirtualViewport::new(0.0, 100.0, 300.0),
        );
        assert_eq!(initial.range, 0..3);
        let _ = tree.compute_layout(root, viewport_size);
        let refined = list.refine(&mut tree);
        assert!(refined.changed);
        assert_eq!(list.tail_height, 100.0);
        assert!((list.scroll_extent() - 500.0).abs() < 0.01);

        let in_tail = list.sync(
            &mut tree,
            &model,
            |row| row.key.clone(),
            mount_row,
            update_row,
            VirtualViewport::new(400.0, 100.0, 300.0),
        );
        assert_eq!(in_tail.offset, 400.0);
        assert!(in_tail.offset_request.is_none());

        let mut with_new = vec![Row {
            key: String::from("item-new"),
            height: 40.0,
        }];
        with_new.extend(model.iter().cloned());
        let inserted = list.sync(
            &mut tree,
            &with_new,
            |row| row.key.clone(),
            mount_row,
            update_row,
            VirtualViewport::new(400.0, 100.0, 300.0),
        );
        assert!(
            inserted.offset_request.is_none(),
            "no se reancla fuera de la región del tail"
        );

        let mut style = tree.style(tail).clone();
        style.size.height = length(10.0);
        tree.set_style(tail, style);
        let _ = tree.compute_layout(root, viewport_size);
        let shrunk = list.refine(&mut tree);
        assert_eq!(list.tail_height, 10.0);
        assert!((list.scroll_extent() - 450.0).abs() < 0.01);
        assert_eq!(shrunk.offset_request, Some(350.0));

        tree.remove(tail);
        let pruned = list.sync(
            &mut tree,
            &with_new,
            |row| row.key.clone(),
            mount_row,
            update_row,
            VirtualViewport::new(400.0, 100.0, 300.0),
        );
        assert_eq!(list.tail(), None);
        assert_eq!(list.tail_height, 0.0);
        assert!((list.scroll_extent() - 440.0).abs() < 0.01);
        assert_eq!(pruned.offset, 340.0);
        assert_eq!(pruned.offset_request, Some(340.0));
    }

    /// `mount_with_tail` conserva el tail como último hijo de `content`.
    #[test]
    fn mount_with_tail_keeps_strict_tail() {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let scroll = tree.create_widget(Some(root), Style::default(), Paint::None);
        let tail = tree.create_widget(Some(root), Style::default(), Paint::None);
        let parent = Scope::new();
        let mut list: VirtualList<String, RowHandle> = VirtualList::mount_with_tail(
            &mut tree,
            &parent,
            scroll,
            VirtualListOptions::default(),
            Some(tail),
        );
        assert_eq!(list.tail(), Some(tail));
        let content = list.content().expect("content viva");
        assert_eq!(tree.children(content).len(), 4);
        assert_eq!(tree.children(content)[3], tail);
        assert_eq!(tree.parent(tail), Some(content));
        assert_eq!(
            list.rows_container().expect("rows viva"),
            tree.children(content)[1]
        );

        list.dismount(&mut tree);
        assert!(!tree.contains(tail));
        assert!(tree.children(scroll).is_empty());
        assert_eq!(list.tail(), None);
        assert_eq!(list.content(), None);
        assert_eq!(list.rows_container(), None);
    }
}
