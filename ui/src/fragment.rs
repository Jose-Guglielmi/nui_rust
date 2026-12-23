//! F-03 — Fragmentos: regiones gestionadas de hijos SIN contenedor artificial.
//!
//! Un componente que produce VARIOS nodos hermanos (un condicional, las filas
//! de una lista) no debe colgar de un wrapper FlexBox intermedio: ese nodo
//! extra participaría del layout y alteraría el resultado (un `flex` de más,
//! un gap de más, una caja que absorbe `align_items`, …). La abstracción que
//! resuelve esto es el **fragmento**: una región gestionada de hijos DIRECTOS
//! de un padre existente.
//!
//! ```text
//! padre ──┬── hermano externo A
//!         ├── [fragmento: B, C, D]  ← ni un nodo extra: B, C y D SON hijos del padre
//!         └── hermano externo E
//! ```
//!
//! # Contrato
//!
//! * [`Fragment::new`] NO crea ningún nodo: solo ancla la región a un padre y
//!   abre un [`Scope`] propio (hijo del `owner_scope`) que gobierna la vida
//!   del contenido.
//! * [`Fragment::set_content`] SUSTITUYE el contenido: los ids que DEJAN de
//!   formar parte se desmontan (scope de contenido dedicado) y los nuevos se
//!   adoptan. Los ids REUTILIZADOS (p. ej. reordenar una lista) sobreviven:
//!   mismo nodo, mismas caches de layout, mismo estado de input. El llamador
//!   ya creó los nodos nuevos con `parent = parent_widget` (o los tiene vivos
//!   en algún sitio); el fragmento solo los re-coloca.
//! * [`Fragment::clear`] desmonta el contenido y deja a los hermanos externos
//!   intactos.
//! * El fragmento NO posee al padre ni a los hermanos: no los remueve ni los
//!   re-parenta fuera de la reconstrucción de la lista de hijos.
//!
//! # Mantenimiento de posición (v1)
//!
//! `Fragment::new` no recibe el árbol, así que la posición relativa se ancla
//! **perezosamente**, en el primer [`set_content`](Fragment::set_content) que
//! cambia algo: se toma un *snapshot* de los hijos del padre EXCLUYENDO los
//! ids nuevos (que el llamador acaba de colgar y están al final). Ese snapshot
//! son los "hermanos externos previos". Cada reconstrucción produce:
//!
//! ```text
//! [externos del snapshot, en su orden actual] ++ [ids del fragmento] ++ [resto]
//! ```
//!
//! El "resto" son los hijos que no estaban en el snapshot: hermanos externos
//! creados DESPUÉS del ancla. Es decir, el fragmento se comporta como si se
//! hubiera insertado justo después de los hijos que existían al anclarse.
//!
//! ## Limitaciones conocidas (documentadas a propósito)
//!
//! 1. **Ancla perezosa**: los hermanos externos que existían al crear el
//!    `Fragment` pero se crearon ANTES del primer `set_content` entran en el
//!    snapshot (quedan antes del fragmento). Es el resultado natural: el
//!    fragmento ocupa el hueco del momento de su primera inserción.
//! 2. **Sin anclaje a un hermano concreto**: no hay `insert_before`. Un
//!    hermano externo creado después del ancla va SIEMPRE detrás del
//!    contenido del fragmento. Para insertar entre contenido y externo, el
//!    llamador debe gestionar el orden explícitamente (re-crear el fragmento
//!    o mover el hermano).
//! 3. **El snapshot es de ids, no de índices**: si un externo del snapshot se
//!    remueve del árbol, simplemente desaparece de la reconstrucción; si el
//!    llamador reordena externos, se respeta el orden VIGENTE entre ellos.
//! 4. **Registro de ids históricos**: el scope de contenido es ÚNICO (no se
//!    recrea por sustitución) y acumula los ids que alguna vez ha poseído.
//!    `Scope::own` es idempotente por id, así que re-adoptar un id ya
//!    registrado (p. ej. tras un `clear` que no pudo tocarlo) NO duplica la
//!    entrada. Los nodos retirados se liberan de inmediato; al desmontar, el
//!    scope remueve solo los ids aún vivos (guard `contains`). Es memoria
//!    O(nodos distintos usados en todo el ciclo de vida), no O(nodos vivos).
//! 5. **Ids basura se descartan**: ids obsoletos (`!tree.contains`) y
//!    duplicados se filtran en `set_content` (el árbol paniquea con ids
//!    muertos o repetidos; un fragmento no debe tumbar la app por eso).
//! 6. **El padre debe seguir vivo**: si el padre fue removido, `set_content`
//!    y `clear` se vuelven inertes (liberan la región, sin tocar el árbol).
//!
//! # Idempotencia
//!
//! `set_content` con EXACTAMENTE los mismos ids vivos (mismo orden) es un
//! no-op total: no desmonta, no adopta y no llama `set_children` (ni sube la
//! revisión del árbol). Es el camino caliente de un re-render que no cambió
//! nada.

use crate::scope::{Scope, ensure_tree};
use engine::tree::{WidgetId, WidgetTree};

/// Región gestionada de hijos DIRECTOS de `parent`.
///
/// No crea ni representa ningún nodo: solo mantiene la lista de hijos del
/// padre con el contenido del fragmento intercalado entre los hermanos
/// externos (ver la doc del módulo para el contrato y las limitaciones).
///
/// Personalmente es dueño de:
/// * un [`Scope`] hijo del `owner_scope` — desmontarlo arrastra el contenido;
/// * un scope de contenido dedicado (hijo del anterior) que registra los ids
///   adoptados y los remueve al desmontarse;
/// * los `ids` del contenido vigente.
#[derive(Debug)]
pub struct Fragment {
    /// Scope propio del fragmento, hijo del `owner_scope`: gobierna la vida
    /// de todo el contenido (desmontar el owner lo arrastra).
    scope: Scope,
    /// Scope de contenido dedicado: posee todos los ids que el fragmento ha
    /// adoptado. Es único y se reutiliza; al desmontar remueve los vivos
    /// (guard `contains`) y los ya retirados se ignoran.
    content_scope: Scope,
    /// Padre del que el fragmento es una región de hijos.
    parent: WidgetId,
    /// Ids del contenido vigente, en orden de layout.
    ids: Vec<WidgetId>,
    /// Snapshot de los hermanos externos "previos" (ver doc del módulo).
    /// `None` hasta el primer `set_content` que cambia el contenido.
    before: Option<Vec<WidgetId>>,
}

impl Fragment {
    /// Fragmento vacío anclado como región de hijos de `parent_widget`.
    ///
    /// NO crea nodos. Abre un [`Scope`] hijo de `owner_scope` (de modo que el
    /// desmonte del owner arrastre al fragmento y a su contenido) y deja la
    /// posición relativa para el primer [`set_content`](Self::set_content).
    ///
    /// Si `owner_scope` ya está desmontado, el scope propio y el de contenido
    /// nacen YA desmontados (`Scope::child` no crea huérfanos operativos): el
    /// fragmento queda inerte y `set_content`/`clear` son no-op sin panic.
    #[must_use]
    pub fn new(owner_scope: &Scope, parent_widget: WidgetId) -> Fragment {
        let scope = owner_scope.child();
        let content_scope = scope.child();
        Fragment {
            scope,
            content_scope,
            parent: parent_widget,
            ids: Vec::new(),
            before: None,
        }
    }

    /// Sustituye el contenido del fragmento por `new_ids`.
    ///
    /// `new_ids` deben ser ids VIVOS del árbol, ya colgados de
    /// [`parent`](Self::new) (típicamente recién creados con
    /// `create_widget(Some(parent), …)`) o al menos vivos: el fragmento los
    /// adopta con `set_children` (re-parenta si hiciera falta). Ids obsoletos
    /// y duplicados se descartan en silencio (ver limitaciones del módulo).
    ///
    /// Los ids del contenido ANTERIOR que NO aparecen en `new_ids` se
    /// desmontan: sus nodos salen del árbol. Un id que SÍ aparece se conserva
    /// tal cual (reordenar la lista no recrea el nodo). Después se reconstruye
    /// la lista de hijos del padre: externos previos, contenido, externos
    /// posteriores.
    ///
    /// Es **idempotente por igualdad**: con los mismos ids vivos en el mismo
    /// orden no hace nada (ni `set_children`, ni revisión del árbol).
    ///
    /// # Pánicos
    /// Ninguno propio: los ids basura se filtran. El árbol solo puede
    /// paniquear si el propio `parent` es obsoleto — y ese caso se guarda
    /// haciendo la operación inerte.
    pub fn set_content(&mut self, tree: &mut WidgetTree, new_ids: Vec<WidgetId>) {
        if self.scope.disposed() {
            return;
        }
        // Procedencia primero: con otro árbol no se desmonta, no se adopta ni
        // se reconstruye nada (2D.0 §5.2-5.5).
        if !ensure_tree(&self.scope, tree, "Fragment::set_content") {
            return;
        }
        let new_ids = live_unique_ids(tree, new_ids);
        if !tree.contains(self.parent) {
            // El padre murió: sus descendientes murieron con él. Se suelta la
            // región sin tocar el árbol. El chequeo va ANTES del return por
            // idempotencia: un contenido re-parentado y aún vivo no debe
            // dejar ids colgando de un padre inexistente.
            self.ids.clear();
            return;
        }
        if new_ids == self.ids {
            return;
        }
        self.ensure_anchor(tree, &new_ids);
        // Retira SOLO los ids que dejan de formar parte del contenido. Los
        // reutilizados sobreviven (mismo nodo, mismas caches). `remove`
        // destruye el subárbol del nodo: es el desmonte real del contenido
        // viejo y, además, lo saca de `children(parent)`.
        let previous = std::mem::take(&mut self.ids);
        for &id in &previous {
            if !new_ids.contains(&id) && tree.contains(id) {
                tree.remove(id);
            }
        }
        // Adopta los ids NUEVOS en el scope de contenido (los reutilizados ya
        // están registrados: no se duplican).
        for &id in &new_ids {
            if !previous.contains(&id) {
                // La procedencia ya se validó: un error de `own_in` es una
                // invariante rota. Se deshace el nodo recién adoptado y se
                // aborta sin reconstruir la lista de hijos.
                match self.content_scope.own_in(tree, id) {
                    Ok(owned) => {
                        debug_assert_eq!(owned, id, "Scope::own_in devuelve el mismo id");
                    }
                    Err(error) => {
                        debug_assert!(
                            false,
                            "Fragment::set_content: own_in falló tras validar procedencia ({error})"
                        );
                        if tree.contains(id) {
                            tree.remove(id);
                        }
                        return;
                    }
                }
            }
        }
        self.ids = new_ids;
        self.rebuild_children(tree);
    }

    /// Ids del contenido vigente, en orden de layout.
    #[must_use]
    pub fn ids(&self) -> &[WidgetId] {
        &self.ids
    }

    /// Número de nodos del contenido vigente.
    #[must_use]
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    /// ¿El fragmento no tiene contenido?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// Desmonta el contenido y lo retira de los hijos del padre.
    ///
    /// Los hermanos externos permanecen (mismos ids, mismo orden relativo).
    /// Idempotente: sobre un fragmento vacío es un no-op.
    pub fn clear(&mut self, tree: &mut WidgetTree) {
        if self.scope.disposed() || self.ids.is_empty() {
            return;
        }
        // Procedencia primero: con otro árbol no se desmonta ni reordena nada.
        if !ensure_tree(&self.scope, tree, "Fragment::clear") {
            return;
        }
        if !tree.contains(self.parent) {
            self.ids.clear();
            return;
        }
        for id in std::mem::take(&mut self.ids) {
            if tree.contains(id) {
                tree.remove(id);
            }
        }
        self.rebuild_children(tree);
    }

    /// Ancla la posición relativa en el primer cambio de contenido: guarda
    /// los hijos actuales del padre EXCLUYENDO los ids que se van a adoptar
    /// (los nuevos ya cuelgan del padre y están al final). Los cambios
    /// posteriores reutilizan el snapshot.
    fn ensure_anchor(&mut self, tree: &WidgetTree, new_ids: &[WidgetId]) {
        if self.before.is_some() {
            return;
        }
        let before: Vec<WidgetId> = tree
            .children(self.parent)
            .iter()
            .copied()
            .filter(|id| !new_ids.contains(id))
            .collect();
        self.before = Some(before);
    }

    /// Reconstruye `children(parent)` como
    /// `[externos previos] ++ [contenido] ++ [externos posteriores]`.
    ///
    /// Con `before == None` (no anclado todavía) todos los externos caen en
    /// el sufijo conservando su orden: el fragmento queda al final, la
    /// simplificación v1 documentada.
    fn rebuild_children(&mut self, tree: &mut WidgetTree) {
        if !tree.contains(self.parent) {
            return;
        }
        let before: &[WidgetId] = self.before.as_deref().unwrap_or(&[]);
        let parent = self.parent;

        let mut children: Vec<WidgetId> = Vec::with_capacity(before.len() + self.ids.len());
        // Prefijo: externos del snapshot, en el orden VIGENTE del árbol.
        for &child in tree.children(parent) {
            if before.contains(&child) && !self.ids.contains(&child) {
                children.push(child);
            }
        }
        // Contenido del fragmento, en su orden.
        children.extend_from_slice(&self.ids);
        // Sufijo: el resto (externos creados después del ancla), en orden.
        for &child in tree.children(parent) {
            if !before.contains(&child) && !self.ids.contains(&child) {
                children.push(child);
            }
        }
        tree.set_children(parent, &children);
    }
}

/// Filtra los ids a los VIVOS y sin duplicados, conservando el orden.
///
/// El árbol paniquea con ids obsoletos o repetidos en `set_children`; un
/// fragmento alimentado desde datos dinámicos (listas, `if`) no debe tumbar
/// la app por un id muerto: se descarta y se documenta.
fn live_unique_ids(tree: &WidgetTree, ids: Vec<WidgetId>) -> Vec<WidgetId> {
    let mut live: Vec<WidgetId> = Vec::with_capacity(ids.len());
    for id in ids {
        if tree.contains(id) && !live.contains(&id) {
            live.push(id);
        }
    }
    live
}

#[cfg(test)]
mod tests {
    use super::*;

    use engine::taffy::Style;
    use engine::tree::Paint;

    /// Nodo contenedor invisible de prueba.
    fn container(tree: &mut WidgetTree, parent: Option<WidgetId>) -> WidgetId {
        tree.create_widget(parent, Style::default(), Paint::None)
    }

    /// Hijos del padre como `Vec` (para comparaciones de lista completas).
    fn kids(tree: &WidgetTree, parent: WidgetId) -> Vec<WidgetId> {
        tree.children(parent).to_vec()
    }

    /// Nodo de texto de prueba: lo que un fragmento reparte como hermanos.
    fn text(tree: &mut WidgetTree, parent: WidgetId) -> WidgetId {
        tree.create_widget(
            Some(parent),
            Style::default(),
            Paint::Text {
                content: "fragmento".into(),
                font_size: 14.0,
                color: [0.0, 0.0, 0.0, 1.0],
                family: None,
                weight: None,
            },
        )
    }

    /// 1. Tres textos son HIJOS DIRECTOS del padre (ningún wrapper): la lista
    ///    de hijos del padre es exactamente externo + los tres textos. Al
    ///    sustituir por dos nodos, la lista queda externo + los dos nuevos y
    ///    los viejos se desmontan.
    #[test]
    fn fragment_replaces_content_without_container() {
        let mut tree = WidgetTree::new();
        let root = container(&mut tree, None);
        let parent = container(&mut tree, Some(root));
        let mut owner = Scope::new();
        let external_id = container(&mut tree, Some(parent));
        let external = owner
            .own_in(&tree, external_id)
            .expect("scope de test vinculado");
        let mut fragment = Fragment::new(&owner, parent);

        let a = text(&mut tree, parent);
        let b = text(&mut tree, parent);
        let c = text(&mut tree, parent);
        fragment.set_content(&mut tree, vec![a, b, c]);

        // Ninguno es un wrapper: los tres textos SON hijos del padre, en orden.
        assert_eq!(
            kids(&tree, parent),
            vec![external, a, b, c],
            "sin nodo contenedor intermedio: los textos son hijos directos del padre"
        );
        for id in [a, b, c] {
            assert_eq!(tree.parent(id), Some(parent), "cada texto cuelga del padre");
        }
        assert_eq!(fragment.ids(), &[a, b, c][..]);
        assert_eq!(fragment.len(), 3);
        assert!(!fragment.is_empty());

        let d = text(&mut tree, parent);
        let e = text(&mut tree, parent);
        fragment.set_content(&mut tree, vec![d, e]);

        assert_eq!(
            kids(&tree, parent),
            vec![external, d, e],
            "el externo previo se conserva y el contenido se sustituye"
        );
        assert!(
            !tree.contains(a) && !tree.contains(b) && !tree.contains(c),
            "los ids anteriores del fragmento se desmontan"
        );
        assert_eq!(fragment.ids(), &[d, e][..]);
        assert_eq!(fragment.len(), 2);

        owner.dismount(&mut tree);
    }

    /// 2. `clear` desmonta B y C y deja al hermano externo A intacto como
    ///    único hijo del padre.
    #[test]
    fn fragment_clear_leaves_siblings_intact() {
        let mut tree = WidgetTree::new();
        let root = container(&mut tree, None);
        let parent = container(&mut tree, Some(root));
        let mut owner = Scope::new();
        let external_id = container(&mut tree, Some(parent));
        let external = owner
            .own_in(&tree, external_id)
            .expect("scope de test vinculado");
        let mut fragment = Fragment::new(&owner, parent);

        let b = text(&mut tree, parent);
        let c = text(&mut tree, parent);
        fragment.set_content(&mut tree, vec![b, c]);
        assert_eq!(kids(&tree, parent), vec![external, b, c]);

        fragment.clear(&mut tree);

        assert_eq!(
            kids(&tree, parent),
            vec![external],
            "el hermano externo permanece; el contenido se retira"
        );
        assert!(!tree.contains(b), "B desmontado");
        assert!(!tree.contains(c), "C desmontado");
        assert!(tree.contains(external), "A intacto");
        assert!(fragment.is_empty());
        assert_eq!(fragment.len(), 0);
        assert!(fragment.ids().is_empty());

        // Segundo clear: no-op silencioso.
        fragment.clear(&mut tree);
        assert_eq!(kids(&tree, parent), vec![external]);

        owner.dismount(&mut tree);
    }

    /// 3. Re-aplicar el MISMO contenido no cambia la lista de hijos ni sube
    ///    la revisión del árbol (no hay `set_children`).
    #[test]
    fn fragment_is_idempotent() {
        let mut tree = WidgetTree::new();
        let root = container(&mut tree, None);
        let parent = container(&mut tree, Some(root));
        let mut owner = Scope::new();
        let mut fragment = Fragment::new(&owner, parent);

        let x = text(&mut tree, parent);
        fragment.set_content(&mut tree, vec![x]);
        let first: Vec<WidgetId> = tree.children(parent).to_vec();
        let revision = tree.revision();

        fragment.set_content(&mut tree, vec![x]);

        let second: Vec<WidgetId> = tree.children(parent).to_vec();
        assert_eq!(first, second, "los hijos del padre no cambian");
        assert_eq!(
            tree.revision(),
            revision,
            "sin mutación: la revisión del árbol no sube en un re-set idéntico"
        );
        assert!(tree.contains(x), "el nodo vivo NO se desmonta ni se recrea");
        assert_eq!(fragment.ids(), &[x][..]);

        owner.dismount(&mut tree);
    }

    /// 4. Patrón de condicional (`Show`/`if`): alternar 0 ↔ 1 nodo sin
    ///    contenedor, con un nodo nuevo por cada aparición (los ids
    ///    desmontados quedan obsoletos, no se reciclan).
    #[test]
    fn fragment_supports_conditional_pattern() {
        let mut tree = WidgetTree::new();
        let root = container(&mut tree, None);
        let parent = container(&mut tree, Some(root));
        let mut owner = Scope::new();
        let mut fragment = Fragment::new(&owner, parent);

        // Visible.
        let first = text(&mut tree, parent);
        fragment.set_content(&mut tree, vec![first]);
        assert_eq!(kids(&tree, parent), vec![first]);
        assert_eq!(fragment.len(), 1);

        // Oculta: cero nodos, la lista del padre queda vacía (sin wrapper).
        fragment.set_content(&mut tree, vec![]);
        assert!(tree.children(parent).is_empty());
        assert!(!tree.contains(first), "el nodo oculto se desmonta");
        assert!(fragment.is_empty());

        // Vuelve a mostrarse con un nodo nuevo.
        let second = text(&mut tree, parent);
        fragment.set_content(&mut tree, vec![second]);
        assert_eq!(
            kids(&tree, parent),
            vec![second],
            "el nodo nuevo entra como hijo directo, sin contenedor"
        );
        assert!(!tree.contains(first), "el id viejo sigue obsoleto");

        // Y otra vez oculta.
        fragment.set_content(&mut tree, vec![]);
        assert!(tree.children(parent).is_empty());
        assert!(!tree.contains(second));

        owner.dismount(&mut tree);
    }

    /// 5. El dismount del owner scope arrastra el contenido del fragmento
    ///    (scope propio → scope de contenido), sin tocar al padre.
    #[test]
    fn fragment_dismount_via_scope() {
        let mut tree = WidgetTree::new();
        let root = container(&mut tree, None);
        let parent = container(&mut tree, Some(root));
        let mut owner = Scope::new();
        let mut fragment = Fragment::new(&owner, parent);

        let a = text(&mut tree, parent);
        let b = text(&mut tree, parent);
        fragment.set_content(&mut tree, vec![a, b]);
        assert!(tree.contains(a) && tree.contains(b));

        owner.dismount(&mut tree);

        assert!(
            !tree.contains(a) && !tree.contains(b),
            "el dismount del owner arrastra el contenido del fragmento"
        );
        assert!(
            tree.contains(parent),
            "el padre NO es owned por el fragmento"
        );
        assert!(tree.contains(root), "la raíz sobrevive");

        // El fragmento quedó inerte: set_content no toca el árbol.
        let ghost = text(&mut tree, parent);
        fragment.set_content(&mut tree, vec![ghost]);
        assert_eq!(
            kids(&tree, parent),
            vec![ghost],
            "tras el dismount del scope, el fragmento no reordena nada"
        );
    }

    /// 6. H5: re-adoptar un id ya registrado NO duplica la entrada en el
    ///    scope de contenido (`Scope::own` idempotente por id). Para que el
    ///    `clear` suelte la región SIN remover el nodo (limitaciones 4 y 6)
    ///    se retira el padre con el contenido re-parentado, todo en el MISMO
    ///    árbol: con otro árbol la operación se rechaza por procedencia
    ///    (2D.0 §5.2-5.5, cubierto por los tests siguientes).
    #[test]
    fn lifecycle_1f_readopting_after_clear_does_not_duplicate_ownership() {
        let mut tree = WidgetTree::new();
        let root = container(&mut tree, None);
        let parent = container(&mut tree, Some(root));
        let other = container(&mut tree, Some(root));
        let owner = Scope::new();
        let mut fragment = Fragment::new(&owner, parent);

        let a = text(&mut tree, parent);
        fragment.set_content(&mut tree, vec![a]);
        assert_eq!(
            fragment.content_scope.stats().widgets,
            1,
            "un id adoptado = una entrada registrada"
        );

        // El contenido se re-parenta y el padre muere: `clear` suelta la
        // región sin remover `a`, que sigue vivo y es re-adoptable.
        tree.set_children(other, &[a]);
        tree.remove(parent);
        fragment.clear(&mut tree);
        assert!(fragment.is_empty());
        assert!(tree.contains(a), "el nodo original sigue vivo");

        // Re-adopción del MISMO id vivo en el scope de contenido: no debe
        // crear una segunda entrada. `set_content` queda inerte porque el
        // padre ya no existe; lo que se regresiona aquí es la idempotencia
        // de ownership que documenta la limitación 4.
        let readopted = fragment
            .content_scope
            .own_in(&tree, a)
            .expect("scope de contenido vinculado al mismo árbol");
        assert_eq!(readopted, a, "re-adoptar devuelve el mismo id");
        assert_eq!(
            fragment.content_scope.stats().widgets,
            1,
            "re-adoptar no duplica la entrada en content_scope"
        );
    }

    /// 6b. 2D.0: `clear` sobre OTRO árbol es un error de procedencia; en
    ///     release es no-op total (ni desmonta ni vacía el fragmento).
    #[cfg(not(debug_assertions))]
    #[test]
    fn lifecycle_1f_clear_foreign_tree_is_noop_release() {
        let mut tree = WidgetTree::new();
        let root = container(&mut tree, None);
        let parent = container(&mut tree, Some(root));
        let owner = Scope::new();
        let mut fragment = Fragment::new(&owner, parent);
        let a = text(&mut tree, parent);
        fragment.set_content(&mut tree, vec![a]);

        let mut otro_tree = WidgetTree::new();
        let otro_root = container(&mut otro_tree, None);
        let otro = text(&mut otro_tree, otro_root);

        fragment.clear(&mut otro_tree);

        assert_eq!(fragment.ids(), &[a][..], "el fragmento no se vació");
        assert!(tree.contains(a), "el contenido de A sigue vivo");
        assert!(otro_tree.contains(otro), "el árbol ajeno queda intacto");

        // Con el árbol correcto sí desmonta el contenido.
        fragment.clear(&mut tree);
        assert!(fragment.is_empty());
        assert!(!tree.contains(a));
    }

    /// 6c. 2D.0 debug: `clear` sobre otro árbol dispara el diagnóstico.
    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "Fragment::clear: otro árbol")]
    fn lifecycle_1f_clear_foreign_tree_panics_debug() {
        let mut tree = WidgetTree::new();
        let root = container(&mut tree, None);
        let parent = container(&mut tree, Some(root));
        let owner = Scope::new();
        let mut fragment = Fragment::new(&owner, parent);
        let a = text(&mut tree, parent);
        fragment.set_content(&mut tree, vec![a]);

        let mut otro_tree = WidgetTree::new();
        let _ = container(&mut otro_tree, None);
        fragment.clear(&mut otro_tree);
    }

    /// 8. El padre puede morir con contenido aún VIVO (re-parentado antes):
    ///    el chequeo de padre gana al return idempotente y suelta los ids sin
    ///    panickear.
    #[test]
    fn lifecycle_1f_dead_parent_clears_ids_even_if_content_still_live() {
        let mut tree = WidgetTree::new();
        let root = container(&mut tree, None);
        let parent = container(&mut tree, Some(root));
        let other = container(&mut tree, Some(root));
        let owner = Scope::new();
        let mut fragment = Fragment::new(&owner, parent);

        let a = text(&mut tree, parent);
        fragment.set_content(&mut tree, vec![a]);

        // El llamador re-parenta el contenido y luego libera el padre: `a`
        // sigue vivo, así que el conjunto pedido coincide con el vigente.
        tree.set_children(other, &[a]);
        tree.remove(parent);
        assert!(tree.contains(a), "el contenido sigue vivo");
        assert!(!tree.contains(parent), "el padre murió");

        fragment.set_content(&mut tree, vec![a]);

        assert_eq!(fragment.len(), 0, "el padre muerto limpia los ids");
        assert!(fragment.is_empty());
        assert!(tree.contains(a), "el id vivo ajeno no se toca");
    }

    /// 7. H6: un `Fragment` creado sobre un owner YA desmontado nace inerte:
    ///    sus scopes están desmontados y `set_content`/`clear` no tocan el
    ///    árbol ni panican.
    #[test]
    fn lifecycle_1f_fragment_on_disposed_owner_is_inert() {
        let mut tree = WidgetTree::new();
        let root = container(&mut tree, None);
        let parent = container(&mut tree, Some(root));
        let mut owner = Scope::new();
        owner.bind(&tree).expect("bind de test");
        owner.dismount(&mut tree);

        let mut fragment = Fragment::new(&owner, parent);
        assert!(fragment.scope.disposed(), "scope propio desmontado");
        assert!(
            fragment.content_scope.disposed(),
            "scope de contenido desmontado"
        );

        let ghost = text(&mut tree, parent);
        let before = kids(&tree, parent);
        fragment.set_content(&mut tree, vec![ghost]);
        fragment.clear(&mut tree);

        assert!(fragment.is_empty());
        assert_eq!(
            kids(&tree, parent),
            before,
            "el fragmento inerte no reordena ni remueve nada"
        );
        assert!(tree.contains(ghost), "el nodo ajeno sobrevive");
    }

    /// 9. U0-4 (Fase 2D): el registro histórico de `content_scope` crece
    ///    O(reemplazos) porque `set_content` desmonta del árbol los ids
    ///    anteriores pero NO los da de baja del scope (limitación 4 del
    ///    módulo). Al desmontar el owner, el scope libera su registro y los
    ///    widgets vuelven a 0 (el historial se vacía). El árbol regresa al
    ///    baseline (root + parent): cada ciclo deja UN solo nodo vivo.
    #[test]
    fn lifecycle_2d_registro_historico_crece_y_se_libera_al_desmontar() {
        let mut tree = WidgetTree::new();
        let root = container(&mut tree, None);
        let parent = container(&mut tree, Some(root));
        let mut owner = Scope::new();
        owner.bind(&tree).expect("bind de test");
        let mut fragment = Fragment::new(&owner, parent);
        let baseline = tree.len();

        let mut anterior: Option<WidgetId> = None;
        for _ in 0..100 {
            let nuevo = text(&mut tree, parent);
            fragment.set_content(&mut tree, vec![nuevo]);

            let vivos = fragment
                .ids()
                .iter()
                .filter(|id| tree.contains(**id))
                .count();
            assert_eq!(vivos, 1, "un único nodo del contenido vivo por ciclo");
            assert_eq!(fragment.len(), 1, "el contenido vigente es el nuevo nodo");
            assert!(tree.contains(nuevo), "el nodo nuevo vive en el árbol");
            if let Some(viejo) = anterior {
                assert!(
                    !tree.contains(viejo),
                    "el id anterior queda liberado del árbol"
                );
            }
            anterior = Some(nuevo);
        }

        // El registro histórico acumula una entrada por reemplazo aunque el
        // nodo anterior ya no exista en el árbol (limitación 4).
        let historico_max = fragment.content_scope.stats().widgets;
        assert_eq!(
            historico_max, 100,
            "el registro histórico crece O(reemplazos): una entrada por ciclo"
        );

        owner.dismount(&mut tree);

        assert!(
            fragment.content_scope.disposed(),
            "el scope de contenido queda desmontado con el owner"
        );
        let tras_dismount = fragment.content_scope.stats();
        println!(
            "METRIC escenario=u0_4_fragment_historico ciclos=100 historico_max={} tras_dismount={:?}",
            historico_max, tras_dismount
        );
        // Caracterización observada: `dismount` vacía el registro de widgets
        // (no solo marca `disposed`), por eso `widgets` vuelve a 0.
        assert_eq!(
            tras_dismount.widgets, 0,
            "al desmontar se libera el registro histórico de widgets"
        );
        assert!(tras_dismount.disposed, "el snapshot refleja disposed");
        assert_eq!(
            tree.len(),
            baseline,
            "el árbol vuelve al baseline (root + parent)"
        );
    }
}
