//! Diff por clave entre dos IR de la misma vista (hot reload, tanda 2a).
//!
//! El algoritmo es puramente estructural y no depende del motor: compara por
//! `key` y produce las operaciones mínimas que un consumidor necesita para
//! reconciliar un árbol ya montado:
//!
//! - [`PropChange`]: props de un nodo que existe en ambas IR con el mismo
//!   [`Kind`], con el valor NUEVO (`None` cuando la prop desaparece y debe
//!   volver al default del builder).
//! - [`AddedNode`]: raíz de un subárbol nuevo (key inexistente o `kind`
//!   distinto), con su padre, el índice visual y el subárbol completo.
//! - `removed`: raíces de subárboles que dejan de existir. Los descendientes de
//!   una raíz quitada no se listan por separado: remover el subárbol los cubre.
//! - [`Reorder`]: padres cuyo orden de hijos cambió. La lista guarda TODAS las
//!   keys nuevas de los hijos, en orden visual.
//!
//! Un cambio de `kind` con la misma key se representa como quitar + agregar.
//! Una key que existe en ambas IR con el mismo kind y padres distintos no se
//! modela como movimiento: el consumidor la conserva y reconcilia el orden de
//! ambos padres.

use std::collections::HashMap;

use crate::ir::{PropName, Value, ViewChild, ViewNode};

/// Una prop de un nodo existente cambió de valor.
#[derive(Debug, Clone, PartialEq)]
pub struct PropChange {
    /// Key del nodo afectado.
    pub key: String,
    /// Props cambiadas con su valor NUEVO (`None` = prop eliminada).
    pub props: Vec<(PropName, Option<Value>)>,
}

/// Raíz de un subárbol que debe montarse.
#[derive(Debug, Clone, PartialEq)]
pub struct AddedNode {
    /// Key del padre, o `None` si el subárbol es una raíz nueva.
    pub parent: Option<String>,
    /// Índice visual dentro del padre.
    pub index: usize,
    /// Subárbol nuevo completo.
    pub node: ViewNode,
}

/// Padre cuyo orden de hijos cambió.
#[derive(Debug, Clone, PartialEq)]
pub struct Reorder {
    /// Key del padre contenedor.
    pub parent: String,
    /// Keys de TODOS los hijos en el orden visual nuevo.
    pub keys: Vec<String>,
}

/// Resultado de [`diff`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ViewDiff {
    /// Props cambiadas de nodos conservados.
    pub changed_props: Vec<PropChange>,
    /// Subárboles nuevos que deben montarse.
    pub added: Vec<AddedNode>,
    /// Raíces de subárboles que deben quitarse.
    pub removed: Vec<String>,
    /// Padres cuyo orden de hijos cambió.
    pub reordered: Vec<Reorder>,
}

impl ViewDiff {
    /// `true` si no hay ninguna operación pendiente.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.changed_props.is_empty()
            && self.added.is_empty()
            && self.removed.is_empty()
            && self.reordered.is_empty()
    }
}

/// Compara `old` con `new` por `key` y devuelve las operaciones necesarias.
#[must_use]
pub fn diff(old: &ViewNode, new: &ViewNode) -> ViewDiff {
    let mut old_nodes = HashMap::new();
    index(old, &mut old_nodes);
    let mut new_nodes = HashMap::new();
    index(new, &mut new_nodes);

    let mut removed = Vec::new();
    collect_removed_roots(old, &new_nodes, &mut removed);

    let mut added = Vec::new();
    collect_added(new, None, 0, &old_nodes, false, &mut added);

    let mut changed_props = Vec::new();
    collect_props(new, &old_nodes, &mut changed_props);

    let mut reordered = Vec::new();
    collect_reordered(new, &old_nodes, &new_nodes, &mut reordered);

    ViewDiff {
        changed_props,
        added,
        removed,
        reordered,
    }
}

fn index<'a>(node: &'a ViewNode, nodes: &mut HashMap<String, &'a ViewNode>) {
    nodes.insert(node.key.clone(), node);
    for child in &node.children {
        if let ViewChild::Node(child) = child {
            index(child, nodes);
        }
    }
}

/// `true` si el nodo viejo desaparece o cambia de kind.
fn is_replaced(node: &ViewNode, new_nodes: &HashMap<String, &ViewNode>) -> bool {
    match new_nodes.get(&node.key) {
        None => true,
        Some(new) => new.kind != node.kind,
    }
}

fn collect_removed_roots(
    node: &ViewNode,
    new_nodes: &HashMap<String, &ViewNode>,
    out: &mut Vec<String>,
) {
    if is_replaced(node, new_nodes) {
        out.push(node.key.clone());
        return;
    }
    for child in &node.children {
        if let ViewChild::Node(child) = child {
            collect_removed_roots(child, new_nodes, out);
        }
    }
}

fn collect_added(
    node: &ViewNode,
    parent: Option<&str>,
    index: usize,
    old_nodes: &HashMap<String, &ViewNode>,
    parent_added: bool,
    out: &mut Vec<AddedNode>,
) {
    let node_added = match old_nodes.get(&node.key) {
        None => true,
        Some(old) => old.kind != node.kind,
    };
    if node_added && !parent_added {
        out.push(AddedNode {
            parent: parent.map(str::to_string),
            index,
            node: node.clone(),
        });
    }
    for (child_index, child) in node.children.iter().enumerate() {
        let ViewChild::Node(child) = child else {
            continue;
        };
        collect_added(
            child,
            Some(node.key.as_str()),
            child_index,
            old_nodes,
            parent_added || node_added,
            out,
        );
    }
}

fn collect_props(
    node: &ViewNode,
    old_nodes: &HashMap<String, &ViewNode>,
    out: &mut Vec<PropChange>,
) {
    if let Some(old) = old_nodes.get(&node.key)
        && old.kind == node.kind
    {
        let props = changed_props(old, node);
        if !props.is_empty() {
            out.push(PropChange {
                key: node.key.clone(),
                props,
            });
        }
    }
    for child in &node.children {
        if let ViewChild::Node(child) = child {
            collect_props(child, old_nodes, out);
        }
    }
}

fn changed_props(old: &ViewNode, new: &ViewNode) -> Vec<(PropName, Option<Value>)> {
    let mut changes = Vec::new();
    for &prop in PropName::ALL {
        let old_value = old
            .props
            .iter()
            .find(|(name, _)| *name == prop)
            .map(|(_, v)| v);
        let new_value = new
            .props
            .iter()
            .find(|(name, _)| *name == prop)
            .map(|(_, v)| v);
        if old_value != new_value {
            changes.push((prop, new_value.cloned()));
        }
    }
    changes
}

fn collect_reordered(
    node: &ViewNode,
    old_nodes: &HashMap<String, &ViewNode>,
    new_nodes: &HashMap<String, &ViewNode>,
    out: &mut Vec<Reorder>,
) {
    if let Some(old) = old_nodes.get(&node.key)
        && old.kind == node.kind
        && node.kind.accepts_children()
    {
        let old_order: Vec<&str> = old
            .children
            .iter()
            .filter_map(|child| match child {
                ViewChild::Node(child) if new_nodes.contains_key(&child.key) => {
                    Some(child.key.as_str())
                }
                _ => None,
            })
            .collect();
        let new_order: Vec<&str> = node
            .children
            .iter()
            .filter_map(|child| match child {
                ViewChild::Node(child) if old_nodes.contains_key(&child.key) => {
                    Some(child.key.as_str())
                }
                _ => None,
            })
            .collect();
        if old_order != new_order {
            out.push(Reorder {
                parent: node.key.clone(),
                keys: node
                    .children
                    .iter()
                    .filter_map(|child| match child {
                        ViewChild::Node(child) => Some(child.key.clone()),
                        _ => None,
                    })
                    .collect(),
            });
        }
    }
    for child in &node.children {
        if let ViewChild::Node(child) = child {
            collect_reordered(child, old_nodes, new_nodes, out);
        }
    }
}

/// Subárbol de ejemplo usado por los tests del módulo.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::Kind;

    fn sample(kind: Kind, key: &str) -> ViewNode {
        ViewNode {
            kind,
            key: key.to_string(),
            props: Vec::new(),
            children: Vec::new(),
        }
    }

    fn text(key: &str, value: &str) -> ViewNode {
        ViewNode {
            kind: Kind::Text,
            key: key.to_string(),
            props: vec![(PropName::Text, Value::Str(value.to_string()))],
            children: Vec::new(),
        }
    }

    fn column(children: Vec<ViewNode>) -> ViewNode {
        ViewNode {
            kind: Kind::Column,
            key: "raiz".to_string(),
            props: vec![(PropName::Padding, Value::Num(8.0))],
            children: children.into_iter().map(ViewChild::Node).collect(),
        }
    }

    #[test]
    fn identical_ir_has_no_operations() {
        let node = column(vec![text("a", "A"), text("b", "B")]);
        assert!(diff(&node, &node).is_empty());
    }

    #[test]
    fn changed_literal_reports_the_prop() {
        let old = column(vec![text("a", "A")]);
        let new = column(vec![text("a", "B")]);
        let result = diff(&old, &new);
        assert_eq!(
            result.changed_props,
            vec![PropChange {
                key: "a".to_string(),
                props: vec![(PropName::Text, Some(Value::Str("B".to_string())))],
            }]
        );
        assert!(result.added.is_empty() && result.removed.is_empty());
    }

    #[test]
    fn token_to_literal_is_a_prop_change() {
        let old = ViewNode {
            kind: Kind::Text,
            key: "label".into(),
            props: vec![
                (PropName::Text, Value::Str("Hola".into())),
                (PropName::Color, Value::Token("primary".into())),
            ],
            children: Vec::new(),
        };
        let new = ViewNode {
            props: vec![
                (PropName::Text, Value::Str("Hola".into())),
                (PropName::Color, Value::Color(0x25_63_EB, 1.0)),
            ],
            ..old.clone()
        };
        assert_eq!(
            diff(&old, &new).changed_props[0].props,
            vec![(PropName::Color, Some(Value::Color(0x25_63_EB, 1.0)))]
        );
    }

    #[test]
    fn every_catalogued_prop_is_diffed_when_changed_added_or_removed() {
        for &prop in PropName::ALL {
            let old_value = Value::Str("anterior".to_string());
            let new_value = Value::Str("nuevo".to_string());
            let old = ViewNode {
                kind: Kind::Column,
                key: "raiz".to_string(),
                props: vec![(prop, old_value)],
                children: Vec::new(),
            };
            let changed = ViewNode {
                props: vec![(prop, new_value.clone())],
                ..old.clone()
            };
            let added = ViewNode {
                props: vec![(prop, new_value.clone())],
                ..sample(Kind::Column, "raiz")
            };
            let removed = sample(Kind::Column, "raiz");

            assert_eq!(
                diff(&old, &changed).changed_props[0].props,
                vec![(prop, Some(new_value.clone()))],
                "la prop {:?} debe informar cambios",
                prop
            );
            assert_eq!(
                diff(&removed, &added).changed_props[0].props,
                vec![(prop, Some(new_value))],
                "la prop {:?} debe informar altas",
                prop
            );
            assert_eq!(
                diff(&old, &removed).changed_props[0].props,
                vec![(prop, None)],
                "la prop {:?} debe informar bajas",
                prop
            );
        }
    }

    #[test]
    fn changed_container_style_reports_each_prop() {
        let old = column(vec![]);
        let mut new = column(vec![]);
        new.props = vec![
            (PropName::Padding, Value::Num(12.0)),
            (PropName::Gap, Value::Num(4.0)),
            (PropName::Background, Value::Color(0x00_00_00, 1.0)),
        ];
        let result = diff(&old, &new);
        let changes = &result.changed_props[0];
        assert_eq!(changes.key, "raiz");
        assert_eq!(
            changes.props.iter().map(|(p, _)| *p).collect::<Vec<_>>(),
            vec![PropName::Padding, PropName::Gap, PropName::Background]
        );
    }

    #[test]
    fn removed_prop_reports_none() {
        let old = column(vec![]);
        let mut new = column(vec![]);
        new.props = Vec::new();
        let result = diff(&old, &new);
        assert_eq!(
            result.changed_props[0].props,
            vec![(PropName::Padding, None)]
        );
    }

    #[test]
    fn added_child_carries_parent_and_index() {
        let old = column(vec![text("a", "A")]);
        let new = column(vec![text("a", "A"), text("b", "B")]);
        let result = diff(&old, &new);
        assert_eq!(result.added.len(), 1);
        let added = &result.added[0];
        assert_eq!(added.parent.as_deref(), Some("raiz"));
        assert_eq!(added.index, 1);
        assert_eq!(added.node.key, "b");
    }

    #[test]
    fn added_subtree_is_reported_once_at_its_root() {
        let old = column(vec![text("a", "A")]);
        let mut row = sample(Kind::Row, "fila");
        row.children = vec![
            ViewChild::Node(text("b", "B")),
            ViewChild::Node(text("c", "C")),
        ];
        let new = column(vec![text("a", "A"), row]);
        let result = diff(&old, &new);
        assert_eq!(result.added.len(), 1);
        assert_eq!(result.added[0].node.key, "fila");
        assert_eq!(result.added[0].node.children.len(), 2);
    }

    #[test]
    fn removed_child_is_a_root_and_descendants_are_implicit() {
        let mut row = sample(Kind::Row, "fila");
        row.children = vec![ViewChild::Node(text("b", "B"))];
        let old = column(vec![text("a", "A"), row]);
        let new = column(vec![text("a", "A")]);
        let result = diff(&old, &new);
        assert_eq!(result.removed, vec!["fila".to_string()]);
        assert_eq!(result.removed.len(), 1, "el descendiente no se lista");
    }

    #[test]
    fn reorder_reports_the_parent_and_full_new_order() {
        let old = column(vec![text("a", "A"), text("b", "B")]);
        let new = column(vec![text("b", "B"), text("a", "A")]);
        let result = diff(&old, &new);
        assert_eq!(
            result.reordered,
            vec![Reorder {
                parent: "raiz".to_string(),
                keys: vec!["b".to_string(), "a".to_string()],
            }]
        );
    }

    #[test]
    fn pure_addition_is_not_a_reorder() {
        let old = column(vec![text("a", "A"), text("b", "B")]);
        let new = column(vec![text("a", "A"), text("nuevo", "N"), text("b", "B")]);
        let result = diff(&old, &new);
        assert!(result.reordered.is_empty(), "el orden relativo no cambió");
        assert_eq!(result.added[0].index, 1);
    }

    #[test]
    fn kind_change_with_the_same_key_is_remove_plus_add() {
        let old = column(vec![sample(Kind::Text, "nodo")]);
        let new = column(vec![sample(Kind::Button, "nodo")]);
        let result = diff(&old, &new);
        assert_eq!(result.removed, vec!["nodo".to_string()]);
        assert_eq!(result.added.len(), 1);
        assert_eq!(result.added[0].node.key, "nodo");
        assert_eq!(result.added[0].node.kind, Kind::Button);
        assert!(
            result.changed_props.is_empty(),
            "un nodo reemplazado no reporta props"
        );
    }

    #[test]
    fn multiple_roots_and_nested_reorders_are_detected() {
        let mut fila = sample(Kind::Row, "fila");
        fila.children = vec![
            ViewChild::Node(text("x", "X")),
            ViewChild::Node(text("y", "Y")),
        ];
        let old = column(vec![fila.clone(), text("z", "Z")]);
        fila.children = vec![
            ViewChild::Node(text("y", "Y")),
            ViewChild::Node(text("x", "X")),
        ];
        let new = column(vec![text("z", "Z"), fila]);
        let result = diff(&old, &new);
        assert_eq!(result.reordered.len(), 2);
        let parents: Vec<&str> = result
            .reordered
            .iter()
            .map(|reorder| reorder.parent.as_str())
            .collect();
        assert!(parents.contains(&"raiz"));
        assert!(parents.contains(&"fila"));
    }
}
