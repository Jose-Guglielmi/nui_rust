//! I3a — medición del coste de `Scope` y de su vínculo de familia.
//!
//! `Scope` conserva el tamaño de un único `Rc` (8 B). El vínculo de árbol vive
//! DENTRO del `ScopeInner` compartido como un `Rc<ScopeFamily>`: una
//! asignación por FAMILIA (la crea `Scope::new`, `child()` solo clona el `Rc`).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

use engine::tree::{TreeId, WidgetTree};
use ui::Scope;

struct Counting;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static BYTES: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if new_size > layout.size() {
            BYTES.fetch_add(new_size - layout.size(), Ordering::Relaxed);
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn reset() {
    ALLOCATIONS.store(0, Ordering::Relaxed);
    BYTES.store(0, Ordering::Relaxed);
}

fn take() -> (usize, usize) {
    (
        ALLOCATIONS.load(Ordering::Relaxed),
        BYTES.load(Ordering::Relaxed),
    )
}

#[test]
fn scope_bind_alloc_2d0_measurements() {
    let size_of_scope = std::mem::size_of::<Scope>();
    assert_eq!(size_of_scope, 8, "Scope debe seguir siendo un único Rc");

    // Scope::new: Rc<RefCell<ScopeInner>> + Rc<ScopeFamily>.
    reset();
    let root = Scope::new();
    let (new_allocs, new_bytes) = take();

    // El primer child() puede asignar además la capacidad del Vec de hijos
    // del padre; el segundo ya cabe en esa capacidad y mide SOLO su
    // Rc<RefCell<ScopeInner>>.
    let _first = root.child();
    reset();
    let _second = root.child();
    let (child_allocs, child_bytes) = take();

    let family_rcbox_bytes = new_bytes - child_bytes;
    let contract_estimate =
        2 * std::mem::size_of::<usize>() + std::mem::size_of::<Cell<Option<TreeId>>>();
    // `ScopeFamily` añade el contador de rechazos (Cell<usize>) y el padding
    // de alineación del RcBox; el tamaño real lo mide el allocator.
    let minimum = contract_estimate + std::mem::size_of::<Cell<usize>>();

    println!(
        "size_of::<Scope>() = {size_of_scope} B | \
         size_of::<Cell<Option<TreeId>>>() = {} B | \
         coste celda de vínculo (contrato: 2*usize + celda) = {contract_estimate} B | \
         RcBox<ScopeFamily> real (celda + contador + padding) = {family_rcbox_bytes} B",
        std::mem::size_of::<Cell<Option<TreeId>>>(),
    );
    println!(
        "Scope::new(): {new_allocs} asignaciones, {new_bytes} B | \
         child() con capacidad disponible: {child_allocs} asignación, {child_bytes} B"
    );
    println!(
        "coste del vínculo de familia dentro de Scope::new(): \
         {family_rcbox_bytes} B (1 RcBox; child no lo reasigna)"
    );

    assert_eq!(new_allocs, 2, "Scope::new crea inner + familia");
    assert_eq!(child_allocs, 1, "child reutiliza la familia y la capacidad");
    assert!(
        family_rcbox_bytes >= minimum,
        "el RcBox incluye al menos cabecera + celda + contador"
    );

    // El vínculo funciona y no altera el tamaño del handle.
    let tree = WidgetTree::new();
    root.bind(&tree).expect("bind");
    assert_eq!(root.tree(), Some(tree.id()));
    assert_eq!(std::mem::size_of::<Scope>(), size_of_scope);
}
