//! Identidad de árbol para los handles con estado (contrato 2D.0 §5.5).
//!
//! Cada handle que guarda un [`WidgetId`](engine::tree::WidgetId) recuerda
//! también el [`TreeId`](engine::tree::TreeId) del árbol donde se montó. Las
//! mutaciones heredadas comprueban esta identidad ANTES de tocar el nodo: en
//! debug un handle usado con otro árbol produce un diagnóstico; en release es
//! un no-op que no lee ni escribe nada del nodo.

use engine::tree::{TreeId, WidgetTree};

/// Comprueba que `tree` es el árbol `expected` del handle.
///
/// En debug, un desajuste dispara `debug_assert!` con el diagnóstico
/// `"handle de otro árbol"`. En release (o si coincide) devuelve el resultado
/// booleano senza efectos: el llamador debe retornar sin acceder al nodo
/// cuando devuelve `false`.
#[inline]
#[must_use]
pub(crate) fn same_tree(expected: TreeId, tree: &WidgetTree) -> bool {
    let found = tree.id();
    debug_assert!(
        found == expected,
        "handle de otro árbol ({expected:?} ≠ {found:?})"
    );
    found == expected
}
