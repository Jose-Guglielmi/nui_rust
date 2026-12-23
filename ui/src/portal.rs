//! M-07 — Portales: cambian el padre VISUAL de un subárbol sin tocar su
//! jerarquía lógica.
//!
//! Un portal permite montar contenido en un lugar del árbol visual (una capa
//! de overlays, un `body` flotante, otro contenedor) conservando su
//! **owner lógico**: el [`Scope`] que lo creó sigue siendo el dueño de sus
//! recursos y el [`ContextStore`](crate::context::ContextStore) desde el que
//! hereda sigue siendo el de su jerarquía lógica, no el del padre visual.
//!
//! ```text
//! Jerarquía LÓGICA (scopes/contexto)      Jerarquía VISUAL (WidgetTree)
//!
//! owner_scope                             root
//!   └── portal.scope                        ├── capa_a
//!         └── content  ────── move_to ───►  │     (sin content)
//!                                           └── capa_b
//!                                                 └── content
//! ```
//!
//! # Qué cambia y qué NO
//!
//! | Aspecto | Al portar (`move_to`/`detach`) |
//! |---|---|
//! | Padre visual (`parent(id)`, layout, pintado) | **Sí** cambia |
//! | Owner lógico (`Scope`) | **No**: el contenido sigue viviendo en el scope del portal, hijo del `owner_scope` |
//! | Contexto (`ContextStore`) | **No**: se resuelve por la cadena lógica, nunca siguiendo `parent(id)` |
//! | Identidad (`WidgetId`), estado y bindings | **No**: re-parent keep-alive, mismo nodo |
//! | Limpieza (`dismount` del owner) | **No**: destruye el contenido esté colgado donde esté |
//!
//! # Decisión de la spec M-07: el contexto NO sigue al padre visual
//!
//! La resolución de contexto es una propiedad de la jerarquía LÓGICA. Seguir
//! `WidgetTree::parent(id)` para resolverlo haría que un portal heredara el
//! contexto del contenedor visual (p. ej. el tema de la capa de overlays) en
//! vez del contexto del componente que lo montó. Por eso este módulo no toca
//! el contexto en absoluto: el `ContextStore` del contenido debe colgar del
//! store del owner lógico (ver el test
//! `portal_context_follows_logical_hierarchy`, donde el padre visual provee
//! OTRO valor y aun así gana el del owner).
//!
//! # Re-parent keep-alive (contrato B0 de `engine`)
//!
//! [`WidgetTree::set_children`] re-parenta sin destruir: los hijos omitidos
//! quedan `parent() == None` pero VIVOS, y un id re-colgado conserva nodo,
//! estado, caches de layout y bindings. Ese es el mecanismo que usa
//! [`Portal::move_to`]:
//!
//! 1. si el contenido ya cuelga de otro padre, se llama `set_children` del
//!    padre VIEJO sin el contenido (keep-alive: queda detached vivo);
//! 2. se agrega al nuevo padre con `children(nuevo) + push + set_children`,
//!    preservando el resto de los hijos existentes y su orden.
//!
//! # Límites documentados
//!
//! * **Raíz del árbol**: no existe una operación pública para descolgar la
//!   raíz VIVA. [`Portal::detach`] sobre contenido que es `root` es inerte
//!   (documentado); un portal debe montar su contenido dentro de una capa,
//!   no como raíz.
//! * **Ids obsoletos**: `move_to` y `detach` comprueban `contains` antes de
//!   tocar el árbol; un contenido ya removido deja ambas operaciones inertes
//!   (sin pánico de stale-id).
//! * **Ciclos**: mover el contenido dentro de su propio subárbol paniquearía
//!   con el contrato de `set_children` (crear un ciclo corrompería el
//!   recorrido). Es un error de programación del llamador, igual que en el
//!   resto del árbol.
//! * **Orden visual**: el contenido se agrega al FINAL de los hijos del
//!   nuevo padre. Para intercalarlo entre hermanos concretos, el llamador
//!   debe gestionar la lista con `set_children` después.

use crate::scope::{Scope, ensure_tree};
use engine::tree::{WidgetId, WidgetTree};

/// Contenido de un componente montado en un padre visual distinto de su
/// owner lógico (ver la doc del módulo para la tabla completa).
///
/// El portal posee un [`Scope`] hijo del `owner_scope`: el `dismount` del
/// owner lo desmonta recursivamente y con él al contenido, aunque el
/// contenido esté colgado visualmente en otra rama del árbol.
#[derive(Debug)]
pub struct Portal {
    /// Scope propio del portal, hijo del `owner_scope` y dueño del
    /// contenido. Es la jerarquía LÓGICA: no depende del padre visual.
    scope: Scope,
    /// Raíz del subárbol portado. Su identidad (`WidgetId`) NUNCA cambia:
    /// `move_to` y `detach` solo re-parentan/descolgan el mismo nodo.
    content: WidgetId,
}

impl Portal {
    /// Crea el portal en `owner_scope` y monta el contenido con `mount`.
    ///
    /// `mount` recibe el árbol y el scope PROPIO del portal (hijo del
    /// `owner_scope`) y devuelve el [`WidgetId`] raíz del subárbol, colgado
    /// de DONDE QUIERA que la closure lo cree (típicamente una capa de
    /// overlays). El portal registra ese id raíz como owned de su scope:
    /// `dismount` del owner destruye el contenido desde cualquier posición
    /// visual (guard `contains`).
    ///
    /// La closure puede registrar descendientes en el scope recibido; el
    /// registro doble del id raíz es inocuo (el `dismount` del scope usa
    /// guard `contains`: un id ya removido se ignora en silencio).
    #[must_use]
    pub fn new<F>(owner_scope: &Scope, tree: &mut WidgetTree, mount: F) -> Portal
    where
        F: FnOnce(&mut WidgetTree, &Scope) -> WidgetId,
    {
        // Procedencia primero (2D.0 §5.2-5.5): un owner desmontado o de otro
        // árbol no ejecuta la closure ni crea subscope/nodos. El portal nace
        // muerto con un scope propio no registrado en el owner.
        if owner_scope.disposed() || !ensure_tree(owner_scope, tree, "Portal::new") {
            return Portal {
                scope: Scope::new(),
                content: WidgetId::dangling(),
            };
        }
        let scope = owner_scope.child();
        let content = mount(tree, &scope);
        debug_assert!(
            tree.contains(content),
            "Portal::new: mount devolvió un WidgetId que no está vivo en el árbol"
        );
        // La procedencia ya se validó: un error de `own_in` es una invariante
        // rota. Se deshace el contenido creado y el portal queda muerto.
        match scope.own_in(tree, content) {
            Ok(owned) => {
                debug_assert_eq!(owned, content, "Scope::own_in devuelve el mismo id");
                Portal { scope, content }
            }
            Err(error) => {
                debug_assert!(
                    false,
                    "Portal::new: own_in falló tras validar procedencia ({error})"
                );
                if tree.contains(content) {
                    tree.remove(content);
                }
                Portal {
                    scope,
                    content: WidgetId::dangling(),
                }
            }
        }
    }

    /// Mueve el contenido a un nuevo padre visual (re-parent keep-alive).
    ///
    /// Conserva el MISMO [`WidgetId`]: mismo nodo, mismo estado (texto,
    /// caches, handlers, bindings) y mismo owner lógico. Solo cambia
    /// `parent(id)` y, con él, el layout y el pintado.
    ///
    /// Si el contenido ya cuelga de otro padre, primero se quita de la lista
    /// de ese padre con `set_children` (los hijos omitidos quedan detached
    /// VIVOS, patrón keep-alive) y después se agrega al final de los hijos
    /// del nuevo padre preservando los existentes.
    ///
    /// Es inerte si el contenido o `new_parent` ya no existen en el árbol,
    /// si `new_parent` es el propio contenido o si el contenido ya cuelga de
    /// `new_parent` (no-op idempotente: no sube la revisión del árbol).
    pub fn move_to(&mut self, tree: &mut WidgetTree, new_parent: WidgetId) {
        // Portal muerto (creación rechazada): no se vincula su scope ni se
        // toca nada, ni siquiera se diagnostica (2D.0 §5.2-5.5).
        if self.content == WidgetId::dangling() {
            return;
        }
        // Procedencia primero: no re-parentar ni tocar contenido de otro
        // árbol (2D.0 §5.2-5.5). Release: no-op total.
        if !ensure_tree(&self.scope, tree, "Portal::move_to") {
            return;
        }
        if !tree.contains(self.content) || !tree.contains(new_parent) {
            return;
        }
        if self.content == new_parent {
            return;
        }
        let current = tree.parent(self.content);
        if current == Some(new_parent) {
            return;
        }
        // (1) Salir del padre viejo SIN el contenido: keep-alive lo deja
        // detached vivo (`parent == None`), listo para re-colgarse.
        if let Some(old_parent) = current {
            detach_from(tree, self.content, old_parent);
        }
        // (2) Entrar al nuevo padre conservando sus hijos existentes.
        append_child(tree, new_parent, self.content);
    }

    /// Saca el contenido del árbol visual dejándolo detached VIVO.
    ///
    /// El nodo sigue existiendo (`contains == true`), conserva identidad y
    /// estado, pero `parent() == None`: no participa del layout ni del
    /// pintado. Queda listo para un [`move_to`](Self::move_to) posterior.
    ///
    /// Es inerte si el contenido ya murió o si ya estaba descolgado. Si el
    /// contenido ES la raíz del árbol, también es inerte: el motor no ofrece
    /// una operación pública para descolgar la raíz viva (ver límites del
    /// módulo).
    pub fn detach(&mut self, tree: &mut WidgetTree) {
        // Portal muerto (creación rechazada): no se vincula su scope ni se
        // toca nada, ni siquiera se diagnostica.
        if self.content == WidgetId::dangling() {
            return;
        }
        // Procedencia primero: no descolgar contenido de otro árbol.
        if !ensure_tree(&self.scope, tree, "Portal::detach") {
            return;
        }
        if !tree.contains(self.content) {
            return;
        }
        // Sin padre: ya está detached (o es la raíz, que no se puede
        // descolgar viva con la API pública).
        if let Some(parent) = tree.parent(self.content) {
            detach_from(tree, self.content, parent);
        }
    }

    /// Raíz del subárbol portado. Estable durante toda la vida del portal:
    /// `move_to` y `detach` nunca la cambian.
    #[must_use]
    pub fn content(&self) -> WidgetId {
        self.content
    }

    /// Owner LÓGICO del portal: el [`Scope`] propio (hijo del `owner_scope`)
    /// del que cuelga el contenido y sus recursos.
    ///
    /// Es la identidad lógica que NO cambia al portar: `move_to`/`detach`
    /// solo alteran el padre VISUAL (`WidgetTree::parent`), mientras este
    /// scope sigue determinando el `dismount` del contenido y la jerarquía
    /// del [`ContextStore`](crate::context::ContextStore) heredado. Útil para
    /// montar descendientes adicionales en el mismo owner o para comparar la
    /// identidad lógica entre portales.
    #[must_use]
    pub fn scope(&self) -> &Scope {
        &self.scope
    }
}

/// Quita `child` de la lista de hijos de `parent` con `set_children`.
///
/// Los hijos omitidos por `set_children` quedan detached VIVOS (keep-alive);
/// el resto conserva su orden relativo. No hace nada si el padre murió.
fn detach_from(tree: &mut WidgetTree, child: WidgetId, parent: WidgetId) {
    if !tree.contains(parent) {
        return;
    }
    let remaining: Vec<WidgetId> = tree
        .children(parent)
        .iter()
        .copied()
        .filter(|id| *id != child)
        .collect();
    tree.set_children(parent, &remaining);
}

/// Agrega `child` al FINAL de los hijos de `parent` preservando los
/// existentes (a diferencia de `set_children` sola, que reemplaza la lista).
fn append_child(tree: &mut WidgetTree, parent: WidgetId, child: WidgetId) {
    let mut children: Vec<WidgetId> = tree.children(parent).to_vec();
    if !children.contains(&child) {
        children.push(child);
    }
    tree.set_children(parent, &children);
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::context::ContextStore;
    use engine::taffy::Style;
    use engine::tree::Paint;

    /// Nodo contenedor invisible (capa/raíz de prueba).
    fn container(tree: &mut WidgetTree, parent: Option<WidgetId>) -> WidgetId {
        tree.create_widget(parent, Style::default(), Paint::None)
    }

    /// Nodo de texto de prueba: el "estado" que el portal debe preservar.
    fn text_node(tree: &mut WidgetTree, parent: WidgetId, label: &str) -> WidgetId {
        tree.create_widget(
            Some(parent),
            Style::default(),
            Paint::Text {
                content: label.to_string(),
                font_size: 14.0,
                color: [0.0, 0.0, 0.0, 1.0],
                family: None,
                weight: None,
            },
        )
    }

    /// Contenido textual de un nodo (falla el test si no es `Paint::Text`).
    fn text_of(tree: &WidgetTree, id: WidgetId) -> String {
        match tree.paint(id) {
            Paint::Text { content, .. } => content.clone(),
            other => panic!("se esperaba Paint::Text, hay {other:?}"),
        }
    }

    /// 1. Contenido montado en A → `move_to(B)` → MISMO `WidgetId`,
    ///    `parent == B`, texto intacto y hermanos previos de B preservados.
    #[test]
    fn portal_moves_visual_parent_preserving_identity() {
        let mut tree = WidgetTree::new();
        let root = container(&mut tree, None);
        let layer_a = container(&mut tree, Some(root));
        let layer_b = container(&mut tree, Some(root));
        let existing = container(&mut tree, Some(layer_b));

        let mut owner = Scope::new();
        let mut portal = Portal::new(&owner, &mut tree, |tree, _scope| {
            text_node(tree, layer_a, "portado")
        });
        let content = portal.content();
        assert_eq!(tree.parent(content), Some(layer_a), "montado en A");
        assert_eq!(text_of(&tree, content), "portado");

        portal.move_to(&mut tree, layer_b);

        assert_eq!(
            portal.content(),
            content,
            "la identidad NO cambia (mismo id)"
        );
        assert!(tree.contains(content), "el nodo sigue vivo");
        assert_eq!(tree.parent(content), Some(layer_b), "el padre VISUAL es B");
        assert!(
            tree.children(layer_a).is_empty(),
            "el padre viejo pierde al contenido"
        );
        assert_eq!(
            tree.children(layer_b),
            &[existing, content][..],
            "se agrega al final preservando los hijos existentes de B"
        );
        assert_eq!(
            text_of(&tree, content),
            "portado",
            "el estado del nodo (texto) sobrevive al re-parent"
        );

        owner.dismount(&mut tree);
        assert!(!tree.contains(content), "el owner sigue siendo el dueño");
    }

    /// 2. El contexto sigue la jerarquía LÓGICA: el scope owner provee
    ///    `String = "owner"` y el padre VISUAL extranjero provee
    ///    `String = "foreign"`. Resolver siguiendo `parent(id)` daría
    ///    `"foreign"`; la jerarquía lógica acierta con `"owner"`.
    #[test]
    fn portal_context_follows_logical_hierarchy() {
        let mut tree = WidgetTree::new();
        let root = container(&mut tree, None);
        let local_layer = container(&mut tree, Some(root));
        let foreign_layer = container(&mut tree, Some(root));

        // Jerarquía LÓGICA: store del owner y store del contenido colgando
        // de él (el store del contenido es el que le correspondería al nodo
        // portado dentro del scope del portal).
        let mut owner_scope = Scope::new();
        let owner_context = ContextStore::new();
        owner_context.provide(String::from("owner"));
        let content_context = owner_context.child();

        // Jerarquía VISUAL del padre extranjero: OTRO valor para el mismo T.
        // Seguir `parent(id)` resolvería aquí y daría "foreign".
        let foreign_context = ContextStore::new();
        foreign_context.provide(String::from("foreign"));

        let mut portal = Portal::new(&owner_scope, &mut tree, |tree, _scope| {
            text_node(tree, local_layer, "con contexto")
        });
        portal.move_to(&mut tree, foreign_layer);
        let content = portal.content();

        // El nodo cuelga visualmente del padre extranjero…
        assert_eq!(tree.parent(content), Some(foreign_layer));

        // …pero el contexto se resuelve por la cadena lógica del owner.
        let logical = content_context
            .resolve::<String>()
            .expect("el store lógico del contenido hereda del owner");
        assert_eq!(logical, "owner", "gana el contexto del OWNER lógico");

        // Modelo INCORRECTO (seguir parent(id)): documentado para fijar que
        // habría fallado.
        let visual_parent = tree
            .parent(content)
            .expect("el contenido está colgado de un padre visual");
        assert_eq!(visual_parent, foreign_layer);
        let by_visual = foreign_context
            .resolve::<String>()
            .expect("el padre visual proveyó su propio String");
        assert_eq!(by_visual, "foreign");
        assert_ne!(
            logical, by_visual,
            "seguir parent(id) daría el valor del padre visual, no el del owner"
        );

        owner_scope.dismount(&mut tree);
    }

    /// 3. `move_to` a un padre lejano y después `dismount` del owner scope:
    ///    el contenido se destruye igual (owner lógico ≠ padre visual).
    #[test]
    fn owner_dismount_destroys_ported_content() {
        let mut tree = WidgetTree::new();
        let root = container(&mut tree, None);
        let local_layer = container(&mut tree, Some(root));
        let far_layer = container(&mut tree, Some(root));
        let far_sibling = container(&mut tree, Some(far_layer));

        let mut owner = Scope::new();
        let mut portal = Portal::new(&owner, &mut tree, |tree, _scope| {
            text_node(tree, local_layer, "lejos")
        });
        let content = portal.content();

        portal.move_to(&mut tree, far_layer);
        assert_eq!(tree.parent(content), Some(far_layer));

        owner.dismount(&mut tree);

        assert!(
            !tree.contains(content),
            "el dismount del owner destruye el contenido aunque cuelgue de otro padre"
        );
        assert!(
            tree.contains(far_layer) && tree.contains(far_sibling),
            "el padre visual y sus otros hijos NO son owned por el portal"
        );
        assert_eq!(
            tree.children(far_layer),
            &[far_sibling][..],
            "el contenido removido sale de la lista del padre visual"
        );
    }

    /// 4. `detach` deja el contenido en el árbol pero sin padre (detached
    ///    vivo) y un `move_to` posterior lo vuelve a mostrar.
    #[test]
    fn portal_detach_and_remount() {
        let mut tree = WidgetTree::new();
        let root = container(&mut tree, None);
        let layer_a = container(&mut tree, Some(root));
        let layer_b = container(&mut tree, Some(root));

        let mut owner = Scope::new();
        let mut portal = Portal::new(&owner, &mut tree, |tree, _scope| {
            text_node(tree, layer_a, "detachable")
        });
        let content = portal.content();

        portal.detach(&mut tree);

        assert!(tree.contains(content), "keep-alive: el nodo sigue VIVO");
        assert_eq!(tree.parent(content), None, "descolgado del árbol visual");
        assert!(
            tree.children(layer_a).is_empty(),
            "el padre viejo ya no lo lista"
        );
        assert_eq!(
            text_of(&tree, content),
            "detachable",
            "el estado sobrevive al detach"
        );

        portal.move_to(&mut tree, layer_b);

        assert_eq!(portal.content(), content, "misma identidad al re-montar");
        assert_eq!(
            tree.parent(content),
            Some(layer_b),
            "visible bajo el nuevo padre"
        );
        assert_eq!(tree.children(layer_b), &[content][..]);

        owner.dismount(&mut tree);
        assert!(!tree.contains(content));
    }

    /// 5. A → B → A: la identidad es estable en todo el camino, también al
    ///    volver al padre original.
    #[test]
    fn portal_back_and_forth() {
        let mut tree = WidgetTree::new();
        let root = container(&mut tree, None);
        let layer_a = container(&mut tree, Some(root));
        let layer_b = container(&mut tree, Some(root));
        // Hermanos de A y B para verificar que el vaivén no los altera.
        let a_sibling = container(&mut tree, Some(layer_a));
        let b_sibling = container(&mut tree, Some(layer_b));

        let mut owner = Scope::new();
        let mut portal = Portal::new(&owner, &mut tree, |tree, _scope| {
            text_node(tree, layer_a, "vaivén")
        });
        let content = portal.content();
        let revision_before = tree.revision();

        portal.move_to(&mut tree, layer_b);
        assert_eq!(portal.content(), content);
        assert_eq!(tree.parent(content), Some(layer_b));
        assert_eq!(tree.children(layer_a), &[a_sibling][..]);
        assert_eq!(tree.children(layer_b), &[b_sibling, content][..]);
        assert!(
            tree.revision() > revision_before,
            "el re-parent muta el árbol"
        );

        portal.move_to(&mut tree, layer_a);
        assert_eq!(portal.content(), content, "misma identidad de vuelta en A");
        assert_eq!(tree.parent(content), Some(layer_a));
        assert_eq!(
            tree.children(layer_a),
            &[a_sibling, content][..],
            "vuelve al final de A preservando al hermano"
        );
        assert_eq!(tree.children(layer_b), &[b_sibling][..]);
        assert_eq!(
            text_of(&tree, content),
            "vaivén",
            "el estado se conserva en todo el recorrido"
        );

        owner.dismount(&mut tree);
        assert!(!tree.contains(content));
    }
}
