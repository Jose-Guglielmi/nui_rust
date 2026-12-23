//! Jerarquía de prueba de 014-B3.2: un scope raíz, tres hijos y dos nietos por hijo, cada
//! uno con tareas, suscripción, listener, nodo, persistencia, limpiezas y capturas cuyo
//! `Drop` se observa. Solo usa la API pública. Datos sintéticos.

#![allow(dead_code)]

use std::any::Any;
use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use engine::ListenerId;
use engine::state::{
    Admission, ExecutorInstallError, PersistCodec, PersistHandle, PoolConfig, Resource,
    SessionHandle, Signal, Store, TaskHandle, TaskOptions, default_executor,
    install_default_executor, persist, persistence,
};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::nav::Navigator;
use ui::scope::Scope;

pub const TOPE: Duration = Duration::from_secs(10);
pub const SCOPES: [&str; 10] = ["raiz", "A", "A1", "A2", "B", "B1", "B2", "C", "C1", "C2"];
const PADRE: [usize; 10] = [0, 0, 1, 1, 0, 4, 4, 0, 7, 7];
pub const LIMPIEZAS: usize = 3;

/// Orden contractual de las limpiezas: hijos antes que padres y, en cada scope, la última
/// registrada primero.
pub fn orden_esperado() -> Vec<String> {
    ["A1", "A2", "A", "B1", "B2", "B", "C1", "C2", "C", "raiz"]
        .iter()
        .flat_map(|scope| (0..LIMPIEZAS).rev().map(move |n| format!("{scope}.{n}")))
        .collect()
}

#[derive(Default)]
pub struct Compuerta(Mutex<bool>, Condvar);

impl Compuerta {
    pub fn abrir(&self) {
        *self.0.lock().unwrap() = true;
        self.1.notify_all();
    }

    pub fn pasar(&self) {
        let abierta = self.0.lock().unwrap();
        let _ = self
            .1
            .wait_timeout_while(abierta, TOPE, |abierta| !*abierta);
    }
}

/// Espera activa acotada a una condición que cumple otro hilo.
#[track_caller]
pub fn hasta(mensaje: &str, mut listo: impl FnMut() -> bool) {
    let limite = Instant::now() + TOPE;
    while !listo() {
        assert!(Instant::now() < limite, "{mensaje}");
        std::thread::yield_now();
    }
}

#[track_caller]
pub fn admitida(admision: Admission) -> TaskHandle {
    match admision {
        Admission::Accepted(tarea) | Admission::Replaced(tarea) => tarea,
        Admission::Rejected(motivo) => panic!("rechazada: {motivo:?}"),
    }
}

const POOL: PoolConfig = PoolConfig {
    workers: 4,
    queue_capacity: 16_384,
    legacy_threads: 0,
};

/// Turno para usar el pool del proceso y una sesión nueva en él.
pub struct Turno {
    pub sesion: SessionHandle,
    _turno: MutexGuard<'static, ()>,
}

pub fn turno() -> Turno {
    static TURNO: Mutex<()> = Mutex::new(());
    let turno = TURNO.lock().unwrap_or_else(PoisonError::into_inner);
    match install_default_executor(POOL) {
        Ok(()) | Err(ExecutorInstallError::AlreadyInstalled) => {}
        Err(otro) => panic!("sin pool: {otro:?}"),
    }
    Turno {
        sesion: default_executor().unwrap().open_session(),
        _turno: turno,
    }
}

/// Captura cuyo `Drop` se cuenta y, si se pide, falla.
pub struct Testigo(Arc<AtomicUsize>, Option<&'static str>);

impl Testigo {
    pub fn nuevo(vivos: &Arc<AtomicUsize>, falla: Option<&'static str>) -> Self {
        vivos.fetch_add(1, SeqCst);
        Self(Arc::clone(vivos), falla)
    }
}

impl Drop for Testigo {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
        if let Some(mensaje) = self.1.filter(|_| !std::thread::panicking()) {
            panic!("{mensaje}");
        }
    }
}

/// Dónde falla el código de la aplicación.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Falla {
    /// La limpieza `n` (orden de registro) de un scope.
    Limpieza(&'static str, usize),
    /// Pide una navegación y falla.
    Navega(&'static str),
    /// Registra otra limpieza, que es la que falla.
    RegistraOtra(&'static str),
    /// Vuelve a desmontar su propio scope y falla.
    DesmontaOtraVez(&'static str),
    /// Destructores de lo que capturó cada recurso.
    AlSoltarNodo(&'static str),
    AlSoltarListener(&'static str),
    AlSoltarSuscripcion(&'static str),
    AlSoltarCaptura(&'static str),
}

/// Lo que quedó sin liberar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Restos {
    pub tareas: usize,
    pub scopes: usize,
    pub limpiezas: usize,
    pub listeners: usize,
    pub nodos: usize,
    pub suscripciones: usize,
    pub persistencias: usize,
    pub capturas: usize,
}

impl Restos {
    pub fn total(&self) -> usize {
        self.tareas
            + self.scopes
            + self.limpiezas
            + self.listeners
            + self.nodos
            + self.suscripciones
            + self.persistencias
            + self.capturas
    }
}

type Carga = Resource<u32, String>;

pub struct Jerarquia {
    pub tree: WidgetTree,
    pub scopes: Vec<Scope>,
    pub nodos: Vec<WidgetId>,
    pub listeners: Vec<ListenerId>,
    pub tareas: Vec<(TaskHandle, Carga)>,
    pub senal: Signal<u32>,
    pub persistencias: Vec<Store<u32>>,
    /// Lo que escribió cada persistencia, por scope.
    pub guardado: Arc<Mutex<Vec<(usize, u32)>>>,
    /// Limpiezas que corrieron, en orden.
    pub orden: Rc<RefCell<Vec<String>>>,
    pub capturas: Arc<AtomicUsize>,
    /// Persistencias que el motor todavía retiene.
    pub conectadas: Arc<AtomicUsize>,
    pub nav: Navigator,
    /// Avisos de `set_on_remove`.
    pub retirados: Rc<RefCell<usize>>,
    compuerta: Arc<Compuerta>,
}

impl Jerarquia {
    pub fn nueva(sesion: &SessionHandle, fallas: &[Falla]) -> Self {
        let mut tree = WidgetTree::new();
        let lienzo = tree.create_widget(None, Style::default(), Paint::None);
        let retirados = Rc::new(RefCell::new(0));
        let cuenta = Rc::clone(&retirados);
        tree.set_on_remove(Some(Box::new(move |_, _| *cuenta.borrow_mut() += 1)));
        let mut mundo = Self {
            tree,
            scopes: Vec::new(),
            nodos: Vec::new(),
            listeners: Vec::new(),
            tareas: Vec::new(),
            senal: Signal::new(0),
            persistencias: Vec::new(),
            guardado: Arc::default(),
            orden: Rc::default(),
            capturas: Arc::default(),
            conectadas: Arc::default(),
            nav: Navigator::new(),
            retirados,
            compuerta: Arc::default(),
        };
        for (n, nombre) in SCOPES.iter().enumerate() {
            let scope = if n == 0 {
                let raiz = Scope::new();
                raiz.bind(&mundo.tree).unwrap();
                raiz
            } else {
                mundo.scopes[PADRE[n]].child()
            };
            mundo.equipar(n, nombre, &scope, lienzo, sesion, fallas);
            mundo.scopes.push(scope);
        }
        mundo
    }

    fn equipar(
        &mut self,
        n: usize,
        nombre: &'static str,
        scope: &Scope,
        lienzo: WidgetId,
        sesion: &SessionHandle,
        fallas: &[Falla],
    ) {
        let falla = |esta: Falla| fallas.contains(&esta).then_some("falla pedida");
        // Una tarea en ejecución o en cola y otra que la espera en el mismo recurso.
        let carga = Carga::new();
        for valor in 0..2 {
            let compuerta = Arc::clone(&self.compuerta);
            let tarea =
                admitida(
                    carga.load_cancellable_in(sesion, TaskOptions::default(), move |_| {
                        compuerta.pasar();
                        Ok(valor)
                    }),
                );
            assert!(scope.own_task(tarea.clone()));
            self.tareas.push((tarea, carga.clone()));
        }
        let testigo = Testigo::nuevo(&self.capturas, falla(Falla::AlSoltarSuscripcion(nombre)));
        scope.own_subscription(self.senal.subscribe(move |_| {
            let _ = &testigo;
        }));
        // El listener vive en un nodo ajeno: solo lo quita el scope.
        let testigo = Testigo::nuevo(&self.capturas, falla(Falla::AlSoltarListener(nombre)));
        let listener = self.tree.add_click_listener(
            lienzo,
            Box::new(move |_, _| {
                let _ = &testigo;
            }),
        );
        self.listeners.push(scope.own_listener(listener));
        // El nodo tiene un hijo, que también debe irse.
        let nodo = self
            .tree
            .create_widget(Some(lienzo), Style::default(), Paint::None);
        for (padre, falla) in [(nodo, None), (nodo, falla(Falla::AlSoltarNodo(nombre)))] {
            let hijo = self
                .tree
                .create_widget(Some(padre), Style::default(), Paint::None);
            let testigo = Testigo::nuevo(&self.capturas, falla);
            self.tree.set_on_click(
                hijo,
                Box::new(move |_, _| {
                    let _ = &testigo;
                }),
            );
        }
        self.nodos.push(scope.own_in(&self.tree, nodo).unwrap());

        let store = Store::new(0_u32);
        let guardado = Arc::clone(&self.guardado);
        let conectada = Testigo::nuevo(&self.conectadas, None);
        let handle: PersistHandle = persist(
            &store,
            PersistCodec {
                load: Box::new(|| None),
                save: Box::new(move |valor| {
                    let _ = &conectada;
                    guardado.lock().unwrap().push((n, *valor));
                }),
            },
        );
        scope.own_persist(handle);
        store.dispatch(|valor| *valor = 100 + n as u32);
        self.persistencias.push(store);

        for i in 0..LIMPIEZAS {
            let testigo = Testigo::nuevo(
                &self.capturas,
                falla(Falla::AlSoltarCaptura(nombre)).filter(|_| i == 1),
            );
            let orden = Rc::clone(&self.orden);
            let rompe = falla(Falla::Limpieza(nombre, i));
            let especial = |esta| (i == 1).then(|| falla(esta)).flatten().is_some();
            let navega = especial(Falla::Navega(nombre)).then(|| self.nav.clone());
            let otra = especial(Falla::RegistraOtra(nombre)).then(|| scope.clone());
            let repite = especial(Falla::DesmontaOtraVez(nombre)).then(|| scope.clone());
            scope.on_cleanup(move || {
                let testigo = testigo;
                orden.borrow_mut().push(format!("{nombre}.{i}"));
                if let Some(nav) = navega {
                    nav.push("destino");
                    panic!("falla pedida");
                }
                if let Some(scope) = otra {
                    scope.on_cleanup(|| panic!("falla pedida"));
                }
                if let Some(mut scope) = repite {
                    assert_eq!(scope.try_dismount(&mut WidgetTree::new()), Ok(()));
                    panic!("falla pedida");
                }
                if let Some(mensaje) = rompe {
                    panic!("{mensaje}");
                }
                drop(testigo);
            });
        }
    }

    /// Desmonta la raíz. Devuelve el pánico que haya salido.
    pub fn desmontar(&mut self) -> Option<Box<dyn Any + Send>> {
        let (raiz, tree) = (&mut self.scopes[0], &mut self.tree);
        catch_unwind(AssertUnwindSafe(|| raiz.dismount(tree))).err()
    }

    pub fn restos(&self) -> Restos {
        let _ = persistence::flush_with_timeout(TOPE);
        Restos {
            tareas: (self.tareas.iter())
                .filter(|(tarea, _)| tarea.outcome().is_none())
                .count(),
            scopes: self.scopes.iter().filter(|s| !s.disposed()).count(),
            limpiezas: SCOPES.len() * LIMPIEZAS - self.orden.borrow().len(),
            listeners: (self.listeners.iter())
                .filter(|l| self.tree.has_listener(**l))
                .count(),
            nodos: self.tree.len() - 1,
            suscripciones: self.senal.subscriber_count(),
            persistencias: self.conectadas.load(SeqCst),
            capturas: self.capturas.load(SeqCst),
        }
    }

    /// Suelta las tareas y cuenta las que publicaron.
    pub fn publicaron(&self) -> usize {
        self.compuerta.abrir();
        hasta("terminan", || {
            self.tareas.iter().all(|(t, _)| t.is_finished())
        });
        (self.tareas.chunks(2))
            .filter(|par| par[0].1.value().is_some())
            .count()
    }
}

impl Drop for Jerarquia {
    fn drop(&mut self) {
        self.compuerta.abrir();
        if std::thread::panicking() {
            return;
        }
        hasta("terminan", || {
            self.tareas.iter().all(|(t, _)| t.is_finished())
        });
        for scope in &mut self.scopes {
            let tree = &mut self.tree;
            let _ = catch_unwind(AssertUnwindSafe(|| scope.dismount(tree)));
        }
    }
}
