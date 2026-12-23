//! F-03 — Listas con claves estables (`KeyedList`).
//!
//! Una lista dinámica no se identifica por POSICIÓN: la posición es un índice
//! efímero que cambia al insertar, borrar o reordenar. La identidad de un
//! elemento es su **clave** (`K`, `Eq`). Este módulo reconcilia una
//! `Vec<ListItem<K, H>>` contra los datos de entrada con ese criterio:
//!
//! ```text
//! set_items(items) ──► clave NUEVA      → mount_item (nodo nuevo + handle)
//!                  ├─► clave EXISTENTE  → update_item (mismo nodo, props nuevas)
//!                  └─► clave AUSENTE    → scope.dismount (nodos destruidos)
//!                  ──► set_children(container, ids en el orden de `items`)
//! ```
//!
//! # Contrato (spec F-03)
//!
//! 1. **Clave estable = identidad**. Reordenar NO recrea nodos: los
//!    [`WidgetId`] de cada clave son los MISMOS antes y después, y el estado
//!    guardado en el handle `H` (suscripciones, contexto, estado local del
//!    control) se conserva. El reorden final lo aplica
//!    [`WidgetTree::set_children`], que re-parenta/reordena sin destruir
//!    (keep-alive del engine: los hijos omitidos quedan detached VIVOS, y
//!    reordenar conserva la identidad de cada nodo).
//! 2. **Atomicidad ante claves duplicadas**. Antes de mutar NADA se valida la
//!    lista completa; una clave repetida entra en pánico con un mensaje claro
//!    (`clave duplicada en KeyedList: …`) y deja el árbol y la lista
//!    exactamente como estaban. Es el mismo estilo atómico de
//!    [`WidgetTree::set_children`]: pre-validar todo, después mutar.
//! 3. **Clave eliminada → desmonte**. El [`Scope`] del item se desmonta:
//!    sus nodos owned se remueven del árbol y sus suscripciones/cleanups
//!    corren (vía `Scope::dismount`, ver [`crate::scope`]).
//! 4. **Datos nuevos de una clave existente → `update_item`**. Se actualizan
//!    props SOBRE el mismo nodo y el mismo handle: nunca se re-ejecuta
//!    `mount_item` para una clave ya montada.
//! 5. **La posición NUNCA es identidad**. `[A, B]` y `[B, A]` describen los
//!    mismos dos elementos (A y B) en otro orden; `[A, B]` → `[A, C]` elimina
//!    B (desmonta su scope) y monta C, sin reutilizar el nodo de B.
//!
//! # Ownership y ciclo de vida
//!
//! El [`KeyedList`] crea un scope hijo de `parent_scope` y, por cada item
//! montado, un subscope propio. Los `Scope` de los items son hijos del scope
//! de la lista, que a su vez es hijo del scope del componente dueño: desmontar
//! el componente desmonta la lista y todos sus items (post-orden, ver
//! [`crate::scope`]). Soltar el `KeyedList` sin desmontar NO destruye nodos
//! (el `Drop` de `Scope` solo cancela lo RAII): el desmonte del dueño es la
//! vía de limpieza.
//!
//! # Lista desmontada: inerte
//!
//! Si el scope de la lista (o el scope del componente, que lo arrastra) ya está
//! desmontado, [`KeyedList::set_items`] / [`KeyedList::set_items_keyed`] son
//! NO-OP inertes: no validan claves, no llaman `mount_item`/`update_item`, no
//! desmontan nada y no tocan `set_children` (el contenedor puede haber muerto
//! con el scope). Solo vacían los registros internos de items/raíces para que
//! `len`/`iter` reflejen el estado muerto. Esto evita subscopes huérfanos y
//! pánicos por ids obsoletos (limpieza inmediata de [`crate::scope`]).
//!
//! Tras desmontar los items eliminados, la reconciliación retira sus registros
//! del scope de la lista con [`Scope::prune_disposed_children`] (UNA pasada
//! al final del bucle de removals, no una por item): el
//! [`ScopeStats::children`](crate::scope::ScopeStats::children) del scope de
//! la lista no acumula historial de claves eliminadas. El [`Scope`] no poda
//! automáticamente; la poda es explícita de esta reconciliación y solo
//! descarta registros ya `disposed` (no desmonta, no corre cleanups extra y no
//! toca los scopes de items vivos).
//!
//! # Identidad de la lista
//!
//! Las filas de dos listas hermanas pueden tener la misma clave. Para que el
//! estado que se restaura no pase de una a otra, cada lista es un nivel propio
//! de la identidad. Un `for` de `view!` lo obtiene solo. Una lista construida a
//! mano lo toma del [`with_key`](crate::UiContext::with_key) que la rodea:
//!
//! ```ignore
//! ui.with_key("reservados", |ui| {
//!     let mut lista = KeyedList::new(ui.scope());
//!     // …
//! })?;
//! ```
//!
//! Sin esa clave la lista funciona igual, pero lo que registren sus filas no
//! participa en la restauración ni en el estado que conserva `nui dev`.
//!
//! # Contrato de los callbacks
//!
//! * `mount_item(tree, scope, Some(container), key, value) -> H` debe crear
//!   sus nodos colgando DIRECTAMENTE de `container` (o de un nodo que a su
//!   vez cuelgue de él, pero el/los nodos raíz del item deben ser hijos
//!   directos de `container`) y registrar sus ids con `scope.own(...)`. La
//!   lista captura el DELTA de `children(container)` producido por el
//!   montaje: esos ids raíz son los que viajan a `set_children` al final.
//! * `update_item(tree, &mut handle, value)` actualiza props EN EL MISMO
//!   nodo. No debe crear ni destruir los nodos raíz del item (los ids
//!   registrados en el montaje son la identidad que la lista reordena).
//!
//! La reconciliación es O(n²) sobre el número de items (búsqueda lineal por
//! clave), suficiente para listas de UI y sin exigir `Hash` en `K` (el
//! contrato solo pide `Eq + Clone`).

use std::fmt;

use engine::tree::{WidgetId, WidgetTree};
use engine::unwind::FirstPanic;

use crate::scope::{Scope, ScopeBindError};

/// Elemento vivo de una [`KeyedList`]: clave, scope dueño de sus nodos y
/// handle del control montado.
///
/// Los campos `key`, `scope` y `handle` son públicos (el consumidor los lee
/// para pintar/testear). Los ids raíz viven en metadatos paralelos de
/// [`KeyedList`] y se consultan con [`KeyedList::item_roots`] /
/// [`KeyedList::item_roots_at`].
pub struct ListItem<K, H> {
    /// Clave estable (identidad del item; la posición no cuenta).
    pub key: K,
    /// Scope dueño de los nodos del item: su desmonte los destruye.
    pub scope: Scope,
    /// Handle explícito del control montado (estado propio preservado).
    pub handle: H,
}

/// Lista reconcilada por clave estable (ver la doc del módulo para el
/// contrato completo).
///
/// Se crea con [`KeyedList::new`] a partir de un scope padre y se actualiza
/// con [`KeyedList::set_items`]. La lista es dueña de un scope hijo del padre
/// y de un subscope por item.
pub struct KeyedList<K: Eq + Clone + 'static, H> {
    /// Items vivos, en el orden de la última reconciliación.
    items: Vec<ListItem<K, H>>,
    /// Raíces visuales alineadas POR ÍNDICE con `items` (metadato privado).
    roots: Vec<Vec<WidgetId>>,
    /// Scope de la lista: hijo del scope del componente dueño; el padre de
    /// todos los scopes de los items.
    scope: Scope,
    /// Scope de una fila nueva cuando `K` envuelve la clave que escribió la
    /// app: la identidad debe ser la de esa clave.
    row_scope: Option<fn(&Scope, &K) -> Scope>,
}

impl<K: Eq + Clone + 'static, H> KeyedList<K, H> {
    /// Lista vacía. Crea un scope hijo de `parent_scope`: desmontar al padre
    /// desmonta la lista y sus items.
    #[must_use]
    pub fn new(parent_scope: &Scope) -> Self {
        Self::in_scope(parent_scope.child_list(None))
    }

    fn in_scope(scope: Scope) -> Self {
        Self {
            items: Vec::new(),
            roots: Vec::new(),
            scope,
            row_scope: None,
        }
    }

    /// [`KeyedList::new`] para un `for` de `view!`: con el nombre de su
    /// declaración y un constructor propio para el scope de cada fila.
    pub(crate) fn declared(
        parent_scope: &Scope,
        name: Option<&str>,
        row_scope: fn(&Scope, &K) -> Scope,
    ) -> Self {
        Self {
            row_scope: Some(row_scope),
            ..Self::in_scope(parent_scope.child_list(name))
        }
    }

    /// Reconcilia la lista contra `items` (ver la doc del módulo).
    ///
    /// Por cada valor de `items`, en orden:
    /// * clave NUEVA → `mount_item(tree, scope_nuevo, Some(container), &key, &value)`
    ///   y se guarda el handle devuelto;
    /// * clave EXISTENTE → `update_item(tree, &mut handle, &value)` sobre el
    ///   handle y el nodo ya vivos (sin recrear);
    /// * clave AUSENTE en `items` → `scope.dismount(tree)` del item, que
    ///   destruye sus nodos y cancela sus recursos; al terminar el bucle de
    ///   removals, una sola pasada de
    ///   [`Scope::prune_disposed_children`] retira del scope de la lista los
    ///   registros de esos items desmontados.
    ///
    /// Al final aplica `set_children(container, ids_en_orden_de_items)`: el
    /// reorden es un cambio de orden, NO de identidad (mismos `WidgetId`).
    ///
    /// # Atomicidad
    ///
    /// Una clave repetida en `items` entra en pánico ANTES de cualquier
    /// mutación (ni se monta, ni se actualiza, ni se desmonta, ni se reordena
    /// nada): la pre-validación recorre todo `items` primero, igual que el
    /// contrato atómico de [`WidgetTree::set_children`]. Tras el pánico la
    /// lista y el árbol quedan exactamente como estaban.
    ///
    /// `K: Debug` solo se exige para poder incluir la clave en el mensaje del
    /// pánico de duplicados.
    ///
    /// # Panics
    ///
    /// Si `items` contiene dos claves iguales (`Eq`). También propaga el
    /// pánico de `set_children` si `container` es un id obsoleto o si un id
    /// raíz de item dejó de ser válido (error de programación del llamador).
    ///
    /// Con el scope de la lista ya desmontado es un NO-OP inerte: no valida
    /// claves (ni paniquea por duplicados), no monta/actualiza y no toca el
    /// árbol; solo vacía los registros internos.
    pub fn set_items<T, FM, FU>(
        &mut self,
        tree: &mut WidgetTree,
        container: WidgetId,
        items: &[T],
        key_of: impl Fn(&T) -> K,
        mount_item: FM,
        update_item: FU,
    ) where
        K: fmt::Debug,
        FM: Fn(&mut WidgetTree, &Scope, Option<WidgetId>, &K, &T) -> H,
        FU: Fn(&mut WidgetTree, &mut H, &T),
    {
        // Lista desmontada: NO-OP inerte (sin validación, sin montajes, sin
        // `set_children`). Solo se vacían los registros internos.
        if self.scope.disposed() {
            self.clear_disposed_items();
            return;
        }
        // (0) Procedencia (2D.0 §5.2-5.3): la familia de la lista debe
        // pertenecer a `tree` ANTES de crear o desmontar items. Ante un árbol
        // ajeno el método es no-op total (diagnóstico en debug).
        if !self.bind_scope(tree) {
            return;
        }
        // (1) PRE-validación completa y atómica: claves duplicadas se
        // detectan ANTES de tocar el árbol o la lista (mismo estilo que
        // `set_children`: lista inválida = pánico sin mutación parcial).
        let keys: Vec<K> = items.iter().map(key_of).collect();
        Self::validate_keys(&keys);

        // (2) Reconciliación con las claves ya validadas.
        self.set_items_with_keys(tree, container, items, &keys, mount_item, update_item);
    }

    /// Igual que [`KeyedList::set_items`], pero recibe las claves ya
    /// precomputadas (`items.len() == keys.len()`).
    ///
    /// Evita volver a ejecutar `key_of` en el llamador. Valida longitud y
    /// duplicados de forma ATÓMICA antes de tocar el árbol o la lista.
    /// # Panics
    ///
    /// Si `items` y `keys` difieren en longitud o `keys` contiene duplicados.
    ///
    /// Con el scope de la lista ya desmontado es un NO-OP inerte: tampoco
    /// valida longitudes/duplicados ni toca el árbol.
    pub fn set_items_keyed<T, FM, FU>(
        &mut self,
        tree: &mut WidgetTree,
        container: WidgetId,
        items: &[T],
        keys: &[K],
        mount_item: FM,
        update_item: FU,
    ) where
        K: fmt::Debug,
        FM: Fn(&mut WidgetTree, &Scope, Option<WidgetId>, &K, &T) -> H,
        FU: Fn(&mut WidgetTree, &mut H, &T),
    {
        // Lista desmontada: NO-OP inerte, ni siquiera valida longitudes.
        if self.scope.disposed() {
            self.clear_disposed_items();
            return;
        }
        // Procedencia antes de cualquier validación o mutación (2D.0 §5.2).
        if !self.bind_scope(tree) {
            return;
        }
        assert_eq!(
            items.len(),
            keys.len(),
            "KeyedList::set_items_keyed: items y keys deben tener la misma longitud"
        );
        Self::validate_keys(keys);
        self.set_items_with_keys(tree, container, items, keys, mount_item, update_item);
    }

    /// Vincula la familia de la lista al árbol antes de operar (2D.0
    /// §5.2-5.3). Devuelve `false` si el árbol es ajeno (diagnóstico en debug)
    /// o si el scope ya está desmontado: el llamador hace no-op total.
    fn bind_scope(&self, tree: &WidgetTree) -> bool {
        match self.scope.bind(tree) {
            Ok(()) => true,
            Err(ScopeBindError::TreeMismatch { expected, found }) => {
                debug_assert!(
                    false,
                    "KeyedList: la familia de scopes pertenece a {expected:?} y se \
                     intentó operar con {found:?}; set_items es no-op"
                );
                false
            }
            Err(ScopeBindError::Disposed) => false,
        }
    }

    /// Pre-valida duplicados O(n²) (el contrato de `KeyedList` no exige
    /// `Hash`): cualquier clave repetida entra en pánico ANTES de mutar.
    fn validate_keys(keys: &[K])
    where
        K: fmt::Debug,
    {
        for (index, key) in keys.iter().enumerate() {
            if let Some(previous) = keys[..index].iter().position(|existing| existing == key) {
                panic!(
                    "clave duplicada en KeyedList: {key:?} \
                     (índice {index} repite la clave del índice {previous})"
                );
            }
        }
    }

    /// Reconciliación común con claves ya validadas.
    fn set_items_with_keys<T, FM, FU>(
        &mut self,
        tree: &mut WidgetTree,
        container: WidgetId,
        items: &[T],
        keys: &[K],
        mount_item: FM,
        update_item: FU,
    ) where
        K: fmt::Debug,
        FM: Fn(&mut WidgetTree, &Scope, Option<WidgetId>, &K, &T) -> H,
        FU: Fn(&mut WidgetTree, &mut H, &T),
    {
        // Defensa adicional: la reconciliación directa tampoco monta ni toca
        // el árbol si el scope de la lista ya murió.
        if self.scope.disposed() {
            self.clear_disposed_items();
            return;
        }
        // Defensa de procedencia para la ruta común (idempotente con el bind
        // ya hecho por los métodos públicos).
        if !self.bind_scope(tree) {
            return;
        }
        // Los items viejos se extraen para poder moverlos (los emparejados
        // sobreviven; los sobrantes se desmontan al final). `roots` se mantiene
        // alineado POR ÍNDICE con `items`.
        let mut detached = std::mem::take(&mut self.items);
        let mut detached_roots = std::mem::take(&mut self.roots);
        let mut next: Vec<ListItem<K, H>> = Vec::with_capacity(items.len());
        let mut next_roots: Vec<Vec<WidgetId>> = Vec::with_capacity(items.len());
        let mut ordered_ids: Vec<WidgetId> = Vec::new();

        for (value, key) in items.iter().zip(keys.iter()) {
            let (item, roots) =
                if let Some(position) = detached.iter().position(|it| &it.key == key) {
                    // Clave existente: update de props EN EL MISMO nodo/handle.
                    let mut item = detached.swap_remove(position);
                    let roots = detached_roots.swap_remove(position);
                    update_item(tree, &mut item.handle, value);
                    (item, roots)
                } else {
                    // Clave nueva: subscope propio + montaje. Clonamos la clave
                    // SOLO aquí; las claves existentes no se copian.
                    let owned_key = key.clone();
                    let scope = match self.row_scope {
                        Some(row_scope) => row_scope(&self.scope, &owned_key),
                        None => self
                            .scope
                            .child_row(&owned_key, || format!("{owned_key:?}")),
                    };
                    let mounted_before = tree.children(container).len();
                    let handle = mount_item(tree, &scope, Some(container), &owned_key, value);
                    let roots = tree.children(container)[mounted_before..].to_vec();
                    (
                        ListItem {
                            key: owned_key,
                            scope,
                            handle,
                        },
                        roots,
                    )
                };
            ordered_ids.extend_from_slice(&roots);
            next.push(item);
            next_roots.push(roots);
        }

        // Claves ausentes: su scope se desmonta (destruye nodos, cancela
        // suscripciones y corre cleanups). Ocurre ANTES del set_children
        // final para que los ids muertos no entren en la lista de orden. Si la
        // limpieza de uno entra en pánico, los demás se desmontan igual y la
        // lista queda con los items nuevos antes de propagarlo.
        let mut panics = FirstPanic::new();
        for mut item in detached {
            panics.run(|| item.scope.dismount(tree));
        }

        // Una sola pasada de poda de scopes de items eliminados.
        self.scope.prune_disposed_children();

        // Reorden puro: mismos ids, orden de `items`.
        tree.set_children(container, &ordered_ids);

        self.items = next;
        self.roots = next_roots;
        panics.resume();
    }

    /// Ruta restaurable de la lista, si tiene identidad propia.
    pub(crate) fn scope_path(&self) -> Option<std::rc::Rc<str>> {
        self.scope.identity()?.restorable_path()
    }

    /// Número de items vivos en la lista.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// ¿Lista sin items?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Items en el orden actual (el de la última llamada a
    /// [`KeyedList::set_items`]).
    pub fn iter(&self) -> impl Iterator<Item = &ListItem<K, H>> + '_ {
        self.items.iter()
    }

    /// Ids raíz de la clave `key` en el árbol visual, en el orden en que se
    /// montaron, o `None` si la clave no está viva.
    ///
    /// Son los nodos que el `mount_item` del contrato añadió DIRECTAMENTE a
    /// `children(container)` y que [`KeyedList`] reordena con `set_children`.
    /// Se conservan a través de los reórdenes (la clave, no la posición, es
    /// la identidad). Es una vista READ-ONLY: el dueño del ciclo de vida sigue
    /// siendo el `scope` del item; no guardes estos ids más allá de la vida de
    /// la clave (tras [`KeyedList::set_items`] sin esa clave quedan
    /// obsoletos).
    ///
    /// Coste O(n) sobre los items vivos (búsqueda por clave); para acceso
    /// posicional usa [`KeyedList::item_roots_at`].
    #[must_use]
    pub fn item_roots(&self, key: &K) -> Option<&[WidgetId]> {
        self.items
            .iter()
            .position(|item| &item.key == key)
            .and_then(|index| self.roots.get(index).map(Vec::as_slice))
    }

    /// Ids raíz del item en la posición `index` del orden actual, o `None` si
    /// `index` está fuera de rango. Misma vista READ-ONLY que
    /// [`KeyedList::item_roots`].
    #[must_use]
    pub fn item_roots_at(&self, index: usize) -> Option<&[WidgetId]> {
        self.roots.get(index).map(Vec::as_slice)
    }

    /// Vacía el registro de items SIN tocar el árbol. Uso interno del dueño
    /// que ya desmontó el scope de la lista (p. ej. `VirtualList::dismount`):
    /// los scopes de los items ya están `disposed` y aquí solo se sueltan sus
    /// handles para que `len`/`iter` reflejen el estado desmontado.
    pub(crate) fn clear_disposed_items(&mut self) {
        self.items.clear();
        self.roots.clear();
    }
}

// ---------------------------------------------------------------------------
// Tests (100 % CPU: `WidgetTree` headless, sin señales ni hub reactivo).
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use engine::state::Signal;
    use engine::taffy::Style;
    use engine::tree::Paint;

    use super::*;
    use crate::compose::{TextHandle, mount_text, text_paint};
    use crate::scope::ScopeStats;

    /// Color de texto de los tests (gris oscuro opaco).
    const COLOR: [f32; 4] = [0.1, 0.1, 0.12, 1.0];

    /// Árbol con raíz y un contenedor vacío (el `container` de la lista).
    fn tree_with_container() -> (WidgetTree, WidgetId) {
        let mut tree = WidgetTree::new();
        let root = tree.create_widget(None, Style::default(), Paint::None);
        let container = tree.create_widget(Some(root), Style::default(), Paint::None);
        (tree, container)
    }

    /// `Vec<String>` a partir de literales (items de clave = valor).
    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    /// `Vec<(clave, etiqueta)>` a partir de literales (clave ≠ contenido).
    fn pairs(values: &[(&str, &str)]) -> Vec<(String, String)> {
        values
            .iter()
            .map(|(key, label)| ((*key).to_string(), (*label).to_string()))
            .collect()
    }

    /// Montaje estándar del test: un nodo de texto por item.
    ///
    /// `&String` (no `&str`) porque la firma la impone el contrato `FM` de
    /// [`KeyedList::set_items`] con `T = String`; el `ptr_arg` de clippy no
    /// aplica (no es una función de API pública, es un callback tipado).
    #[allow(clippy::ptr_arg)]
    fn plain_mount(
        tree: &mut WidgetTree,
        scope: &Scope,
        parent: Option<WidgetId>,
        _key: &String,
        value: &String,
    ) -> TextHandle {
        mount_text(
            tree,
            scope,
            parent,
            value.clone(),
            Style::default(),
            text_paint(value.clone(), 14.0, COLOR),
        )
    }

    /// Update estándar del test: escribe el valor en el mismo nodo de texto.
    ///
    /// `&String` por la firma `FU` del contrato con `T = String` (ver
    /// [`plain_mount`]).
    #[allow(clippy::ptr_arg)]
    fn plain_update(tree: &mut WidgetTree, handle: &mut TextHandle, value: &String) {
        handle.set_text(tree, value.clone());
    }

    /// Id del widget de una clave viva de la lista.
    fn id_of(list: &KeyedList<String, TextHandle>, key: &str) -> WidgetId {
        list.iter()
            .find(|item| item.key == key)
            .map(|item| item.handle.id())
            .expect("la clave debe existir en la lista")
    }

    /// Contenido del `Paint::Text` del widget (aserción de los tests).
    fn text_of(tree: &WidgetTree, id: WidgetId) -> String {
        match tree.paint(id) {
            Paint::Text { content, .. } => content.clone(),
            other => panic!("se esperaba Paint::Text, obtuve {other:?}"),
        }
    }

    /// 1. Reordenar NO recrea nodos: los `WidgetId` de cada clave son los
    ///    MISMOS antes y después, `children(container)` refleja el orden
    ///    nuevo y no se montó nada nuevo.
    #[test]
    fn reorder_preserves_widget_ids_and_state() {
        let (mut tree, container) = tree_with_container();
        let parent = Scope::new();
        let mut list: KeyedList<String, TextHandle> = KeyedList::new(&parent);

        let mounts = Rc::new(Cell::new(0_usize));
        let counter = Rc::clone(&mounts);
        let mount = move |tree: &mut WidgetTree,
                          scope: &Scope,
                          parent: Option<WidgetId>,
                          key: &String,
                          value: &String|
              -> TextHandle {
            counter.set(counter.get() + 1);
            plain_mount(tree, scope, parent, key, value)
        };

        let abc = strings(&["A", "B", "C"]);
        list.set_items(
            &mut tree,
            container,
            &abc,
            |value: &String| value.clone(),
            &mount,
            plain_update,
        );
        assert_eq!(list.len(), 3);
        assert_eq!(mounts.get(), 3, "montaje inicial: un nodo por clave");

        let before: Vec<(String, WidgetId)> = list
            .iter()
            .map(|item| (item.key.clone(), item.handle.id()))
            .collect();
        let initial_ids: Vec<WidgetId> = before.iter().map(|(_, id)| *id).collect();
        assert_eq!(tree.children(container), initial_ids.as_slice());

        // Reorden C, A, B.
        let cab = strings(&["C", "A", "B"]);
        list.set_items(
            &mut tree,
            container,
            &cab,
            |value: &String| value.clone(),
            &mount,
            plain_update,
        );

        assert_eq!(mounts.get(), 3, "reordenar NO monta nodos nuevos");
        for (key, id) in &before {
            let item = list
                .iter()
                .find(|item| item.key == *key)
                .expect("la clave sigue viva");
            assert_eq!(
                item.handle.id(),
                *id,
                "el WidgetId de la clave {key:?} debe sobrevivir al reorden"
            );
            assert!(tree.contains(*id), "el nodo de {key:?} sigue vivo");
        }

        let expected: Vec<WidgetId> = ["C", "A", "B"]
            .iter()
            .map(|key| {
                before
                    .iter()
                    .find(|(k, _)| k.as_str() == *key)
                    .map(|(_, id)| *id)
                    .expect("id registrado")
            })
            .collect();
        assert_eq!(
            tree.children(container),
            expected.as_slice(),
            "children refleja el orden nuevo"
        );
        assert_eq!(
            list.iter()
                .map(|item| item.key.as_str())
                .collect::<Vec<_>>(),
            ["C", "A", "B"],
            "iter() sigue el orden actual"
        );
    }

    /// 2. Quitar una clave desmonta su scope: nodo fuera del árbol y cleanup
    ///    del item ejecutado.
    #[test]
    fn remove_key_dismounts_scope() {
        let (mut tree, container) = tree_with_container();
        let parent = Scope::new();
        let mut list: KeyedList<String, TextHandle> = KeyedList::new(&parent);

        let cleanups = Rc::new(Cell::new(0_usize));
        let cleanup_counter = Rc::clone(&cleanups);
        let mount = move |tree: &mut WidgetTree,
                          scope: &Scope,
                          parent: Option<WidgetId>,
                          key: &String,
                          value: &String|
              -> TextHandle {
            let counter = Rc::clone(&cleanup_counter);
            scope.on_cleanup(move || counter.set(counter.get() + 1));
            plain_mount(tree, scope, parent, key, value)
        };

        let abc = strings(&["A", "B", "C"]);
        list.set_items(
            &mut tree,
            container,
            &abc,
            |value: &String| value.clone(),
            &mount,
            plain_update,
        );
        let id_b = id_of(&list, "B");
        assert!(tree.contains(id_b));

        let ac = strings(&["A", "C"]);
        list.set_items(
            &mut tree,
            container,
            &ac,
            |value: &String| value.clone(),
            &mount,
            plain_update,
        );

        assert!(
            !tree.contains(id_b),
            "la clave eliminada destruye sus nodos"
        );
        assert_eq!(cleanups.get(), 1, "el cleanup del scope del item corrió");
        assert_eq!(list.len(), 2);
        assert_eq!(tree.children(container).len(), 2);
        assert_eq!(
            list.iter()
                .map(|item| item.key.as_str())
                .collect::<Vec<_>>(),
            ["A", "C"]
        );
    }

    /// 3. Actualizar datos de una clave existente solo ejecuta `update_item`:
    ///    mismo `WidgetId`, contenido nuevo, sin montajes extra.
    #[test]
    fn update_existing_key_does_not_recreate() {
        let (mut tree, container) = tree_with_container();
        let parent = Scope::new();
        let mut list: KeyedList<String, TextHandle> = KeyedList::new(&parent);

        let mounts = Rc::new(Cell::new(0_usize));
        let updates = Rc::new(Cell::new(0_usize));
        let mount_counter = Rc::clone(&mounts);
        let update_counter = Rc::clone(&updates);

        let mount = move |tree: &mut WidgetTree,
                          scope: &Scope,
                          parent: Option<WidgetId>,
                          _key: &String,
                          value: &(String, String)|
              -> TextHandle {
            mount_counter.set(mount_counter.get() + 1);
            mount_text(
                tree,
                scope,
                parent,
                value.1.clone(),
                Style::default(),
                text_paint(value.1.clone(), 14.0, COLOR),
            )
        };
        let update =
            move |tree: &mut WidgetTree, handle: &mut TextHandle, value: &(String, String)| {
                update_counter.set(update_counter.get() + 1);
                handle.set_text(tree, value.1.clone());
            };

        let initial = pairs(&[("A", "uno"), ("B", "dos")]);
        list.set_items(
            &mut tree,
            container,
            &initial,
            |pair: &(String, String)| pair.0.clone(),
            &mount,
            &update,
        );
        let id_a = id_of(&list, "A");
        assert_eq!(text_of(&tree, id_a), "uno");

        let refreshed = pairs(&[("A", "uno-actualizado"), ("B", "dos")]);
        list.set_items(
            &mut tree,
            container,
            &refreshed,
            |pair: &(String, String)| pair.0.clone(),
            &mount,
            &update,
        );

        assert_eq!(mounts.get(), 2, "ninguna clave nueva: nada se re-monta");
        assert_eq!(
            updates.get(),
            2,
            "update_item corre por cada clave existente"
        );
        assert_eq!(id_of(&list, "A"), id_a, "mismo WidgetId");
        assert_eq!(
            text_of(&tree, id_a),
            "uno-actualizado",
            "contenido actualizado en el MISMO nodo"
        );
        assert!(tree.contains(id_a));
    }

    /// 4. Claves duplicadas: pánico con mensaje claro y SIN mutación (la
    ///    lista y el árbol quedan exactamente como estaban).
    #[test]
    fn duplicate_keys_panic_without_mutation() {
        let (mut tree, container) = tree_with_container();
        let parent = Scope::new();
        let mut list: KeyedList<String, TextHandle> = KeyedList::new(&parent);

        let valid = strings(&["A", "B"]);
        list.set_items(
            &mut tree,
            container,
            &valid,
            |value: &String| value.clone(),
            plain_mount,
            plain_update,
        );

        let before_items: Vec<(String, WidgetId)> = list
            .iter()
            .map(|item| (item.key.clone(), item.handle.id()))
            .collect();
        let before_children: Vec<WidgetId> = tree.children(container).to_vec();
        let before_len = tree.len();

        let duplicated = strings(&["A", "B", "A"]);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            list.set_items(
                &mut tree,
                container,
                &duplicated,
                |value: &String| value.clone(),
                plain_mount,
                plain_update,
            );
        }));

        let payload = outcome.expect_err("las claves duplicadas deben paniquear");
        let message = payload
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| payload.downcast_ref::<&str>().copied());
        assert!(
            message.is_some_and(|message| message.contains("clave duplicada en KeyedList")),
            "mensaje claro, obtuve {message:?}"
        );

        // Sin mutación: mismos items/ids, mismos hijos, mismo tamaño de árbol.
        let after_items: Vec<(String, WidgetId)> = list
            .iter()
            .map(|item| (item.key.clone(), item.handle.id()))
            .collect();
        assert_eq!(after_items, before_items, "la lista quedó intacta");
        assert_eq!(
            tree.children(container),
            before_children.as_slice(),
            "el orden del contenedor quedó intacto"
        );
        assert_eq!(tree.len(), before_len, "el árbol quedó intacto");
    }

    /// 5. TEST CRÍTICO: el foco sobre un item SOBREVIVE al reorden (el nodo
    ///    no se elimina: `set_children` solo reordena).
    #[test]
    fn reorder_with_focused_item_keeps_focus() {
        let (mut tree, container) = tree_with_container();
        let parent = Scope::new();
        let mut list: KeyedList<String, TextHandle> = KeyedList::new(&parent);

        let abc = strings(&["A", "B", "C"]);
        list.set_items(
            &mut tree,
            container,
            &abc,
            |value: &String| value.clone(),
            plain_mount,
            plain_update,
        );
        let id_b = id_of(&list, "B");
        tree.set_focusable(id_b, true);
        tree.set_focus(Some(id_b));
        assert_eq!(tree.focused(), Some(id_b));

        let cab = strings(&["C", "A", "B"]);
        list.set_items(
            &mut tree,
            container,
            &cab,
            |value: &String| value.clone(),
            plain_mount,
            plain_update,
        );

        assert_eq!(
            tree.focused(),
            Some(id_b),
            "el foco sobrevive al reorden: el nodo de B NO se recreó"
        );
        assert!(tree.contains(id_b));
        assert_eq!(id_of(&list, "B"), id_b);
    }

    /// 6. TEST CRÍTICO: eliminar el item enfocado deja el foco en un estado
    ///    válido (contrato B0: `remove` limpia el foco; NUNCA un id muerto).
    #[test]
    fn removing_focused_item_yields_valid_focus() {
        let (mut tree, container) = tree_with_container();
        let parent = Scope::new();
        let mut list: KeyedList<String, TextHandle> = KeyedList::new(&parent);

        let abc = strings(&["A", "B", "C"]);
        list.set_items(
            &mut tree,
            container,
            &abc,
            |value: &String| value.clone(),
            plain_mount,
            plain_update,
        );
        let id_b = id_of(&list, "B");
        tree.set_focusable(id_b, true);
        tree.set_focus(Some(id_b));
        assert_eq!(tree.focused(), Some(id_b));

        let ac = strings(&["A", "C"]);
        list.set_items(
            &mut tree,
            container,
            &ac,
            |value: &String| value.clone(),
            plain_mount,
            plain_update,
        );

        assert!(!tree.contains(id_b));
        assert_eq!(
            tree.focused(),
            None,
            "B0: remove limpia el foco del widget eliminado (sin blur)"
        );
        if let Some(id) = tree.focused() {
            assert!(
                tree.contains(id),
                "el foco NUNCA debe quedar apuntando a un id muerto"
            );
        }
    }

    /// 7. Añadir al principio y al final monta SOLO lo nuevo; los items que
    ///    ya estaban solo pasan por `update_item`.
    #[test]
    fn append_and_prepend() {
        let (mut tree, container) = tree_with_container();
        let parent = Scope::new();
        let mut list: KeyedList<String, TextHandle> = KeyedList::new(&parent);

        let mounts = Rc::new(Cell::new(0_usize));
        let updates = Rc::new(Cell::new(0_usize));
        let mount_counter = Rc::clone(&mounts);
        let update_counter = Rc::clone(&updates);

        let mount = move |tree: &mut WidgetTree,
                          scope: &Scope,
                          parent: Option<WidgetId>,
                          key: &String,
                          value: &String|
              -> TextHandle {
            mount_counter.set(mount_counter.get() + 1);
            plain_mount(tree, scope, parent, key, value)
        };
        let update = move |tree: &mut WidgetTree, handle: &mut TextHandle, value: &String| {
            update_counter.set(update_counter.get() + 1);
            plain_update(tree, handle, value);
        };

        let only_b = strings(&["B"]);
        list.set_items(
            &mut tree,
            container,
            &only_b,
            |value: &String| value.clone(),
            &mount,
            &update,
        );
        assert_eq!(mounts.get(), 1);
        let id_b = id_of(&list, "B");

        // Prepend A + append C: dos montajes nuevos, B actualizado.
        let abc = strings(&["A", "B", "C"]);
        list.set_items(
            &mut tree,
            container,
            &abc,
            |value: &String| value.clone(),
            &mount,
            &update,
        );

        assert_eq!(mounts.get(), 3, "solo A y C se montaron");
        assert_eq!(updates.get(), 1, "B existía: solo update");
        assert_eq!(id_of(&list, "B"), id_b, "B conserva su identidad");
        assert_eq!(
            list.iter()
                .map(|item| item.key.as_str())
                .collect::<Vec<_>>(),
            ["A", "B", "C"]
        );
        let expected: Vec<WidgetId> = list.iter().map(|item| item.handle.id()).collect();
        assert_eq!(tree.children(container), expected.as_slice());
    }

    /// 8. 100 items y después vaciar: cada item registra un cleanup y una
    ///    suscripción REAL (se comprueba el `subscriber_count` de la señal,
    ///    no solo el conteo de handles). Al quedar la lista vacía, la
    ///    reconciliación desmonta los 100 scopes y poda sus registros: el
    ///    scope de la lista vuelve a los conteos de baseline, el contenedor
    ///    queda vacío, el árbol vuelve a su tamaño inicial, las 100
    ///    suscripciones se cancelaron y los 100 cleanups corrieron una vez.
    #[test]
    fn emptied_list_prunes_item_scopes_and_releases_resources() {
        let (mut tree, container) = tree_with_container();
        let baseline_tree = tree.len();
        let parent = Scope::new();
        let mut list: KeyedList<String, TextHandle> = KeyedList::new(&parent);

        // Baseline del scope de la lista: lo que debe quedar tras vaciarla.
        let baseline_stats = list.scope.stats();
        assert_eq!(baseline_stats, ScopeStats::default());

        let signal = Signal::new(0_i32);
        let cleanups = Rc::new(Cell::new(0_usize));
        let cleanup_counter = Rc::clone(&cleanups);
        let signal_for_mount = signal.clone();

        let mount = move |tree: &mut WidgetTree,
                          scope: &Scope,
                          parent: Option<WidgetId>,
                          key: &String,
                          value: &String|
              -> TextHandle {
            let counter = Rc::clone(&cleanup_counter);
            scope.on_cleanup(move || counter.set(counter.get() + 1));
            // Suscripción REAL del item: su Drop en el dismount la cancela.
            scope.own_subscription(signal_for_mount.subscribe(|_value: &i32| {}));
            plain_mount(tree, scope, parent, key, value)
        };

        let values: Vec<String> = (0..100).map(|index| format!("item-{index}")).collect();
        list.set_items(
            &mut tree,
            container,
            &values,
            |value: &String| value.clone(),
            &mount,
            plain_update,
        );

        assert_eq!(list.len(), 100);
        assert_eq!(
            signal.subscriber_count(),
            100,
            "cada item montó una suscripción real"
        );
        assert_eq!(cleanups.get(), 0, "ningún cleanup antes de eliminar items");
        assert_eq!(list.scope.stats().children, 100);
        assert_eq!(tree.len(), baseline_tree + 100);

        let empty: Vec<String> = Vec::new();
        list.set_items(
            &mut tree,
            container,
            &empty,
            |value: &String| value.clone(),
            &mount,
            plain_update,
        );

        assert!(list.is_empty(), "la lista quedó vacía");
        assert!(
            tree.children(container).is_empty(),
            "el contenedor quedó vacío"
        );
        assert_eq!(
            tree.len(),
            baseline_tree,
            "el árbol vuelve a su tamaño inicial (raíz + contenedor)"
        );
        assert_eq!(cleanups.get(), 100, "100 items → 100 cleanups, exactos");
        assert_eq!(
            signal.subscriber_count(),
            0,
            "las 100 suscripciones reales se cancelaron en el dismount"
        );
        assert_eq!(
            list.scope.stats(),
            baseline_stats,
            "el scope de la lista no acumula registros ni recursos de items eliminados"
        );
        assert_eq!(
            list.scope.stats().children,
            0,
            "los scopes de items desmontados se podaron"
        );
        assert_eq!(
            parent.stats().children,
            1,
            "la lista viva sigue registrada en su padre (solo se podan sus items)"
        );
    }

    /// 9. 100 ciclos montar UNA clave y vaciar sobre la MISMA `KeyedList`,
    ///    scope y árbol: cada vaciado desmonta el único item y poda su
    ///    registro del scope de la lista (`children == 0`), libera su
    ///    suscripción REAL (`subscriber_count` 1→0) y corre su cleanup; el
    ///    padre conserva la lista viva y el árbol vuelve al baseline. No se
    ///    prueba reorden ni identidad de claves aquí: el objetivo es la poda
    ///    por ciclo.
    #[test]
    fn hundred_mount_and_empty_cycles_prune_item_scope_each_time() {
        let (mut tree, container) = tree_with_container();
        let baseline_tree = tree.len();
        let parent = Scope::new();
        // Los MISMOS `KeyedList`, scope y árbol se reutilizan en los 100
        // ciclos.
        let mut list: KeyedList<String, TextHandle> = KeyedList::new(&parent);
        let baseline_stats = list.scope.stats();

        let signal = Signal::new(0_i32);
        let cleanups = Rc::new(Cell::new(0_usize));
        let cleanup_counter = Rc::clone(&cleanups);
        let signal_for_mount = signal.clone();

        let mount = move |tree: &mut WidgetTree,
                          scope: &Scope,
                          parent: Option<WidgetId>,
                          key: &String,
                          value: &String|
              -> TextHandle {
            let counter = Rc::clone(&cleanup_counter);
            scope.on_cleanup(move || counter.set(counter.get() + 1));
            // Suscripción REAL del item: su Drop en el dismount la cancela.
            scope.own_subscription(signal_for_mount.subscribe(|_value: &i32| {}));
            plain_mount(tree, scope, parent, key, value)
        };

        let single = strings(&["item"]);

        for cycle in 0..100 {
            list.set_items(
                &mut tree,
                container,
                &single,
                |value: &String| value.clone(),
                &mount,
                plain_update,
            );

            assert_eq!(list.len(), 1, "ciclo {cycle}: una clave montada");
            assert_eq!(
                list.scope.stats().children,
                1,
                "ciclo {cycle}: un scope de item registrado"
            );
            assert_eq!(
                signal.subscriber_count(),
                1,
                "ciclo {cycle}: suscripción real del item activa"
            );
            assert_eq!(
                tree.len(),
                baseline_tree + 1,
                "ciclo {cycle}: nodo del item en el árbol"
            );
            assert_eq!(
                cleanups.get(),
                cycle,
                "ciclo {cycle}: cleanups acumulados antes de vaciar"
            );

            let empty: Vec<String> = Vec::new();
            list.set_items(
                &mut tree,
                container,
                &empty,
                |value: &String| value.clone(),
                &mount,
                plain_update,
            );

            assert!(list.is_empty(), "ciclo {cycle}: lista vacía");
            assert_eq!(
                list.scope.stats(),
                baseline_stats,
                "ciclo {cycle}: el scope de la lista no acumula registros ni recursos"
            );
            assert_eq!(
                list.scope.stats().children,
                0,
                "ciclo {cycle}: el item desmontado se podó del scope de la lista"
            );
            assert_eq!(
                signal.subscriber_count(),
                0,
                "ciclo {cycle}: la suscripción real del item se canceló"
            );
            assert!(
                tree.children(container).is_empty(),
                "ciclo {cycle}: contenedor vacío"
            );
            assert_eq!(
                tree.len(),
                baseline_tree,
                "ciclo {cycle}: nodos en baseline"
            );
            assert_eq!(
                cleanups.get(),
                cycle + 1,
                "ciclo {cycle}: cleanup del item exactamente una vez por ciclo"
            );
            assert_eq!(
                parent.stats().children,
                1,
                "ciclo {cycle}: la lista sigue viva y registrada en el padre"
            );
        }

        assert_eq!(cleanups.get(), 100, "100 ciclos → 100 cleanups exactos");
        assert_eq!(signal.subscriber_count(), 0, "sin suscripciones residuales");
    }

    /// 10. `ListItem::roots` es una vista read-only coherente con el
    ///     contenedor: devuelve los ids raíz del montaje en orden y el
    ///     `set_children` final deja exactamente esos ids (aplanados).
    #[test]
    fn list_item_roots_expose_mounted_root_ids() {
        let (mut tree, container) = tree_with_container();
        let parent = Scope::new();
        let mut list: KeyedList<String, TextHandle> = KeyedList::new(&parent);

        let abc = strings(&["A", "B", "C"]);
        list.set_items(
            &mut tree,
            container,
            &abc,
            |value: &String| value.clone(),
            plain_mount,
            plain_update,
        );

        let mut flattened = Vec::new();
        for item in list.iter() {
            let roots = list
                .item_roots(&item.key)
                .expect("la clave viva tiene raíces");
            assert_eq!(
                roots.len(),
                1,
                "cada item de este test monta un único nodo raíz"
            );
            assert_eq!(
                roots[0],
                item.handle.id(),
                "la raíz expuesta es la del handle montado"
            );
            assert!(
                roots.iter().all(|root| tree.contains(*root)),
                "las raíces expuestas están vivas"
            );
            flattened.extend_from_slice(roots);
        }
        assert_eq!(
            tree.children(container),
            flattened.as_slice(),
            "las raíces del montaje son los hijos del contenedor"
        );
        assert_eq!(
            list.item_roots_at(0),
            list.item_roots(&String::from("A")),
            "el acceso posicional coincide con el de clave"
        );
    }

    /// 11. Una fila con varias raíces: `KeyedList` captura TODAS las raíces
    ///     del delta del montaje y las expone en orden, sin tocar `ListItem`.
    #[test]
    fn multi_root_item_tracks_all_roots_in_order() {
        let (mut tree, container) = tree_with_container();
        let parent = Scope::new();
        let mut list: KeyedList<String, (TextHandle, TextHandle)> = KeyedList::new(&parent);

        let values = strings(&["A"]);
        list.set_items(
            &mut tree,
            container,
            &values,
            |value: &String| value.clone(),
            |tree: &mut WidgetTree,
             scope: &Scope,
             parent: Option<WidgetId>,
             _key: &String,
             value: &String| {
                let first = mount_text(
                    tree,
                    scope,
                    parent,
                    format!("{value}-a"),
                    Style::default(),
                    text_paint(format!("{value}-a"), 14.0, COLOR),
                );
                let second = mount_text(
                    tree,
                    scope,
                    parent,
                    format!("{value}-b"),
                    Style::default(),
                    text_paint(format!("{value}-b"), 14.0, COLOR),
                );
                (first, second)
            },
            |_tree: &mut WidgetTree, _handles: &mut (TextHandle, TextHandle), _value: &String| {},
        );

        let roots = list.item_roots(&String::from("A")).expect("A montada");
        let item = list.iter().next().expect("un item");
        assert_eq!(roots.len(), 2);
        assert_eq!(roots[0], item.handle.0.id());
        assert_eq!(roots[1], item.handle.1.id());
        assert_eq!(tree.children(container), roots);
        assert_eq!(list.item_roots_at(0), Some(roots));
        assert!(list.item_roots(&String::from("ausente")).is_none());
    }

    /// 12. H6: `KeyedList` creada sobre un padre ya desmontado es INERTE.
    ///     `set_items` no valida (ni paniquea por duplicados), no llama
    ///     `mount_item` y no toca el contenedor ni el árbol.
    #[test]
    fn lifecycle_1f_keyed_list_on_disposed_parent_is_inert() {
        let (mut tree, container) = tree_with_container();
        let mut parent = Scope::new();
        parent.bind(&tree).expect("bind de test");
        parent.dismount(&mut tree);
        let before_len = tree.len();
        let before_children = tree.children(container).to_vec();

        let mut list: KeyedList<String, TextHandle> = KeyedList::new(&parent);
        assert!(
            list.scope.disposed(),
            "el scope de la lista nace desmontado"
        );

        let duplicated = strings(&["A", "A"]);
        list.set_items(
            &mut tree,
            container,
            &duplicated,
            |value: &String| value.clone(),
            |_: &mut WidgetTree,
             _: &Scope,
             _: Option<WidgetId>,
             _: &String,
             _: &String|
             -> TextHandle { panic!("no debe montar en una lista desmontada") },
            |_: &mut WidgetTree, _: &mut TextHandle, _: &String| {
                panic!("no debe actualizar en una lista desmontada")
            },
        );

        assert!(list.is_empty(), "el registro interno queda vacío");
        assert_eq!(list.len(), 0);
        assert_eq!(tree.len(), before_len, "no crea nodos");
        assert_eq!(
            tree.children(container),
            before_children.as_slice(),
            "no reordena ni vacía el contenedor"
        );
        assert!(list.item_roots(&String::from("A")).is_none());
    }

    /// 13. H6: si el padre desmonta la lista YA poblada, `set_items` y
    ///     `set_items_keyed` posteriores son inertes (sin panic por ids
    ///     obsoletos ni por longitudes distintas).
    #[test]
    fn lifecycle_1f_keyed_list_after_parent_dismount_is_inert() {
        let (mut tree, container) = tree_with_container();
        let baseline_tree = tree.len();
        let parent = Scope::new();
        let mut list: KeyedList<String, TextHandle> = KeyedList::new(&parent);

        let abc = strings(&["A", "B", "C"]);
        list.set_items(
            &mut tree,
            container,
            &abc,
            |value: &String| value.clone(),
            plain_mount,
            plain_update,
        );
        assert_eq!(list.len(), 3);

        let mut parent_mut = parent.clone();
        parent_mut.dismount(&mut tree);
        assert!(!list.scope.is_mounted());
        assert!(tree.children(container).is_empty(), "los items murieron");

        let next = strings(&["D"]);
        list.set_items(
            &mut tree,
            container,
            &next,
            |value: &String| value.clone(),
            |_: &mut WidgetTree,
             _: &Scope,
             _: Option<WidgetId>,
             _: &String,
             _: &String|
             -> TextHandle { panic!("no debe montar tras el desmonte") },
            |_: &mut WidgetTree, _: &mut TextHandle, _: &String| {
                panic!("no debe actualizar tras el desmonte")
            },
        );
        assert!(list.is_empty());
        assert_eq!(tree.len(), baseline_tree, "sin nodos nuevos");

        // `set_items_keyed` con longitudes distintas: inerte, sin el assert.
        let empty_keys: Vec<String> = Vec::new();
        list.set_items_keyed(
            &mut tree,
            container,
            &next,
            &empty_keys,
            |_: &mut WidgetTree,
             _: &Scope,
             _: Option<WidgetId>,
             _: &String,
             _: &String|
             -> TextHandle { panic!("no debe montar tras el desmonte") },
            |_: &mut WidgetTree, _: &mut TextHandle, _: &String| {
                panic!("no debe actualizar tras el desmonte")
            },
        );
        assert!(list.is_empty());
        assert_eq!(tree.len(), baseline_tree);
    }

    /// 14. Familia de scopes SIN vínculo previo: `set_items` la vincula antes
    ///     de montar/desmontar. Un item que solo registra un cleanup no filtra:
    ///     al quitarlo, el cleanup corre (debug y release).
    #[test]
    fn unbound_family_is_bound_and_cleanup_runs_on_removal() {
        let (mut tree, container) = tree_with_container();
        let tree_id = tree.id();
        let parent = Scope::new();
        assert_eq!(parent.tree(), None, "la familia nace sin vínculo");
        let mut list: KeyedList<String, ()> = KeyedList::new(&parent);

        let cleanups = Rc::new(Cell::new(0_usize));
        let cleanup_counter = Rc::clone(&cleanups);
        let mount = move |_tree: &mut WidgetTree,
                          scope: &Scope,
                          _parent: Option<WidgetId>,
                          _key: &String,
                          _value: &String| {
            let counter = Rc::clone(&cleanup_counter);
            scope.on_cleanup(move || counter.set(counter.get() + 1));
        };

        let values = strings(&["A"]);
        list.set_items(
            &mut tree,
            container,
            &values,
            |value: &String| value.clone(),
            &mount,
            |_tree: &mut WidgetTree, _handle: &mut (), _value: &String| {},
        );

        assert_eq!(
            list.scope.tree(),
            Some(tree_id),
            "set_items vincula la familia antes de crear items"
        );
        assert_eq!(cleanups.get(), 0, "ningún cleanup antes de quitar el item");

        let empty: Vec<String> = Vec::new();
        list.set_items(
            &mut tree,
            container,
            &empty,
            |value: &String| value.clone(),
            &mount,
            |_tree: &mut WidgetTree, _handle: &mut (), _value: &String| {},
        );

        assert_eq!(
            cleanups.get(),
            1,
            "el cleanup del item corre al quitarlo: no hay fuga"
        );
        assert_eq!(list.len(), 0);
        assert!(tree.children(container).is_empty());
    }
}
