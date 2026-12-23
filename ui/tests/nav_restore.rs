//! 013-E: la pila del `Navigator` vuelve sola desde los bytes del registro.
//!
//! Usa `App`, `Navigator` y `RestorationRegistry` reales sin ventana. Nada pasa
//! de una generación a otra salvo un `Vec<u8>`, y ninguna prueba reconstruye la
//! pila a mano. Corre igual en debug y en release. Valores sintéticos.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};

use engine::EngineConfig;
use engine::config::FrameInfo;
use engine::state::{Signal, StateRuntime, WeakSignal, drain_ui};
use engine::tree::{WidgetId, WidgetTree};
use ui::UiContext;
use ui::app::App;
use ui::nav::Navigator;
use ui::restore::{self, Config, Limits, LoadError, RestorationRegistry, Snapshot, StableKey};

const SECRETO: &str = "QA_SECRET_013E_token_ÑÁ🔑";

static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn contains(bytes: &[u8], text: &str) -> bool {
    bytes
        .windows(text.len())
        .any(|part| part == text.as_bytes())
}

/// Versión del formato: `1` solo valores, `2` con pila.
fn version(bytes: &[u8]) -> u8 {
    bytes[3]
}

// ------------------------------------------------------------------ sonda

/// Cuenta su destrucción.
struct Testigo(Rc<Cell<isize>>);

impl Testigo {
    fn new(vivos: &Rc<Cell<isize>>) -> Self {
        vivos.set(vivos.get() + 1);
        Self(Rc::clone(vivos))
    }
}

impl Drop for Testigo {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

/// Una página montada.
#[derive(Clone)]
struct Pagina {
    ruta: &'static str,
    params: String,
    nota: Signal<i32>,
    texto: Signal<String>,
    viva: Rc<Cell<bool>>,
}

/// Efectos simulados de montar una página.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Efectos {
    http: usize,
    suscripciones: usize,
    consultas: usize,
    temporizadores: usize,
    listeners: usize,
    imagenes: usize,
}

#[derive(Default)]
struct Registro {
    paginas: Vec<Pagina>,
    montajes: BTreeMap<&'static str, usize>,
    limpiezas: BTreeMap<&'static str, usize>,
    efectos: Efectos,
    vivos: Rc<Cell<isize>>,
    senales: Vec<WeakSignal<i32>>,
}

type Log = Rc<RefCell<Registro>>;

/// Ruta que registra dos valores y simula efectos de negocio.
fn pagina(log: &Log, ruta: &'static str) -> impl Fn(&mut UiContext<'_>, String) + 'static {
    let log = log.clone();
    move |ui, params| {
        let (nota, texto) = (Signal::new(0), Signal::new(String::new()));
        restore::value(ui, "nota", &nota);
        restore::value(ui, "texto", &texto);
        let viva = Rc::new(Cell::new(true));
        let mut registro = log.borrow_mut();
        *registro.montajes.entry(ruta).or_default() += 1;
        let (temporizador, listener) =
            (Testigo::new(&registro.vivos), Testigo::new(&registro.vivos));
        let efectos = &mut registro.efectos;
        efectos.http += 1;
        efectos.consultas += 1;
        efectos.imagenes += 1;
        ui.scope().own_subscription(nota.subscribe(|_| {}));
        efectos.suscripciones += 1;
        // Temporizador y listener: recursos que la limpieza suelta.
        efectos.temporizadores += 1;
        efectos.listeners += 1;
        registro.senales.push(nota.downgrade());
        let (log2, viva2, propia) = (log.clone(), viva.clone(), nota.clone());
        ui.scope().on_cleanup(move || {
            viva2.set(false);
            let mut log = log2.borrow_mut();
            *log.limpiezas.entry(ruta).or_default() += 1;
            // La prueba no retiene las señales de una página cerrada.
            log.paginas.retain(|p| !Rc::ptr_eq(&p.viva, &viva2));
            drop(log);
            drop((temporizador, listener, propia));
        });
        registro.paginas.push(Pagina {
            ruta,
            params,
            nota,
            texto,
            viva,
        });
        drop(registro);
        let _ = ui.text(ruta).mount();
    }
}

fn numero(params: &str) -> Option<String> {
    params.parse::<u32>().ok().map(|n| n.to_string())
}

const RUTAS: &[&str] = &[
    "inicio",
    "clientes",
    "pedidos",
    "detalle",
    "editar",
    "historial",
    "configuracion",
    "privada",
    "p",
];

type Ajuste = Box<dyn FnOnce(&Navigator, &RestorationRegistry)>;

struct Opciones {
    rutas: Vec<&'static str>,
    dueno: &'static str,
    inicial: Option<&'static str>,
    limites: Limits,
    ajuste: Option<Ajuste>,
    /// Política por omisión de `detalle`, `editar` y `p`.
    autorizar: bool,
}

impl Default for Opciones {
    fn default() -> Self {
        Self {
            rutas: RUTAS.to_vec(),
            dueno: "cuenta-17",
            inicial: Some("inicio"),
            limites: Limits::default(),
            ajuste: None,
            autorizar: true,
        }
    }
}

impl Opciones {
    fn sin(mut self, rutas: &[&str]) -> Self {
        self.rutas.retain(|ruta| !rutas.contains(ruta));
        self
    }

    fn con(mut self, ajuste: impl FnOnce(&Navigator, &RestorationRegistry) + 'static) -> Self {
        self.ajuste = Some(Box::new(ajuste));
        self
    }
}

fn config(dueno: &str) -> Config {
    Config::new("pedidos").version("1.0.0").owner(dueno)
}

struct Gen {
    config: EngineConfig,
    tree: WidgetTree,
    nav: Navigator,
    registry: RestorationRegistry,
    log: Log,
    carga: Option<Result<(), LoadError>>,
}

impl Gen {
    fn abrir(bytes: Option<&[u8]>, opciones: Opciones) -> Self {
        let gen_ = Self::montar(bytes, opciones);
        let mut gen_ = gen_;
        gen_.frame();
        gen_
    }

    /// Hasta `build_ui`, sin ningún frame: lo que se pintaría primero.
    fn montar(bytes: Option<&[u8]>, opciones: Opciones) -> Self {
        let (nav, log) = (Navigator::new(), Log::default());
        for ruta in &opciones.rutas {
            nav.route(*ruta, pagina(&log, ruta));
        }
        if opciones.autorizar {
            for ruta in ["detalle", "editar", "p"] {
                nav.restore_with(ruta, numero);
            }
        }
        nav.no_restore("privada");
        let registry = RestorationRegistry::new(config(opciones.dueno).limits(opciones.limites));
        if let Some(ajuste) = opciones.ajuste {
            ajuste(&nav, &registry);
        }
        if let Some(inicial) = opciones.inicial {
            nav.start(inicial);
        }
        let carga = bytes.map(|bytes| registry.load_bytes(bytes));
        let app = App::new("Pedidos")
            .navigator(nav.clone())
            .restoration(registry.clone());
        let mut config = ui::app::config(app);
        let mut tree = WidgetTree::new();
        config.build_ui.take().unwrap()(&mut tree);
        Self {
            config,
            tree,
            nav,
            registry,
            log,
            carga,
        }
    }

    fn frame(&mut self) -> bool {
        let otro = self.config.on_frame.as_mut().unwrap()(&mut self.tree, FrameInfo::default());
        let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
        otro
    }

    fn ir(&mut self, ruta: &str, params: &str) {
        self.nav.push_with(ruta, params);
        self.frame();
    }

    fn atras(&mut self) -> bool {
        let hecho = self.nav.pop();
        self.frame();
        hecho
    }

    fn guardar(&self) -> Vec<u8> {
        self.registry.save_bytes().unwrap()
    }

    /// Guarda y destruye la app entera.
    fn terminar(self) -> Vec<u8> {
        let bytes = self.guardar();
        self.cerrar();
        bytes
    }

    fn cerrar(self) {
        let Self { config, tree, .. } = self;
        drop((config, tree));
        let _ = drain_ui(&StateRuntime::new(), &mut WidgetTree::new());
    }

    fn pila(&self) -> Vec<String> {
        self.nav.stack().get()
    }

    fn visible(&self) -> Pagina {
        let log = self.log.borrow();
        let vivas = log.paginas.iter().filter(|p| p.viva.get());
        let mut vivas = vivas;
        vivas.next_back().expect("hay una página montada").clone()
    }

    fn montajes(&self, ruta: &str) -> usize {
        self.log.borrow().montajes.get(ruta).copied().unwrap_or(0)
    }

    fn total_montajes(&self) -> usize {
        self.log.borrow().montajes.values().sum()
    }

    fn efectos(&self) -> Efectos {
        self.log.borrow().efectos
    }

    /// Recorrido base: Inicio → Pedidos → Detalle 154 → Editar 154, con valores
    /// distintos en cada página.
    fn recorrido(&mut self) {
        self.nav.push("pedidos");
        self.nav.push_with("detalle", "154");
        self.nav.push_with("editar", "154");
        self.frame();
        self.rellenar();
    }

    fn rellenar(&self) {
        let paginas = self.log.borrow().paginas.clone();
        for (n, pagina) in paginas.iter().enumerate() {
            pagina.nota.set(n as i32 + 1);
            pagina.texto.set(format!("{}-{n}", pagina.ruta));
        }
    }

    fn comprobar(&self, ruta: &str, params: &str, n: i32) {
        let pagina = self.visible();
        assert_eq!((pagina.ruta, pagina.params.as_str()), (ruta, params));
        assert_eq!(pagina.nota.get(), n, "nota de {ruta}");
        assert_eq!(
            pagina.texto.get(),
            format!("{ruta}-{}", n - 1),
            "texto de {ruta}"
        );
    }
}

fn base() -> (Vec<u8>, Vec<u64>) {
    let mut a = Gen::abrir(None, Opciones::default());
    a.recorrido();
    let instancias = a.nav.page_instances();
    (a.terminar(), instancias)
}

// -------------------------------------------------------- pila y BACK

#[test]
fn la_pila_vuelve_sola_y_back_la_recorre() {
    let _lock = lock();
    let (bytes, instancias) = base();
    assert_eq!(version(&bytes), b'2');
    let mut b = Gen::abrir(Some(&bytes), Opciones::default());
    assert_eq!(b.pila(), ["inicio", "pedidos", "detalle", "editar"]);
    assert_eq!(b.nav.current().as_deref(), Some("editar"));
    assert_eq!(b.nav.page_instances(), instancias, "identidades originales");
    assert_eq!(b.total_montajes(), 1, "solo la visible");
    b.comprobar("editar", "154", 4);
    for (ruta, params, n) in [("detalle", "154", 3), ("pedidos", "", 2), ("inicio", "", 1)] {
        assert!(b.atras());
        b.comprobar(ruta, params, n);
    }
    assert!(!b.atras(), "en la raíz BACK sale de la app");
    assert_eq!(b.total_montajes(), 4, "cada página una sola vez");
    assert_eq!(b.registry.stats().pending, 0);
    b.cerrar();
}

#[test]
fn la_primera_pantalla_pintada_ya_es_la_restaurada() {
    let _lock = lock();
    let (bytes, instancias) = base();
    // Sin ningún frame: `on_frame` corre después de pintar.
    let b = Gen::montar(Some(&bytes), Opciones::default());
    assert_eq!(b.nav.mounted_instances(), [instancias[3]]);
    assert_eq!(
        b.montajes("inicio"),
        0,
        "la inicial no se monta para descartarla"
    );
    b.comprobar("editar", "154", 4);
    assert!(b.registry.is_restoring(), "todavía no se pintó");
    let mut b = b;
    b.frame();
    assert!(!b.registry.is_restoring());
    b.cerrar();
}

#[test]
fn push_y_otra_instancia_de_la_misma_ruta() {
    let _lock = lock();
    let (bytes, instancias) = base();
    let mut b = Gen::abrir(Some(&bytes), Opciones::default());
    b.ir("detalle", "200");
    let nuevas = b.nav.page_instances();
    assert!(
        nuevas[4] > *instancias.iter().max().unwrap(),
        "no repite instancia"
    );
    let nueva = b.visible();
    assert_eq!((nueva.params.as_str(), nueva.nota.get()), ("200", 0));
    assert!(b.atras());
    b.comprobar("editar", "154", 4);
    assert!(b.atras());
    b.comprobar("detalle", "154", 3);
    assert_eq!(b.montajes("detalle"), 2);
    b.cerrar();
}

#[test]
fn replace_sobre_la_pila_restaurada() {
    let _lock = lock();
    let (bytes, _) = base();
    let mut b = Gen::abrir(Some(&bytes), Opciones::default());
    b.nav.replace("historial");
    b.frame();
    assert_eq!(b.pila(), ["inicio", "pedidos", "detalle", "historial"]);
    assert_eq!(b.log.borrow().limpiezas.get("editar"), Some(&1));
    assert!(b.atras());
    b.comprobar("detalle", "154", 3);
    let bytes = b.terminar();
    let c = Gen::abrir(Some(&bytes), Opciones::default());
    assert_eq!(c.pila(), ["inicio", "pedidos", "detalle"]);
    c.cerrar();
}

#[test]
fn cerrar_sin_volver_atras_no_ejecuta_las_pendientes() {
    let _lock = lock();
    let (bytes, _) = base();
    let b = Gen::abrir(Some(&bytes), Opciones::default());
    let log = Rc::clone(&b.log);
    let registry = b.registry.clone();
    b.cerrar();
    let log = log.borrow();
    assert_eq!(log.montajes.values().sum::<usize>(), 1);
    assert_eq!(log.limpiezas.values().sum::<usize>(), 1, "solo la montada");
    assert_eq!(log.vivos.get(), 0, "recursos liberados");
    assert!(log.senales.iter().all(|s| s.upgrade().is_none()));
    assert!(registry.capture().is_none(), "registro cerrado");
}

#[test]
fn la_misma_ruta_tres_veces_conserva_cada_estado() {
    let _lock = lock();
    let mut a = Gen::abrir(None, Opciones::default());
    for id in ["7", "7", "8"] {
        a.nav.push_with("detalle", id);
    }
    a.frame();
    a.rellenar();
    let bytes = a.terminar();
    let mut b = Gen::abrir(Some(&bytes), Opciones::default());
    assert_eq!(b.pila(), ["inicio", "detalle", "detalle", "detalle"]);
    for (params, n) in [("8", 4), ("7", 3), ("7", 2)] {
        b.comprobar("detalle", params, n);
        assert!(b.atras());
    }
    b.comprobar("inicio", "", 1);
    b.cerrar();
}

#[test]
fn varias_operaciones_en_un_frame_solo_montan_el_destino() {
    let _lock = lock();
    let (bytes, _) = base();
    let mut b = Gen::abrir(Some(&bytes), Opciones::default());
    b.nav.push("historial");
    assert!(b.nav.pop());
    assert!(b.nav.pop());
    assert!(b.nav.pop());
    b.frame();
    assert_eq!(b.pila(), ["inicio", "pedidos"]);
    b.comprobar("pedidos", "", 2);
    assert_eq!(b.montajes("detalle"), 0, "nunca se vio: nunca se montó");
    assert_eq!(b.montajes("historial"), 1);
    // Lo de la página cerrada sin montarse se descarta.
    let bytes = b.terminar();
    assert!(!contains(&bytes, "detalle-2"));
    assert!(contains(&bytes, "pedidos-1"));
}

#[test]
fn navegar_desde_el_montaje_de_una_pagina_que_vuelve() {
    let _lock = lock();
    let (bytes, _) = base();
    let veces = Rc::new(Cell::new(0));
    let cuenta = Rc::clone(&veces);
    let opciones = Opciones::default().sin(&["detalle"]).con(move |nav, _| {
        let (nav2, log) = (nav.clone(), Log::default());
        let interior = pagina(&log, "detalle");
        nav.route("detalle", move |ui, params| {
            interior(ui, params);
            // Solo la primera vez: abre otra encima, la cierra y la reemplaza.
            if cuenta.replace(cuenta.get() + 1) == 0 {
                nav2.push("historial");
                nav2.pop();
                nav2.replace("configuracion");
            }
        });
    });
    let mut b = Gen::abrir(Some(&bytes), opciones);
    assert!(b.atras());
    assert_eq!(veces.get(), 1);
    assert_eq!(b.pila(), ["inicio", "pedidos", "configuracion"]);
    assert_eq!(b.montajes("historial"), 1);
    assert!(b.atras());
    b.comprobar("pedidos", "", 2);
    b.cerrar();
}

// ------------------------------------------------------ rutas y parámetros

#[test]
fn una_ruta_eliminada_conserva_el_prefijo_valido() {
    let _lock = lock();
    let (bytes, _) = base();
    let b = Gen::abrir(Some(&bytes), Opciones::default().sin(&["detalle"]));
    assert_eq!(b.pila(), ["inicio", "pedidos"]);
    b.comprobar("pedidos", "", 2);
    let stats = b.registry.stats();
    assert_eq!((stats.pages_restored, stats.pages_unknown), (2, 2));
    assert_eq!(b.montajes("editar"), 0, "lo de encima tampoco vuelve");
    assert_eq!(stats.pending, 2, "solo lo de inicio espera");
    let bytes = b.terminar();
    assert!(!contains(&bytes, "editar-3") && !contains(&bytes, "detalle-2"));
}

#[test]
fn sin_la_primera_ruta_la_app_empieza_en_la_inicial() {
    let _lock = lock();
    let (bytes, _) = base();
    let opciones = Opciones {
        inicial: Some("clientes"),
        ..Opciones::default().sin(&["inicio"])
    };
    let b = Gen::abrir(Some(&bytes), opciones);
    assert_eq!(b.pila(), ["clientes"]);
    assert_eq!(b.registry.stats().pages_unknown, 4);
    assert_eq!(b.registry.stats().pending, 0);
    b.cerrar();
    // Sin ruta inicial válida queda la raíz vacía, como sin restauración.
    let opciones = Opciones {
        inicial: None,
        ..Opciones::default().sin(&["inicio"])
    };
    let c = Gen::abrir(Some(&bytes), opciones);
    assert_eq!(c.nav.current(), None);
    c.cerrar();
}

#[test]
fn los_parametros_sin_autorizar_no_se_guardan() {
    let _lock = lock();
    let opciones = || Opciones {
        autorizar: false,
        ..Opciones::default()
    };
    let mut a = Gen::abrir(None, opciones());
    a.recorrido();
    let bytes = a.terminar();
    assert!(!contains(&bytes, "154"), "ni la ruta ni sus valores");
    assert!(!contains(&bytes, "detalle-2") && !contains(&bytes, "editar-3"));
    let b = Gen::abrir(Some(&bytes), opciones());
    assert_eq!(b.pila(), ["inicio", "pedidos"]);
    assert!(b.log.borrow().paginas.iter().all(|p| p.ruta != "detalle"));
    assert!(b.registry.stats().pages_restored == 2);
    b.cerrar();
}

#[test]
fn un_parametro_o_una_ruta_privada_nunca_llegan_a_los_bytes() {
    let _lock = lock();
    let mut a = Gen::abrir(None, Opciones::default());
    a.nav.push("pedidos");
    a.nav.push("privada");
    a.nav.push_with("detalle", "154");
    a.frame();
    a.visible().texto.set(SECRETO.into());
    let mut b = Gen::abrir(None, Opciones::default());
    b.nav.push_with("detalle", SECRETO);
    b.frame();
    for (gen_, pila) in [(a, ["inicio", "pedidos"].as_slice()), (b, &["inicio"])] {
        let bytes = gen_.terminar();
        assert!(!contains(&bytes, SECRETO) && !contains(&bytes, "QA_SECRET"));
        assert!(!contains(&bytes, "privada"));
        let c = Gen::abrir(Some(&bytes), Opciones::default());
        assert_eq!(c.pila(), pila);
        assert_eq!(c.montajes("privada") + c.montajes("detalle"), 0);
        c.cerrar();
    }
}

#[test]
fn la_app_valida_lo_que_lee_y_puede_transformarlo() {
    let _lock = lock();
    // Otra versión de la app aceptaba cualquier texto, y otra lo recorta.
    let todo = Opciones::default().con(|nav, _| {
        nav.restore_with("detalle", |p| Some(p.to_owned()));
        nav.restore_with("editar", |p| p.split('?').next().map(str::to_owned));
    });
    let mut a = Gen::abrir(None, todo);
    a.nav.push_with("editar", format!("154?token={SECRETO}"));
    a.nav.push_with("detalle", "abc");
    a.frame();
    assert_eq!(a.visible().params, "abc");
    let bytes = a.terminar();
    assert!(!contains(&bytes, SECRETO), "lo recortado no viaja");
    let mut b = Gen::abrir(Some(&bytes), Opciones::default());
    assert_eq!(b.pila(), ["inicio", "editar"], "«abc» no es un número");
    assert_eq!(b.registry.stats().pages_denied, 1);
    assert_eq!(b.visible().params, "154", "recibe lo validado");
    assert!(b.atras());
    let log = b.log.borrow();
    assert!(
        log.paginas
            .iter()
            .all(|p| p.ruta != "detalle" && !p.params.contains('?'))
    );
    drop(log);
    b.cerrar();
}

#[test]
fn una_ruta_que_dejo_de_autorizarse_no_vuelve() {
    let _lock = lock();
    let sesion = Rc::new(Cell::new(true));
    let opciones = |sesion: &Rc<Cell<bool>>| {
        let sesion = Rc::clone(sesion);
        Opciones::default().con(move |nav, _| {
            nav.restore_with("historial", move |p| sesion.get().then(|| p.to_owned()));
        })
    };
    let mut a = Gen::abrir(None, opciones(&sesion));
    a.nav.push("pedidos");
    a.nav.push("historial");
    a.frame();
    let bytes = a.terminar();
    sesion.set(false);
    let b = Gen::abrir(Some(&bytes), opciones(&sesion));
    assert_eq!(b.pila(), ["inicio", "pedidos"]);
    assert_eq!(b.montajes("historial"), 0);
    b.cerrar();
}

// ------------------------------------------------------------ sesiones

#[test]
fn otro_dueno_no_recupera_nada() {
    let _lock = lock();
    let (bytes, _) = base();
    let b = Gen::abrir(
        Some(&bytes),
        Opciones {
            dueno: "cuenta-18",
            ..Opciones::default()
        },
    );
    assert_eq!(b.carga, Some(Err(LoadError::OtherOwner)));
    assert_eq!(b.pila(), ["inicio"]);
    assert_eq!(b.total_montajes(), 1);
    assert_eq!(b.visible().nota.get(), 0);
    b.cerrar();
    // Anónimo con anónimo sí.
    let anonimo = || Opciones {
        dueno: "",
        ..Opciones::default()
    };
    let mut a = Gen::abrir(None, anonimo());
    a.recorrido();
    let bytes = a.terminar();
    let c = Gen::abrir(Some(&bytes), anonimo());
    assert_eq!(c.pila().len(), 4);
    c.cerrar();
}

#[test]
fn un_dueno_conocido_despues_de_montar() {
    let _lock = lock();
    let (bytes, _) = base();
    let pendiente = || Opciones {
        dueno: "",
        ..Opciones::default()
    };
    let mut b = Gen::abrir(None, pendiente());
    b.registry.change_owner("cuenta-17");
    b.registry.load_bytes(&bytes).unwrap();
    b.frame();
    assert_eq!(b.pila(), ["inicio", "pedidos", "detalle", "editar"]);
    b.comprobar("editar", "154", 4);
    assert_eq!(b.log.borrow().limpiezas.get("inicio"), Some(&1));
    b.cerrar();
    // Lo que se navegó con el dueño anterior, como la pantalla de acceso, no
    // impide recuperar la sesión del nuevo.
    let mut c = Gen::abrir(None, pendiente());
    c.ir("clientes", "");
    c.registry.change_owner("cuenta-17");
    c.registry.load_bytes(&bytes).unwrap();
    c.frame();
    assert_eq!(c.pila().len(), 4);
    c.cerrar();
    // Con el mismo dueño, si el usuario ya navegó, manda lo que hizo.
    let mut d = Gen::abrir(None, Opciones::default());
    d.ir("clientes", "");
    d.registry.load_bytes(&bytes).unwrap();
    d.frame();
    assert_eq!(d.pila(), ["inicio", "clientes"]);
    assert_eq!(
        d.registry.stats().pending,
        0,
        "lo de la pila guardada no espera"
    );
    d.cerrar();
}

#[test]
fn cambiar_de_dueno_durante_la_carga_o_antes_de_montar() {
    let _lock = lock();
    let (bytes, _) = base();
    // La regla de una ruta cambia de cuenta mientras se valida la pila.
    let b = Gen::abrir(
        Some(&bytes),
        Opciones::default().con(|nav, registry| {
            let registry = registry.clone();
            nav.restore_with("detalle", move |p| {
                registry.change_owner("cuenta-18");
                numero(p)
            });
        }),
    );
    assert_eq!(b.pila(), ["inicio"]);
    assert_eq!(b.total_montajes(), 1);
    assert_eq!(b.visible().nota.get(), 0);
    b.cerrar();
    // Entre la carga y el montaje.
    let registry = RestorationRegistry::new(config("cuenta-17"));
    registry.load_bytes(&bytes).unwrap();
    registry.change_owner("cuenta-18");
    let (nav, log) = (Navigator::new(), Log::default());
    for ruta in RUTAS {
        nav.route(*ruta, pagina(&log, ruta));
    }
    nav.start("inicio");
    let mut config = ui::app::config(App::new("P").navigator(nav.clone()).restoration(registry));
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    config.on_frame.as_mut().unwrap()(&mut tree, FrameInfo::default());
    assert_eq!(nav.stack().get(), ["inicio"]);
    assert_eq!(log.borrow().montajes.values().sum::<usize>(), 1);
    drop((config, tree));
}

#[test]
fn cambiar_de_dueno_con_paginas_pendientes_no_las_ejecuta() {
    let _lock = lock();
    let (bytes, _) = base();
    let mut b = Gen::abrir(Some(&bytes), Opciones::default());
    b.registry.change_owner("cuenta-18");
    assert!(!b.atras(), "las pendientes de la otra cuenta ya no están");
    assert_eq!(b.pila(), ["editar"]);
    assert_eq!(b.total_montajes(), 1);
    // Lo montado sigue a la vista, pero no se guarda para la cuenta nueva.
    let bytes = b.guardar();
    assert_eq!(version(&bytes), b'1');
    assert!(!contains(&bytes, "154") && !contains(&bytes, "editar"));
    b.nav.replace("inicio");
    b.frame();
    assert_eq!(version(&b.guardar()), b'2');
    b.cerrar();
}

#[test]
fn cerrar_sesion_no_deja_nada_de_la_cuenta_anterior() {
    let _lock = lock();
    let mut a = Gen::abrir(None, Opciones::default());
    a.recorrido();
    a.registry.change_owner("");
    let bytes = a.terminar();
    assert_eq!(version(&bytes), b'1');
    let decoded = Snapshot::decode(&bytes, &Limits::default()).unwrap();
    assert!(decoded.is_empty());
}

// ------------------------------------------------------------ efectos

#[test]
fn diez_paginas_montan_una_y_cada_back_monta_otra() {
    let _lock = lock();
    let mut a = Gen::abrir(None, Opciones::default());
    for n in 1..10 {
        a.nav.push_with("p", n.to_string());
    }
    a.frame();
    a.rellenar();
    let bytes = a.terminar();
    let mut b = Gen::abrir(Some(&bytes), Opciones::default());
    let una = Efectos {
        http: 1,
        suscripciones: 1,
        consultas: 1,
        temporizadores: 1,
        listeners: 1,
        imagenes: 1,
    };
    assert_eq!(b.efectos(), una);
    assert_eq!(b.registry.stats().pages_restored, 10);
    assert_eq!(b.nav.mounted_instances().len(), 1, "nueve pendientes");
    for vuelta in 1..10 {
        assert!(b.atras());
        assert_eq!(b.total_montajes(), 1 + vuelta);
        assert_eq!(b.efectos().http, 1 + vuelta);
        assert_eq!(b.visible().nota.get(), 10 - vuelta as i32);
    }
    b.cerrar();
}

// ------------------------------------------------------------ valores

#[derive(Clone, PartialEq)]
struct Producto {
    id: u32,
    uuid: String,
}

thread_local! {
    static FILAS: RefCell<Vec<Signal<i32>>> = const { RefCell::new(Vec::new()) };
    static CAMPOS: RefCell<Vec<(String, Signal<String>)>> = const { RefCell::new(Vec::new()) };
}

#[ui::component]
fn Fila(ui: &mut UiContext<'_>) -> WidgetId {
    let cantidad = Signal::new(0);
    restore::value(ui, "cantidad", &cantidad);
    FILAS.with(|filas| filas.borrow_mut().push(cantidad.clone()));
    ui.scope().on_cleanup(move || drop(cantidad));
    ui::view!(ui => Text { key: "fila", text: "Fila" })
}

#[ui::component]
fn Formulario(ui: &mut UiContext<'_>, nombre: String) -> WidgetId {
    let campo = Signal::new(String::new());
    restore::value(ui, "campo", &campo);
    CAMPOS.with(|campos| campos.borrow_mut().push((nombre, campo.clone())));
    ui.scope().on_cleanup(move || drop(campo));
    ui::view!(ui => Text { key: "form", text: "Formulario" })
}

/// Valores de la página `clientes`, por nombre.
type Valores = Rc<
    RefCell<
        Option<(
            Signal<usize>,
            Signal<Option<u32>>,
            Signal<String>,
            Signal<String>,
        )>,
    >,
>;

fn clientes(valores: &Valores, compartida: &Signal<i32>) -> Opciones {
    let (valores, compartida) = (Rc::clone(valores), compartida.clone());
    Opciones::default().sin(&["clientes"]).con(move |nav, _| {
        nav.route("clientes", move |ui, _| {
            let (pestana, opcional) = (Signal::new(0_usize), Signal::new(None::<u32>));
            let (filtro, clave) = (Signal::new(String::new()), Signal::new(String::new()));
            clave.mark_sensitive();
            restore::value(ui, "pestaña", &pestana);
            restore::value(ui, "opcional", &opcional);
            restore::value(ui, "filtro", &filtro);
            restore::value(ui, "clave", &clave);
            restore::value(ui, "compartida", &compartida);
            *valores.borrow_mut() = Some((pestana, opcional, filtro, clave));
            let ids = Signal::new(
                (0..3)
                    .map(|id| Producto {
                        id,
                        uuid: format!("uuid-{id}"),
                    })
                    .collect::<Vec<_>>(),
            );
            let otros = ids.clone();
            let _ = ui::view!(ui => Column {
                key: "clientes",
                Formulario { key: "a", nombre: "a" }
                Formulario { key: "b", nombre: "b" }
                for p in ids, key = p.id { Fila { key: "fila" } }
                for p in otros, key = StableKey::new(p.uuid.as_str()) { Fila { key: "fila" } }
            });
        });
    })
}

#[test]
fn una_pagina_pendiente_recupera_todo_lo_suyo_al_volver() {
    let _lock = lock();
    let (valores, compartida) = (Valores::default(), Signal::new(0));
    FILAS.with(|f| f.borrow_mut().clear());
    CAMPOS.with(|c| c.borrow_mut().clear());
    let mut a = Gen::abrir(None, clientes(&valores, &compartida));
    a.ir("clientes", "");
    {
        let guard = valores.borrow();
        let (pestana, opcional, filtro, clave) = guard.as_ref().unwrap();
        pestana.set(2);
        opcional.set(Some(7));
        filtro.set("abiertos".into());
        clave.set(SECRETO.into());
    }
    compartida.set(9);
    FILAS.with(|f| {
        (f.borrow().iter().enumerate()).for_each(|(n, s)| {
            s.set(10 + n as i32);
        })
    });
    CAMPOS.with(|c| {
        (c.borrow().iter()).for_each(|(n, s)| {
            s.set(format!("campo {n}"));
        })
    });
    a.ir("detalle", "5");
    let mut bytes = a.terminar();
    assert!(!contains(&bytes, SECRETO));
    // Doce procesos sin volver a la página: más que `MAX_CARRIES`.
    for _ in 0..12 {
        let b = Gen::abrir(Some(&bytes), clientes(&valores, &compartida));
        assert_eq!(b.pila(), ["inicio", "clientes", "detalle"]);
        bytes = b.terminar();
    }
    FILAS.with(|f| f.borrow_mut().clear());
    CAMPOS.with(|c| c.borrow_mut().clear());
    compartida.set(0);
    let mut c = Gen::abrir(Some(&bytes), clientes(&valores, &compartida));
    assert!(valores.borrow().is_none() || FILAS.with(|f| f.borrow().is_empty()));
    assert!(c.atras());
    let guard = valores.borrow();
    let (pestana, opcional, filtro, clave) = guard.as_ref().unwrap();
    assert_eq!((pestana.get(), opcional.get()), (2, Some(7)));
    assert_eq!(filtro.get(), "abiertos");
    assert_eq!(clave.get(), "", "lo sensible nunca vuelve");
    assert_eq!(
        compartida.get(),
        9,
        "la compartida es de la página que la registra"
    );
    let filas: Vec<i32> = FILAS.with(|f| f.borrow().iter().map(Signal::get).collect());
    assert_eq!(filas, [10, 11, 12, 13, 14, 15]);
    let campos: Vec<String> = CAMPOS.with(|c| c.borrow().iter().map(|(_, s)| s.get()).collect());
    assert_eq!(campos, ["campo a", "campo b"]);
    drop(guard);
    c.cerrar();
}

// ------------------------------------------------------------ límites

fn pila_de(paginas: usize, limites: Limits) -> (Vec<u8>, RestorationRegistry) {
    let opciones = || Opciones {
        limites,
        ..Opciones::default()
    };
    let mut a = Gen::abrir(None, opciones());
    for n in 1..paginas {
        a.nav.push_with("p", n.to_string());
    }
    a.frame();
    a.rellenar();
    let registry = a.registry.clone();
    (a.terminar(), registry)
}

#[test]
fn una_diez_cincuenta_y_cien_paginas() {
    let _lock = lock();
    for paginas in [1, 10, 50, 100] {
        let (bytes, registry) = pila_de(paginas, Limits::default());
        assert_eq!(registry.stats().pages_saved, paginas);
        let b = Gen::abrir(Some(&bytes), Opciones::default());
        assert_eq!(b.pila().len(), paginas);
        assert_eq!(b.total_montajes(), 1);
        assert_eq!(b.visible().nota.get(), paginas as i32);
        b.cerrar();
    }
}

#[test]
fn lo_que_no_cabe_corta_la_pila_y_sus_valores() {
    let _lock = lock();
    // Más páginas que el límite: el principio, sin los valores del resto.
    let (bytes, registry) = pila_de(101, Limits::default());
    assert_eq!(
        (registry.stats().pages_saved, registry.stats().pages_omitted),
        (100, 1)
    );
    assert!(contains(&bytes, "p-99") && !contains(&bytes, "p-100"));
    let b = Gen::abrir(Some(&bytes), Opciones::default());
    assert_eq!(b.pila().len(), 100);
    b.cerrar();
    // Parámetros mayores que su límite.
    let (_, registry) = pila_de(20, Limits::default().params(1));
    assert_eq!(registry.stats().pages_saved, 10, "«10» ya no cabe");
    // Presupuesto de navegación agotado.
    let (_, registry) = pila_de(20, Limits::default().navigation(64));
    let guardadas = registry.stats().pages_saved;
    assert!((1..20).contains(&guardadas));
    // Los valores no le quitan sitio a la pila.
    let (bytes, registry) = pila_de(10, Limits::default().total(300));
    assert_eq!(registry.stats().pages_saved, 10);
    assert!(registry.stats().omitted > 0);
    assert!(bytes.len() <= 300);
    let b = Gen::abrir(
        Some(&bytes),
        Opciones {
            limites: Limits::default().total(300),
            ..Opciones::default()
        },
    );
    assert_eq!(b.pila().len(), 10);
    b.cerrar();
}

#[test]
fn la_misma_pila_produce_los_mismos_bytes() {
    let _lock = lock();
    let (bytes, _) = base();
    let b = Gen::abrir(Some(&bytes), Opciones::default());
    let (uno, dos) = (b.guardar(), b.guardar());
    assert_eq!(uno, dos);
    assert_eq!(uno, bytes, "una página pendiente se guarda tal como vino");
    b.cerrar();
}

// ------------------------------------------------------- ciclo de vida

#[test]
fn capturar_con_navegacion_en_cola_o_en_transicion() {
    let _lock = lock();
    let mut a = Gen::abrir(
        None,
        Opciones::default().con(|nav, _| {
            nav.transition(200.0);
        }),
    );
    a.nav.push("pedidos");
    let en_cola = a.guardar();
    a.frame();
    let en_transicion = a.guardar();
    a.cerrar();
    let b = Gen::abrir(Some(&en_cola), Opciones::default());
    assert_eq!(b.pila(), ["inicio"], "lo que no se aplicó no se guarda");
    b.cerrar();
    let c = Gen::abrir(Some(&en_transicion), Opciones::default());
    assert_eq!(c.pila(), ["inicio", "pedidos"]);
    c.cerrar();
}

#[test]
fn una_captura_desde_el_montaje_o_una_limpieza_ve_la_pila_confirmada() {
    let _lock = lock();
    let (bytes, _) = base();
    let vistos: Rc<RefCell<Vec<Vec<u8>>>> = Rc::default();
    let salida = Rc::clone(&vistos);
    let opciones = Opciones::default()
        .sin(&["editar"])
        .con(move |nav, registry| {
            let registry = registry.clone();
            nav.route("editar", move |ui, _| {
                salida.borrow_mut().push(registry.save_bytes().unwrap());
                let (registry, salida) = (registry.clone(), Rc::clone(&salida));
                ui.scope().on_cleanup(move || {
                    salida.borrow_mut().push(registry.save_bytes().unwrap());
                });
            });
        });
    let mut b = Gen::abrir(Some(&bytes), opciones);
    assert!(b.atras());
    let vistos = vistos.borrow();
    for bytes in vistos.iter() {
        let decoded = Snapshot::decode(bytes, &Limits::default()).unwrap();
        assert_eq!(decoded.pages(), 4);
    }
    drop(vistos);
    b.cerrar();
}

#[test]
fn un_panic_al_restaurar_se_puede_detectar() {
    let _lock = lock();
    let (bytes, _) = base();
    let roto = Rc::new(Cell::new(true));
    let registry: Rc<RefCell<Option<RestorationRegistry>>> = Rc::default();
    let opciones = |roto: &Rc<Cell<bool>>| {
        let (roto, salida) = (Rc::clone(roto), Rc::clone(&registry));
        Opciones::default().sin(&["editar"]).con(move |nav, r| {
            *salida.borrow_mut() = Some(r.clone());
            nav.route("editar", move |_, _| {
                assert!(!roto.get(), "fallo sintético")
            });
        })
    };
    let o = opciones(&roto);
    let fallo = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        Gen::montar(Some(&bytes), o)
    }));
    assert!(fallo.is_err());
    let registry = registry.borrow_mut().take().unwrap();
    assert!(registry.is_restoring(), "nunca llegó a la pantalla");
    assert!(registry.capture().is_none(), "la generación se cerró");
    // Quien guarda los bytes ve la marca y arranca limpio.
    let limpia = Gen::abrir(None, opciones(&roto));
    assert_eq!(limpia.pila(), ["inicio"]);
    limpia.cerrar();
    roto.set(false);
    let arreglada = Gen::abrir(Some(&bytes), opciones(&roto));
    assert_eq!(arreglada.pila().len(), 4);
    assert!(!arreglada.registry.is_restoring());
    arreglada.cerrar();
}

#[test]
fn una_navegacion_pedida_tras_montar_va_encima_de_la_restaurada() {
    let _lock = lock();
    let (bytes, _) = base();
    let mut b = Gen::montar(Some(&bytes), Opciones::default());
    // Como un intent que llega antes del primer frame.
    b.nav.push_with("detalle", "200");
    b.frame();
    assert_eq!(
        b.pila(),
        ["inicio", "pedidos", "detalle", "editar", "detalle"]
    );
    assert_eq!(b.visible().params, "200");
    assert!(b.atras());
    b.comprobar("editar", "154", 4);
    assert_eq!(b.montajes("editar"), 1);
    b.cerrar();
}

#[test]
fn sin_navegador_la_pila_se_descarta_con_sus_valores() {
    let _lock = lock();
    let (bytes, _) = base();
    let registry = RestorationRegistry::new(config("cuenta-17"));
    registry.load_bytes(&bytes).unwrap();
    let app = App::new("P").restoration(registry.clone()).root(|_| {});
    let mut config = ui::app::config(app);
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    assert_eq!(registry.stats().pending, 0);
    assert_eq!(version(&registry.save_bytes().unwrap()), b'1');
    drop((config, tree));
}

#[test]
fn una_captura_sin_pila_sigue_sirviendo() {
    let _lock = lock();
    // Bytes como los de 013-D: valores de una página, sin pila. Una prueba que
    // lleva la pila a mano los produce igual.
    let (nav, log) = (Navigator::new(), Log::default());
    nav.route("inicio", pagina(&log, "inicio"));
    nav.restore_pages(vec![("inicio".into(), String::new(), 77)]);
    let registry = RestorationRegistry::new(config("cuenta-17"));
    let app = App::new("P")
        .navigator(nav.clone())
        .restoration(registry.clone());
    let mut config = ui::app::config(app);
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    config.on_frame.as_mut().unwrap()(&mut tree, FrameInfo::default());
    log.borrow().paginas[0].nota.set(3);
    let bytes = registry.save_bytes().unwrap();
    assert_eq!(version(&bytes), b'1');
    drop((config, tree, nav, log));
    // La app arranca en su inicial; el valor de una página que no está en la
    // pila no vuelve ni sigue viajando.
    let b = Gen::abrir(Some(&bytes), Opciones::default());
    assert_eq!(b.carga, Some(Ok(())));
    assert_eq!(
        (b.pila(), b.visible().nota.get()),
        (vec!["inicio".to_string()], 0)
    );
    let bytes = b.terminar();
    assert_eq!(version(&bytes), b'2');
    let decoded = Snapshot::decode(&bytes, &Limits::default()).unwrap();
    assert_eq!((decoded.pages(), decoded.len()), (1, 2));
}

#[test]
fn sin_restauracion_nada_cambia() {
    let _lock = lock();
    let (nav, log) = (Navigator::new(), Log::default());
    for ruta in RUTAS {
        nav.route(*ruta, pagina(&log, ruta));
    }
    nav.start("inicio");
    nav.push("pedidos");
    let mut config = ui::app::config(App::new("P").navigator(nav.clone()));
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    assert_eq!(
        log.borrow().montajes.values().sum::<usize>(),
        0,
        "en el primer frame"
    );
    config.on_frame.as_mut().unwrap()(&mut tree, FrameInfo::default());
    assert_eq!(
        nav.mounted_instances().len(),
        2,
        "como siempre, todas montadas"
    );
    drop((config, tree));
}

// ------------------------------------------------------- generaciones

fn generaciones(vueltas: usize, restaurar: bool) {
    let mut bytes: Option<Vec<u8>> = None;
    let mut sondas = Vec::new();
    for vuelta in 0..vueltas {
        let mut g = Gen::abrir(bytes.as_deref().filter(|_| restaurar), Opciones::default());
        if g.pila().len() == 1 {
            g.recorrido();
        }
        // Cambio de cuenta cada 10 vueltas: nada de la anterior vuelve.
        if vuelta % 10 == 9 {
            g.registry.change_owner("cuenta-18");
            g.registry.change_owner("cuenta-17");
        }
        if vuelta % 3 == 0 && g.nav.pop() {
            g.frame();
            g.ir("detalle", "154");
        }
        sondas.push(Rc::clone(&g.log));
        bytes = Some(g.terminar());
    }
    for log in sondas {
        let log = log.borrow();
        assert_eq!(log.vivos.get(), 0);
        assert!(log.senales.iter().all(|s| s.upgrade().is_none()));
        let (montajes, limpiezas): (usize, usize) =
            (log.montajes.values().sum(), log.limpiezas.values().sum());
        assert_eq!(montajes, limpiezas, "cada montaje con su limpieza");
    }
}

#[test]
fn cien_generaciones_con_y_sin_restauracion() {
    let _lock = lock();
    generaciones(100, true);
    generaciones(100, false);
}

#[test]
fn mil_generaciones_con_restauracion() {
    let _lock = lock();
    generaciones(1000, true);
}

/// `NRS2` escrito por `scripts/nrs2.py` de 013-E a partir de la
/// especificación, sin el código Rust. Corre en los dos perfiles.
const VECTOR: &str = "4e52533282000000c112e75900000770656469646f7305312e302e30096375656e74612d31370406696e6963696f65000770656469646f73660007646574616c6c656703313534066564697461726803313534040005703a313031046e6f7461090002040132046e6f746109000404013305746578746f0e0009646574616c6c652d32040134046e6f7461090008";

#[test]
fn un_vector_escrito_fuera_del_motor_se_restaura() {
    let _lock = lock();
    let bytes: Vec<u8> = (0..VECTOR.len() / 2)
        .map(|at| u8::from_str_radix(&VECTOR[2 * at..2 * at + 2], 16).unwrap())
        .collect();
    let mut b = Gen::abrir(Some(&bytes), Opciones::default());
    assert_eq!(b.carga, Some(Ok(())));
    assert_eq!(b.nav.page_instances(), [101, 102, 103, 104]);
    assert_eq!(b.visible().nota.get(), 4);
    assert!(b.atras());
    assert_eq!(b.visible().texto.get(), "detalle-2");
    b.nav.push("historial");
    b.frame();
    assert!(b.nav.page_instances()[3] > 104);
    b.cerrar();
}
