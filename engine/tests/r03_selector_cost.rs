//! Sonda R03.2 — coste de los selectores de `Store`.
//!
//! Binario de test propio: instala un `#[global_allocator]` que cuenta
//! asignaciones y bytes asignados SOLO para estas mediciones (código exclusivo
//! de test; no toca el engine). Para cada escenario mide, por actualización
//! (`dispatch` + drenaje completo):
//!
//! * tiempo con `Instant` (mediana; 201 iteraciones en release, 31 en debug),
//! * clones del estado `S` (impl `Clone` manual con contador atómico),
//! * nº de asignaciones y bytes del allocator,
//! * nº de notificaciones a callbacks de selectores.
//!
//! Escenarios: estado pequeño (`~32 B`, `Copy`-like) y grande (`Vec<u64>` de
//! 100 000 + `String`); baseline `n=0` (sin selectores) + 1, 10 y 100
//! selectores, cada uno proyectando un bit distinto; y dos actualizaciones:
//! (a) cambia lo observado por todos los selectores (todos los bits
//! proyectados) y (b) cambia un campo que NINGÚN selector observa (bit 127), de
//! modo que la salida de todos es igual. El baseline `n=0` atribuye los clones
//! de `Signal::update`/`dispatch` frente a los clones por selector
//! (`store.rs:214`, `state.get()`).
//!
//! Ejecutar con `--test-threads=1 --ignored --nocapture`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use engine::state::{Computed, StateRuntime, Store, Subscription};

/// Asignaciones acumuladas desde el último reset.
static ALLOCS: AtomicUsize = AtomicUsize::new(0);

/// Bytes acumulados desde el último reset (bytes PEDIDOS, no vivos).
static BYTES: AtomicUsize = AtomicUsize::new(0);

/// Clones del estado pequeño.
static SMALL_CLONES: AtomicUsize = AtomicUsize::new(0);

/// Clones del estado grande.
static LARGE_CLONES: AtomicUsize = AtomicUsize::new(0);

/// Bit de estado que ningún selector observa en el escenario (b).
const BIT_NO_OBSERVADO: usize = 127;

/// Allocator de sistema con contadores. `bytes` suma el tamaño pedido en
/// `alloc`/`alloc_zeroed` y el tamaño NUEVO en `realloc`; `dealloc` no resta
/// (medimos asignación, no memoria viva).
struct CountingAlloc;

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(new_size, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

/// Estado ~32 B con 128 bits observables (cada selector proyecta uno).
#[derive(PartialEq, Debug)]
struct Small {
    bits: [u32; 4],
    aux: u64,
    tag: u64,
}

impl Clone for Small {
    fn clone(&self) -> Self {
        SMALL_CLONES.fetch_add(1, Ordering::Relaxed);
        Self {
            bits: self.bits,
            aux: self.aux,
            tag: self.tag,
        }
    }
}

/// Estado grande: mismos 128 bits + `Vec<u64>` de 100 000 + `String`.
#[derive(PartialEq, Debug)]
struct Large {
    bits: [u32; 4],
    aux: u64,
    tag: u64,
    big: Vec<u64>,
    text: String,
}

impl Clone for Large {
    fn clone(&self) -> Self {
        LARGE_CLONES.fetch_add(1, Ordering::Relaxed);
        Self {
            bits: self.bits,
            aux: self.aux,
            tag: self.tag,
            big: self.big.clone(),
            text: self.text.clone(),
        }
    }
}

/// Proyección/actualización común de los dos estados.
trait ProbeState: Clone + PartialEq + Send + Sync + 'static {
    fn bit(&self, index: usize) -> u32;
    fn flip(&mut self, index: usize);
}

impl ProbeState for Small {
    fn bit(&self, index: usize) -> u32 {
        (self.bits[index / 32] >> (index % 32)) & 1
    }

    fn flip(&mut self, index: usize) {
        self.bits[index / 32] ^= 1u32 << (index % 32);
    }
}

impl ProbeState for Large {
    fn bit(&self, index: usize) -> u32 {
        (self.bits[index / 32] >> (index % 32)) & 1
    }

    fn flip(&mut self, index: usize) {
        self.bits[index / 32] ^= 1u32 << (index % 32);
    }
}

/// Aplica la actualización del escenario: (a) toca todos los bits observados
/// (0..n; con `n=0` toca el bit 0 para que el baseline también cambie el
/// estado) y (b) toca un bit que ningún selector proyecta.
fn actualizar<S: ProbeState>(store: &Store<S>, n: usize, cambia: bool) {
    if cambia {
        let bits = n.max(1);
        let _ = store.dispatch(|s| {
            for i in 0..bits {
                s.flip(i);
            }
        });
    } else {
        let _ = store.dispatch(|s| s.flip(BIT_NO_OBSERVADO));
    }
}

fn mediana_u128(mut valores: Vec<u128>) -> u128 {
    valores.sort_unstable();
    let mitad = valores.len() / 2;
    if valores.len().is_multiple_of(2) {
        (valores[mitad - 1] + valores[mitad]) / 2
    } else {
        valores[mitad]
    }
}

fn mediana_usize(mut valores: Vec<usize>) -> usize {
    valores.sort_unstable();
    let mitad = valores.len() / 2;
    if valores.len().is_multiple_of(2) {
        (valores[mitad - 1] + valores[mitad]) / 2
    } else {
        valores[mitad]
    }
}

/// Corre los escenarios (baseline sin selectores + 3 tamaños × 2 tipos) para
/// un estado.
fn medir<S: ProbeState>(estado: &str, inicial: S, clones: &'static AtomicUsize) {
    let runtime = StateRuntime::new();
    let iteraciones = if cfg!(debug_assertions) { 31usize } else { 201 };

    for n in [0usize, 1, 10, 100] {
        for cambia in [true, false] {
            let tipo = if cambia { "cambia" } else { "igual" };

            // Store + selectores frescos por escenario (un Store comparte el
            // estado con todos sus selectores; mezclar escenarios contaminaría
            // el conteo de notificaciones).
            let store = Store::new(inicial.clone());
            let notificaciones = std::sync::Arc::new(AtomicUsize::new(0));
            let mut salidas: Vec<Computed<u32>> = Vec::with_capacity(n);
            let mut handles: Vec<Subscription> = Vec::with_capacity(n);
            for i in 0..n {
                let selector = store.select(move |s: &S| s.bit(i));
                let contador = std::sync::Arc::clone(&notificaciones);
                let handle = selector.subscribe(move |_valor: &u32| {
                    contador.fetch_add(1, Ordering::SeqCst);
                });
                salidas.push(selector);
                handles.push(handle);
            }

            while runtime.drain() {}
            for _ in 0..3 {
                actualizar(&store, n, cambia);
                while runtime.drain() {}
            }

            let mut tiempos = Vec::with_capacity(iteraciones);
            let mut clones_v = Vec::with_capacity(iteraciones);
            let mut allocs_v = Vec::with_capacity(iteraciones);
            let mut bytes_v = Vec::with_capacity(iteraciones);
            let mut notifs_v = Vec::with_capacity(iteraciones);

            for _ in 0..iteraciones {
                while runtime.drain() {}
                ALLOCS.store(0, Ordering::SeqCst);
                BYTES.store(0, Ordering::SeqCst);
                clones.store(0, Ordering::SeqCst);
                notificaciones.store(0, Ordering::SeqCst);

                let inicio = Instant::now();
                actualizar(&store, n, cambia);
                while runtime.drain() {}
                let transcurrido = inicio.elapsed().as_nanos();

                tiempos.push(transcurrido);
                clones_v.push(clones.load(Ordering::SeqCst));
                allocs_v.push(ALLOCS.load(Ordering::SeqCst));
                bytes_v.push(BYTES.load(Ordering::SeqCst));
                notifs_v.push(notificaciones.load(Ordering::SeqCst));
            }

            let t_med = mediana_u128(tiempos);
            let clones_med = mediana_usize(clones_v);
            let allocs_med = mediana_usize(allocs_v);
            let bytes_med = mediana_usize(bytes_v);
            let notifs_med = mediana_usize(notifs_v);

            println!(
                "R03-SONDA SEL estado={estado} n={n} tipo={tipo} t_med_ns={t_med} clones={clones_med} allocs={allocs_med} bytes={bytes_med} notifs={notifs_med}"
            );

            let esperadas = if cambia { n } else { 0 };
            assert_eq!(
                notifs_med, esperadas,
                "notificaciones de selectores: solo cuando cambia lo proyectado"
            );

            drop(handles);
            drop(salidas);
        }
    }
}

#[test]
#[ignore = "sonda R03: ejecutar con --ignored --test-threads=1"]
fn r03_selector_cost() {
    medir(
        "p",
        Small {
            bits: [0; 4],
            aux: 0,
            tag: 0,
        },
        &SMALL_CLONES,
    );
    medir(
        "g",
        Large {
            bits: [0; 4],
            aux: 0,
            tag: 0,
            big: vec![7u64; 100_000],
            text: String::from("estado grande"),
        },
        &LARGE_CLONES,
    );
}
