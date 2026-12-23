//! 014-B1.1: cerrar sesión con navegación. Ninguna página de la cuenta que sale
//! queda abierta, vuelve con BACK, se restaura ni se vuelve a construir.
//!
//! App real sin ventana: `App`, `Navigator`, `Scope`, `RestorationRegistry`,
//! `Resource`, tareas y persistencia. Los datos globales sobreviven al cambio de
//! cuenta, el peor caso. Cuentas y valores sintéticos. Corre igual en debug y en
//! release, salvo `desarrollo`, que depende de `nui dev`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use engine::EngineConfig;
use engine::config::{FrameInfo, ImeEvent};
use engine::keyboard::{EngineKey, KeyInfo, KeyModifiers};
use engine::semantics::project_semantics;
use engine::state::binding::bind_with_fn;
use engine::state::executor::test_support::pool_serial_guard;
use engine::state::persistence::{file_codec, flush_with_timeout, persist_fallible_with_options};
use engine::state::{
    Admission, CancelReason, Computed, ExecutorInstallError, Interrupted, PersistHandle,
    PersistOptions, PoolConfig, Resource, ResourceState, SessionHandle, Signal, StateRuntime,
    Store, TaskHandle, TaskOptions, TaskOutcome, default_executor, drain_ui,
    install_default_executor,
};
use engine::taffy::Display;
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::app::App;
use ui::nav::Navigator;
use ui::restore::{self, Config, Limits, LoadError, RestorationRegistry, Snapshot};
use ui::scope::PersistOnDismount;
use ui::{Scope, UiContext};

const A: &str = "QA_ACCOUNT_A";
const B: &str = "QA_ACCOUNT_B";
/// El dueño también viaja en los bytes: la marca sola no distingue un valor.
const BORRADOR_DE_A: &str = "QA_ACCOUNT_A borrador";
const TOPE: Duration = Duration::from_secs(10);
const PRIVADAS: [&str; 6] = [
    "inicio",
    "clientes",
    "cliente",
    "pedidos",
    "configuracion",
    "token",
];

/// El drenaje de señales, el pool y el archivo de `nui dev` son del proceso.
static SERIE: Mutex<()> = Mutex::new(());

fn hasta(que: &str, mut condicion: impl FnMut() -> bool) {
    let limite = Instant::now() + TOPE;
    while !condicion() {
        assert!(Instant::now() < limite, "no ocurrió: {que}");
        std::thread::yield_now();
    }
}

// --------------------------------------------------------------------- app

struct Montada {
    ruta: &'static str,
    cuenta: String,
    scope: Scope,
    borrador: Signal<String>,
    editor: WidgetId,
}

type Gancho = Box<dyn FnOnce(&Datos)>;

/// Estado global de la app y registro de lo que pasó.
struct Datos {
    nav: Navigator,
    registro: RestorationRegistry,
    sesion: RefCell<Option<SessionHandle>>,
    /// Cuenta con sesión abierta; vacío en Login.
    cuenta: Signal<String>,
    clientes: Resource<String, String>,
    pedidos: Resource<String, String>,
    ultimo_borrador: Signal<String>,
    montadas: RefCell<Vec<Montada>>,
    eventos: RefCell<Vec<String>>,
    al_montar: RefCell<HashMap<&'static str, Gancho>>,
    al_limpiar: RefCell<HashMap<&'static str, Gancho>>,
    al_blur: RefCell<HashMap<&'static str, Gancho>>,
}

impl Datos {
    /// El procedimiento recomendado. Sin árbol: sirve desde cualquier callback.
    fn cerrar_sesion(&self) {
        if let Some(sesion) = self.sesion.borrow_mut().take() {
            let _ = sesion.close(Duration::ZERO);
        }
        self.registro.change_owner("");
        assert!(self.nav.reset_to("login"));
    }

    /// Lo que hace la ruta `login`: ya no queda ninguna página.
    fn limpiar(&self) {
        self.clientes.reset();
        self.pedidos.reset();
        self.cuenta.set(String::new());
        self.ultimo_borrador.set(String::new());
    }

    fn abrir_sesion(&self, cuenta: &str) {
        let sesion = default_executor().expect("pool").open_session();
        *self.sesion.borrow_mut() = Some(sesion);
        self.cuenta.set(cuenta.into());
    }

    fn entrar(&self, cuenta: &str) {
        self.abrir_sesion(cuenta);
        self.registro.change_owner(cuenta);
        assert!(self.nav.reset_to("inicio"));
    }

    fn nota(&self, evento: String) {
        self.eventos.borrow_mut().push(evento);
    }

    fn gancho(&self, cual: &RefCell<HashMap<&'static str, Gancho>>, ruta: &str) {
        let gancho = cual.borrow_mut().remove(ruta);
        if let Some(gancho) = gancho {
            gancho(self);
        }
    }

    /// Carga que ignora la cancelación hasta que se abre la compuerta.
    fn cargar_lenta(&self, r: &Resource<String, String>) -> (TaskHandle, mpsc::Sender<()>) {
        let (arranco, espera) = mpsc::channel();
        let (abrir, compuerta) = mpsc::channel::<()>();
        let datos = format!("{} tardía", self.cuenta.get());
        let sesion = self.sesion.borrow().clone().expect("sesión abierta");
        let h = admitida(
            r.load_cancellable_in(&sesion, TaskOptions::default(), move |_| {
                let _ = arranco.send(());
                let _ = compuerta.recv();
                Ok(datos)
            }),
        );
        espera.recv_timeout(TOPE).expect("arranca");
        (h, abrir)
    }

    fn cargar(&self, r: &Resource<String, String>) {
        let datos = format!("{} datos", self.cuenta.get());
        let sesion = self.sesion.borrow().clone().expect("sesión abierta");
        let h = admitida(r.load_cancellable_in(&sesion, TaskOptions::default(), |_| Ok(datos)));
        hasta("carga", || h.is_finished());
    }
}

fn admitida(admission: Admission) -> TaskHandle {
    match admission {
        Admission::Accepted(h) | Admission::Replaced(h) => h,
        Admission::Rejected(motivo) => panic!("rechazada: {motivo:?}"),
    }
}

fn pagina(datos: &Rc<Datos>, ruta: &'static str) -> impl Fn(&mut UiContext<'_>, String) + use<> {
    let datos = Rc::downgrade(datos);
    move |ui, params| {
        let d = datos.upgrade().expect("app viva");
        d.nota(format!("monta:{ruta}"));
        let cuenta = d.cuenta.get();
        let _ = ui.text(format!("{cuenta} {ruta} {params}")).mount();
        let borrador = Signal::new(String::new());
        restore::value(ui, "borrador", &borrador);
        let editor = ui.text_field().value("").height(40.0).mount().unwrap().id();
        ui.scope().own_subscription(d.cuenta.subscribe(|_| {}));
        let d2 = datos.clone();
        let _ = ui.tree_mut().add_blur_listener(
            editor,
            Box::new(move |_, _| {
                let Some(d) = d2.upgrade() else { return };
                d.nota(format!("blur:{ruta}"));
                d.gancho(&d.al_blur, ruta);
            }),
        );
        let (d2, texto) = (datos.clone(), borrador.clone());
        ui.scope().on_cleanup(move || {
            let Some(d) = d2.upgrade() else { return };
            d.nota(format!("limpia:{ruta}"));
            // Muchas apps guardan el borrador al salir.
            if !texto.get().is_empty() {
                d.ultimo_borrador.set(texto.get());
            }
            d.gancho(&d.al_limpiar, ruta);
        });
        d.montadas.borrow_mut().push(Montada {
            ruta,
            cuenta,
            scope: ui.scope().clone(),
            borrador,
            editor,
        });
        d.gancho(&d.al_montar, ruta);
    }
}

fn numero(params: &str) -> Option<String> {
    params.parse::<u32>().ok().map(|n| n.to_string())
}

#[derive(Default)]
struct Opciones<'a> {
    /// Vacío: la app arranca en Login.
    cuenta: &'a str,
    bytes: Option<&'a [u8]>,
    /// Corre con todo preparado, antes de montar.
    antes: Option<Gancho>,
}

struct Mundo {
    config: EngineConfig,
    tree: WidgetTree,
    d: Rc<Datos>,
    carga: Option<Result<(), LoadError>>,
    _pool: MutexGuard<'static, ()>,
}

/// App con A dentro, en Inicio.
fn con_a() -> Mundo {
    Mundo::abrir(Opciones {
        cuenta: A,
        ..Opciones::default()
    })
}

impl Mundo {
    fn abrir(opciones: Opciones<'_>) -> Self {
        let pool = SERIE.lock().unwrap_or_else(PoisonError::into_inner);
        Self::abrir_con(pool, opciones)
    }

    /// Termina esta app y abre otra: todo lo que pasa son los bytes.
    fn reabrir(self, opciones: Opciones<'_>) -> Self {
        let Self {
            config,
            tree,
            d,
            _pool,
            ..
        } = self;
        drop((config, tree, d));
        Self::abrir_con(_pool, opciones)
    }

    fn abrir_con(pool: MutexGuard<'static, ()>, opciones: Opciones<'_>) -> Self {
        match install_default_executor(PoolConfig {
            workers: 4,
            queue_capacity: 32,
            legacy_threads: 4,
        }) {
            Ok(()) | Err(ExecutorInstallError::AlreadyInstalled) => {}
            Err(otro) => panic!("pool de pruebas: {otro:?}"),
        }
        let Opciones {
            cuenta,
            bytes,
            antes,
        } = opciones;
        let nav = Navigator::new();
        let registro = RestorationRegistry::new(Config::new("cierre").owner(cuenta));
        let d = Rc::new(Datos {
            nav: nav.clone(),
            registro: registro.clone(),
            sesion: RefCell::new(None),
            cuenta: Signal::new(String::new()),
            clientes: Resource::new(),
            pedidos: Resource::new(),
            ultimo_borrador: Signal::new(String::new()),
            montadas: RefCell::default(),
            eventos: RefCell::default(),
            al_montar: RefCell::default(),
            al_limpiar: RefCell::default(),
            al_blur: RefCell::default(),
        });
        for ruta in PRIVADAS {
            nav.route(ruta, pagina(&d, ruta));
        }
        nav.restore_with("cliente", numero).no_restore("token");
        let debil = Rc::downgrade(&d);
        nav.route("login", move |ui, _| {
            let d = debil.upgrade().expect("app viva");
            d.limpiar();
            d.nota("monta:login".into());
            let d2 = debil.clone();
            ui.scope().on_cleanup(move || {
                if let Some(d) = d2.upgrade() {
                    d.nota("limpia:login".into());
                }
            });
            let _ = ui.text("Entrar").mount();
            d.gancho(&d.al_montar, "login");
        });
        if cuenta.is_empty() {
            nav.start("login");
        } else {
            d.abrir_sesion(cuenta);
            nav.start("inicio");
        }
        let carga = bytes.map(|bytes| registro.load_bytes(bytes));
        if let Some(antes) = antes {
            antes(&d);
        }
        let app = App::new("cierre").navigator(nav).restoration(registro);
        let mut config = ui::app::config(app);
        let mut tree = WidgetTree::new();
        config.build_ui.take().unwrap()(&mut tree);
        let mut mundo = Self {
            config,
            tree,
            d,
            carga,
            _pool: pool,
        };
        mundo.asentar();
        mundo
    }

    fn frame(&mut self) -> bool {
        let otro = self.config.on_frame.as_mut().unwrap()(&mut self.tree, FrameInfo::default());
        self.drenar();
        otro
    }

    fn drenar(&mut self) {
        let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
    }

    fn asentar(&mut self) {
        for _ in 0..50 {
            if !self.frame() {
                return;
            }
        }
        panic!("la app no deja de pedir frames");
    }

    fn ir(&mut self, ruta: &str, params: &str) {
        self.d.nav.push_with(ruta, params);
        self.asentar();
    }

    /// Inicio, Clientes, Cliente 154 con un borrador, Configuración.
    fn recorrido(&mut self) {
        self.ir("clientes", "");
        self.ir("cliente", "154");
        let borrador = format!("{} borrador", self.d.cuenta.get());
        self.con("cliente", |m| m.borrador.set(borrador.clone()));
        self.ir("configuracion", "");
        self.d.eventos.borrow_mut().clear();
    }

    fn con<R>(&self, ruta: &str, f: impl FnOnce(&Montada) -> R) -> R {
        let montadas = self.d.montadas.borrow();
        f(montadas
            .iter()
            .rev()
            .find(|m| m.ruta == ruta)
            .expect("montada"))
    }

    fn enfocar(&mut self, ruta: &str) -> WidgetId {
        let editor = self.con(ruta, |m| m.editor);
        self.tree.set_focus(Some(editor));
        assert_eq!(self.tree.focused(), Some(editor), "precondición");
        editor
    }

    /// BACK del sistema: el mismo camino que en Android.
    fn back(&mut self) -> bool {
        let consumido = self.tree.handle_back_for_test(false, false);
        self.asentar();
        consumido
    }

    fn escape(&mut self) -> bool {
        let raiz = self.tree.root().unwrap();
        let tecla = KeyInfo {
            key: EngineKey::Escape,
            text: None,
            modifiers: KeyModifiers::default(),
        };
        self.tree.invoke_on_key(raiz, &tecla)
    }

    fn pila(&self) -> Vec<String> {
        self.d.nav.stack().get()
    }

    fn eventos(&self) -> Vec<String> {
        self.d.eventos.borrow().clone()
    }

    fn textos(&self) -> String {
        fn recorrer(tree: &WidgetTree, id: WidgetId, out: &mut String) {
            if let Paint::Text { content, .. } = tree.paint(id) {
                out.push_str(content);
                out.push('|');
            }
            for hijo in tree.children(id) {
                recorrer(tree, *hijo, out);
            }
        }
        let mut out = String::new();
        recorrer(&self.tree, self.tree.root().unwrap(), &mut out);
        out
    }

    fn vivos_de(&self, cuenta: &str) -> usize {
        let montadas = self.d.montadas.borrow();
        (montadas.iter())
            .filter(|m| m.cuenta == cuenta && !m.scope.disposed())
            .count()
    }

    fn globales(&self) -> String {
        let d = &self.d;
        format!(
            "{:?} {:?} {} {}",
            d.clientes.snapshot(),
            d.pedidos.snapshot(),
            d.cuenta.get(),
            d.ultimo_borrador.get()
        )
    }

    /// Lo que se exige después de cada cierre: solo Login, y nada de `cuenta` en
    /// ninguna parte, ni siquiera con BACK.
    fn comprobar_login(&mut self, cuenta: &str) {
        self.comprobar_raiz("login", cuenta);
        assert!(!self.back(), "Login es la raíz: BACK sale de la app");
        self.comprobar_raiz("login", cuenta);
    }

    fn comprobar_raiz(&self, raiz: &str, ajena: &str) {
        assert_eq!(self.pila(), [raiz]);
        assert_eq!(self.d.nav.current().as_deref(), Some(raiz));
        assert_eq!(self.d.nav.page_instances().len(), 1);
        assert_eq!(self.d.nav.mounted_instances().len(), 1);
        assert_eq!(self.vivos_de(ajena), 0, "scopes de {ajena}");
        assert!(!self.textos().contains(ajena), "{}", self.textos());
        assert!(!self.globales().contains(ajena), "{}", self.globales());
    }

    fn montajes_privados(&self) -> Vec<String> {
        (self.eventos().into_iter())
            .filter(|e| e.starts_with("monta:") && e != "monta:login")
            .collect()
    }

    fn bytes(&self) -> Vec<u8> {
        self.d.registro.save_bytes().unwrap()
    }
}

fn contiene(bytes: &[u8], texto: &str) -> bool {
    (bytes.windows(texto.len())).any(|parte| parte == texto.as_bytes())
}

// ------------------------------------------------ el problema y el contrato

/// Reproducción: `replace` cambia solo la página visible. Con lo que recomendaba
/// 014-B1, BACK vuelve a las páginas de A incluso con B dentro. Es el contrato
/// de `replace`, que no cambia.
#[test]
fn replace_conserva_las_paginas_de_debajo_y_back_vuelve_a_ellas() {
    let mut m = con_a();
    m.recorrido();
    m.d.nav.replace("login");
    m.asentar();
    assert_eq!(m.pila(), ["inicio", "clientes", "cliente", "login"]);
    assert_eq!(m.vivos_de(A), 3);
    m.d.abrir_sesion(B);
    m.d.registro.change_owner(B);
    m.d.nav.replace("inicio");
    m.asentar();
    assert!(m.back());
    assert_eq!(m.d.nav.current().as_deref(), Some("cliente"));
    assert!(m.textos().contains(A), "B ve la página de A");
}

/// Vaciar con `pop` y reemplazar tampoco sirve: lo que ya estaba en cola se
/// ejecuta y descuadra la cuenta.
#[test]
fn vaciar_con_pop_no_alcanza_si_habia_navegacion_en_cola() {
    let mut m = con_a();
    m.recorrido();
    m.d.nav.push("pedidos");
    while m.d.nav.pop() {}
    m.d.nav.replace("login");
    m.asentar();
    assert_eq!(m.pila(), ["inicio", "login"]);
    assert_eq!(m.montajes_privados(), ["monta:pedidos"]);
}

#[test]
fn reset_to_deja_una_sola_raiz_y_back_no_vuelve() {
    let mut m = con_a();
    m.recorrido();
    m.d.cerrar_sesion();
    assert_eq!(m.d.nav.current().as_deref(), Some("configuracion"));
    m.asentar();
    assert!(m.montajes_privados().is_empty());
    m.comprobar_login(A);
    m.d.entrar(B);
    m.asentar();
    m.comprobar_raiz("inicio", A);
    assert!(!m.back());
    assert!(m.textos().contains(B));
}

/// Primero se cierran todas, de la visible a la raíz; después corre el destino.
#[test]
fn el_destino_se_construye_cuando_ya_no_queda_ninguna_pagina() {
    let mut m = con_a();
    m.recorrido();
    m.d.cerrar_sesion();
    m.asentar();
    assert_eq!(
        m.eventos(),
        [
            "limpia:configuracion",
            "limpia:cliente",
            "limpia:clientes",
            "limpia:inicio",
            "monta:login"
        ]
    );
}

#[test]
fn desde_la_raiz_y_desde_pilas_de_dos_cinco_y_cien() {
    for paginas in [1, 2, 5, 100] {
        let mut m = con_a();
        for n in 1..paginas {
            m.d.nav.push_with("cliente", n.to_string());
        }
        m.asentar();
        assert_eq!(m.vivos_de(A), paginas);
        m.d.eventos.borrow_mut().clear();
        m.d.cerrar_sesion();
        m.frame();
        let eventos = m.eventos();
        let limpias = eventos.iter().filter(|e| e.starts_with("limpia:")).count();
        assert_eq!(limpias, paginas, "cada página se limpia una vez");
        assert_eq!(eventos.len(), paginas + 1, "y solo se construye Login");
        m.comprobar_login(A);
    }
}

#[test]
fn rutas_repetidas_con_los_mismos_parametros() {
    let mut m = con_a();
    for _ in 0..3 {
        m.ir("cliente", "154");
        m.ir("clientes", "");
    }
    let viejas = m.d.nav.page_instances();
    m.d.cerrar_sesion();
    m.asentar();
    m.comprobar_login(A);
    let nueva = m.d.nav.page_instances()[0];
    assert!(!viejas.contains(&nueva), "Login es otra apertura");
}

#[test]
fn rutas_privadas_y_con_parametros_privados() {
    let mut m = con_a();
    m.ir("token", "");
    m.ir("pedidos", "QA_ACCOUNT_A-privado");
    m.ir("cliente", "154");
    m.d.cerrar_sesion();
    m.asentar();
    m.comprobar_login(A);
    assert!(!contiene(&m.bytes(), "privado"));
}

/// Una ruta mal escrita no cierra nada, y quien llama se entera.
#[test]
fn una_ruta_desconocida_no_toca_la_pila_ni_la_cola() {
    let mut m = con_a();
    m.recorrido();
    let editor = m.enfocar("configuracion");
    m.d.nav.push("pedidos");
    assert!(!m.d.nav.reset_to("logni"));
    assert_eq!(m.tree.focused(), Some(editor));
    m.asentar();
    assert_eq!(m.pila().len(), 5, "el push pendiente sigue");
    assert!(
        !m.eventos().iter().any(|e| e.starts_with("limpia:")),
        "{:?}",
        m.eventos()
    );
}

#[test]
fn a_la_misma_ruta_la_reconstruye() {
    let mut m = con_a();
    let antes = m.d.nav.page_instances();
    m.d.eventos.borrow_mut().clear();
    assert!(m.d.nav.reset_to("inicio"));
    m.asentar();
    assert_eq!(m.eventos(), ["limpia:inicio", "monta:inicio"]);
    assert_ne!(m.d.nav.page_instances(), antes);
}

/// `stack()` nunca publica un estado intermedio.
#[test]
fn stack_solo_publica_el_resultado() {
    let mut m = con_a();
    m.recorrido();
    let vistos = Arc::new(Mutex::new(Vec::new()));
    let v = Arc::clone(&vistos);
    let _sub =
        (m.d.nav.stack()).subscribe(move |s: &Vec<String>| v.lock().unwrap().push(s.clone()));
    m.d.cerrar_sesion();
    m.asentar();
    m.drenar();
    assert_eq!(*vistos.lock().unwrap(), [["login"]]);
}

#[test]
fn despues_del_cierre_la_navegacion_es_la_de_siempre() {
    let mut m = con_a();
    m.recorrido();
    m.d.cerrar_sesion();
    m.asentar();
    m.d.entrar(B);
    m.asentar();
    m.ir("clientes", "");
    m.ir("cliente", "7");
    assert_eq!(m.pila(), ["inicio", "clientes", "cliente"]);
    m.d.nav.replace("pedidos");
    m.asentar();
    assert_eq!(m.pila(), ["inicio", "clientes", "pedidos"]);
    assert!(m.back() && m.back());
    assert!(!m.back());
    assert_eq!(m.pila(), ["inicio"]);
}

// ----------------------------------------------------- navegación en cola

#[test]
fn descarta_lo_que_estaba_en_cola() {
    for caso in ["push", "pop", "replace", "todo"] {
        let mut m = con_a();
        m.recorrido();
        let nav = m.d.nav.clone();
        if matches!(caso, "push" | "todo") {
            nav.push("pedidos");
        }
        if matches!(caso, "pop" | "todo") {
            assert!(nav.pop());
        }
        if matches!(caso, "replace" | "todo") {
            nav.replace("pedidos");
        }
        m.d.cerrar_sesion();
        m.asentar();
        assert!(m.montajes_privados().is_empty(), "{caso}");
        m.comprobar_login(A);
    }
}

/// El punto de corte es la apertura de la raíz nueva: hasta entonces no se
/// distingue a la app de una página que se va.
#[test]
fn descarta_lo_pedido_antes_de_abrir_la_raiz_nueva() {
    let mut m = con_a();
    m.recorrido();
    m.d.cerrar_sesion();
    m.d.nav.push("pedidos");
    m.d.nav.push_with("cliente", "9");
    m.d.nav.replace("clientes");
    m.asentar();
    assert!(m.montajes_privados().is_empty());
    m.comprobar_login(A);
}

/// La sesión nueva sí puede abrir más páginas: desde su propia raíz.
#[test]
fn la_ruta_de_destino_puede_seguir_navegando() {
    let mut m = con_a();
    m.recorrido();
    m.d.cerrar_sesion();
    m.d.al_montar.borrow_mut().insert(
        "inicio",
        Box::new(|d| {
            d.nav.push("clientes");
            d.nav.push_with("cliente", "9");
        }),
    );
    m.d.entrar(B);
    m.frame();
    assert_eq!(
        m.pila(),
        ["inicio", "clientes", "cliente"],
        "en el mismo frame"
    );
    assert_eq!(m.vivos_de(A), 0);
    assert_eq!(m.vivos_de(B), 3);
}

#[test]
fn con_varios_seguidos_vale_el_ultimo() {
    let mut m = con_a();
    m.recorrido();
    m.d.cerrar_sesion();
    m.d.cerrar_sesion();
    m.asentar();
    assert_eq!(
        m.eventos().iter().filter(|e| *e == "monta:login").count(),
        1
    );
    m.comprobar_login(A);
    // Una ruta que no existe no anula el que estaba pendiente.
    m.d.entrar(B);
    assert!(!m.d.nav.reset_to("no-existe"));
    m.asentar();
    m.comprobar_raiz("inicio", A);
}

/// Cierre de A y entrada de B en el mismo turno: Login ni se construye.
#[test]
fn b_entra_en_el_mismo_turno() {
    let mut m = con_a();
    m.recorrido();
    m.d.cerrar_sesion();
    m.d.limpiar();
    m.d.entrar(B);
    m.asentar();
    assert_eq!(m.montajes_privados(), ["monta:inicio"]);
    assert_eq!(m.pila(), ["inicio"]);
    assert_eq!(m.vivos_de(A), 0);
    assert!(!m.textos().contains(A) && !m.back());
    // Sin pasar por Login, el borrador que guardó la limpieza de A queda: por
    // eso el estado global se limpia en la ruta de destino.
    assert!(m.d.ultimo_borrador.get().contains(A));
}

/// `while nav.pop() {}` termina aunque haya un cierre pendiente.
#[test]
fn pop_devuelve_false_mientras_espera() {
    let mut m = con_a();
    m.recorrido();
    m.d.cerrar_sesion();
    assert!(!m.d.nav.pop());
    m.asentar();
    m.comprobar_login(A);
}

/// BACK o Escape entre el cierre y el frame: no salen de la app ni vuelven.
#[test]
fn back_y_escape_antes_del_frame_aplican_el_cierre() {
    for tecla in ["back", "escape"] {
        let mut m = con_a();
        m.recorrido();
        m.d.cerrar_sesion();
        let consumido = match tecla {
            "back" => m.tree.handle_back_for_test(false, false),
            _ => m.escape(),
        };
        assert!(consumido, "{tecla}");
        assert_eq!(m.pila(), ["login"], "{tecla}: ya se aplicó");
        m.comprobar_login(A);
    }
}

// --------------------------------------------- pedidos durante el desmontaje

#[test]
fn una_limpieza_no_abre_paginas_con_push_replace_ni_pop() {
    type Pedido = fn(&Navigator);
    let pedidos: [Pedido; 3] = [
        |nav| nav.push_with("cliente", "7"),
        |nav| nav.replace("pedidos"),
        |nav| assert!(!nav.pop()),
    ];
    for pedido in pedidos {
        let mut m = con_a();
        m.recorrido();
        for ruta in ["configuracion", "clientes", "inicio"] {
            let gancho: Gancho = Box::new(move |d| pedido(&d.nav));
            m.d.al_limpiar.borrow_mut().insert(ruta, gancho);
        }
        m.d.cerrar_sesion();
        m.asentar();
        assert!(m.montajes_privados().is_empty());
        m.comprobar_login(A);
    }
}

#[test]
fn la_limpieza_de_un_subscope_tampoco_navega() {
    let mut m = con_a();
    m.recorrido();
    let hijo = m.con("clientes", |p| p.scope.child());
    let nav = m.d.nav.clone();
    hijo.on_cleanup(move || nav.push("pedidos"));
    m.d.cerrar_sesion();
    m.asentar();
    assert!(hijo.disposed());
    m.comprobar_login(A);
}

/// Cierre pedido desde la limpieza de una página que se cierra con BACK.
#[test]
fn cerrar_sesion_desde_on_cleanup() {
    let mut m = con_a();
    m.recorrido();
    let gancho: Gancho = Box::new(Datos::cerrar_sesion);
    m.d.al_limpiar.borrow_mut().insert("configuracion", gancho);
    assert!(m.back());
    assert!(m.montajes_privados().is_empty());
    m.comprobar_login(A);
}

/// El `replace` que se estaba aplicando se pidió antes del cierre: su página no
/// llega a construirse.
#[test]
fn cerrar_sesion_desde_la_limpieza_de_un_replace() {
    let mut m = con_a();
    m.recorrido();
    let gancho: Gancho = Box::new(Datos::cerrar_sesion);
    m.d.al_limpiar.borrow_mut().insert("configuracion", gancho);
    m.d.nav.replace("pedidos");
    m.asentar();
    assert!(m.montajes_privados().is_empty(), "{:?}", m.eventos());
    m.comprobar_login(A);
}

/// Igual con el `blur` que provoca un `push`.
#[test]
fn cerrar_sesion_desde_un_blur() {
    let mut m = con_a();
    m.recorrido();
    m.enfocar("configuracion");
    let gancho: Gancho = Box::new(Datos::cerrar_sesion);
    m.d.al_blur.borrow_mut().insert("configuracion", gancho);
    m.d.nav.push("pedidos");
    m.asentar();
    assert!(m.eventos().contains(&"blur:configuracion".into()));
    assert!(m.montajes_privados().is_empty(), "{:?}", m.eventos());
    m.comprobar_login(A);
}

/// Un `reset_to` pedido por una limpieza cambia el destino del que está en
/// curso: no se construye el primero para tirarlo.
#[test]
fn un_reset_durante_el_desmontaje_cambia_el_destino() {
    let mut m = con_a();
    m.recorrido();
    let gancho: Gancho = Box::new(Datos::cerrar_sesion);
    m.d.al_limpiar.borrow_mut().insert("clientes", gancho);
    assert!(m.d.nav.reset_to("pedidos"));
    m.asentar();
    assert!(m.montajes_privados().is_empty(), "{:?}", m.eventos());
    m.comprobar_login(A);
}

/// Una señal de A que se entrega entre el cierre y el frame.
#[test]
fn un_callback_de_senal_no_reabre_paginas() {
    thread_local!(static NAV: RefCell<Option<Navigator>> = const { RefCell::new(None) });
    let mut m = con_a();
    m.recorrido();
    NAV.with(|n| *n.borrow_mut() = Some(m.d.nav.clone()));
    let (raiz, senal) = (m.tree.root().unwrap(), Signal::new(0));
    let _binding = bind_with_fn(&mut m.tree, raiz, &senal, |_, _, _| {
        NAV.with(|n| n.borrow().as_ref().unwrap().push("pedidos"));
    });
    senal.set(1);
    m.d.cerrar_sesion();
    m.drenar();
    m.asentar();
    NAV.with(|n| n.borrow_mut().take());
    assert!(m.montajes_privados().is_empty());
    m.comprobar_login(A);
}

/// Una raíz que siempre vuelve a empezar no bloquea el hilo de UI.
#[test]
fn reiniciar_sin_fin_no_bloquea_el_frame() {
    let mut m = con_a();
    let veces = Rc::new(Cell::new(0_usize));
    let (cuenta, nav) = (Rc::clone(&veces), Rc::downgrade(&m.d));
    m.d.nav.route("bucle", move |_, _| {
        cuenta.set(cuenta.get() + 1);
        if cuenta.get() < 100 {
            nav.upgrade().unwrap().nav.reset_to("bucle");
        }
    });
    m.d.nav.reset_to("bucle");
    assert!(m.frame(), "pide otro frame");
    assert!(veces.get() < 100, "{}", veces.get());
    m.asentar();
    assert_eq!((veces.get(), m.pila().len()), (100, 1));
}

/// Si una limpieza entra en pánico, las demás páginas se cierran en ese mismo frame y
/// el siguiente abre el destino. Hasta 014-B3.1.1 quedaban dos para el siguiente
/// (ASYNC-028).
#[test]
fn un_panico_en_una_limpieza_no_deja_el_cierre_a_medias() {
    let mut m = con_a();
    m.recorrido();
    let gancho: Gancho = Box::new(|_| panic!("sintético"));
    m.d.al_limpiar.borrow_mut().insert("cliente", gancho);
    m.d.cerrar_sesion();
    let previo = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let fallo = catch_unwind(AssertUnwindSafe(|| m.frame()));
    std::panic::set_hook(previo);
    assert!(fallo.is_err());
    assert_eq!(
        m.vivos_de(A),
        0,
        "una página que falla no detiene a las demás"
    );
    m.asentar();
    assert!(m.montajes_privados().is_empty());
    m.comprobar_login(A);
}

/// Una limpieza que termina la app no deja nada pendiente.
#[test]
fn con_la_app_terminada_no_hace_nada() {
    let mut m = con_a();
    m.recorrido();
    m.d.cerrar_sesion();
    let d = Rc::clone(&m.d);
    drop((m.config, m.tree));
    assert!(!d.nav.reset_to("login"));
    assert_eq!(d.nav.current(), None);
    assert!(d.nav.page_instances().is_empty());
    assert!(!d.eventos.borrow().contains(&"monta:login".to_owned()));
}

// ------------------------------------------------ foco, teclado y transición

#[test]
fn el_editor_enfocado_no_conserva_foco_ni_recibe_texto() {
    let mut m = con_a();
    m.recorrido();
    let editor = m.enfocar("configuracion");
    m.con("configuracion", |p| {
        p.borrador.set(format!("{A} sin guardar"))
    });
    m.d.cerrar_sesion();
    m.asentar();
    assert_eq!(m.tree.focused(), None);
    assert_eq!(m.tree.ime_active(), None);
    assert_eq!(m.tree.ime_composition_owner(), None);
    assert!(!m.tree.contains(editor));
    assert!(!m.tree.dispatch_ime(&ImeEvent::Commit("zz".into())));
    m.comprobar_login(A);
}

/// Un editor ajeno al navegador conserva el foco, como en `push`.
#[test]
fn el_foco_de_fuera_de_las_paginas_no_se_toca() {
    let mut m = con_a();
    m.recorrido();
    let raiz = m.tree.root().unwrap();
    let ajeno = (m.tree).create_widget(Some(raiz), Default::default(), Paint::None);
    m.tree.set_focusable(ajeno, true);
    m.tree.set_focus(Some(ajeno));
    m.d.cerrar_sesion();
    m.asentar();
    assert_eq!(m.tree.focused(), Some(ajeno));
    m.comprobar_login(A);
}

/// Un crossfade pinta la captura de la página anterior: al cerrar sesión no
/// empieza ninguno y el que estuviera en curso se corta.
#[test]
fn durante_una_transicion_no_queda_la_imagen_anterior() {
    let mut m = con_a();
    m.d.nav.transition(200.0);
    m.recorrido();
    assert!(m.tree.active_view_transition().is_some(), "precondición");
    m.d.cerrar_sesion();
    m.asentar();
    assert!(m.tree.active_view_transition().is_none());
    m.comprobar_login(A);
    m.d.entrar(B);
    m.asentar();
    m.ir("clientes", "");
    assert!(
        m.tree.active_view_transition().is_some(),
        "las demás siguen"
    );
}

// ------------------------------------------- scopes, tareas y estado global

/// El motor suelta páginas, suscripciones, widgets y capturas.
#[test]
fn se_libera_todo_lo_de_las_paginas() {
    let mut m = con_a();
    let (widgets, base) = (m.tree.len(), m.d.cuenta.subscriber_count());
    m.recorrido();
    let testigo = Rc::new(());
    for ruta in ["clientes", "cliente"] {
        let testigo = Rc::clone(&testigo);
        m.con(ruta, |p| p.scope.on_cleanup(move || drop(testigo)));
    }
    let borrador = m.con("cliente", |p| p.borrador.downgrade());
    assert_eq!(m.d.cuenta.subscriber_count(), base + 3);
    m.d.cerrar_sesion();
    m.asentar();
    assert_eq!(Rc::strong_count(&testigo), 1);
    assert_eq!(m.d.cuenta.subscriber_count(), 0);
    m.d.montadas.borrow_mut().clear();
    assert!(borrador.upgrade().is_none(), "nadie retiene el borrador");
    m.d.entrar(B);
    m.asentar();
    assert_eq!(
        (m.tree.len(), m.d.cuenta.subscriber_count()),
        (widgets, base)
    );
}

/// Lo que recibe un lector de pantalla también se va, y no quedan entradas de
/// widgets que ya no existen.
#[test]
fn los_textos_accesibles_de_a_desaparecen() {
    let mut m = Mundo::abrir(Opciones::default());
    let accesible = |m: &Mundo| {
        let semantica = m.config.semantics.as_ref().unwrap();
        // El motor lo hace al empezar cada frame.
        let _ = semantica.try_sync_removals(&m.tree);
        semantica.with_store(|s| (format!("{:?}", project_semantics(&m.tree, s)), s.len()))
    };
    let (_, en_login) = accesible(&m);
    m.d.entrar(A);
    m.asentar();
    m.recorrido();
    let (textos, entradas) = accesible(&m);
    assert!(
        textos.contains(A) && entradas > en_login,
        "precondición: {textos}"
    );
    m.d.cerrar_sesion();
    m.asentar();
    let (textos, entradas) = accesible(&m);
    assert!(!textos.contains(A), "{textos}");
    assert_eq!(entradas, en_login);
    m.comprobar_login(A);
}

/// Una capa montada en la raíz de la app se va si su dueño es la página. Si la
/// app la montó por su cuenta, sigue: el navegador no la conoce.
#[test]
fn una_capa_fuera_de_la_pagina_depende_de_su_dueno() {
    let mut m = con_a();
    m.recorrido();
    let raiz = m.tree.root().unwrap();
    let mut capa = || {
        let id = (m.tree).create_widget(Some(raiz), Default::default(), Paint::None);
        assert!(m.tree.contains(id));
        id
    };
    let (de_la_pagina, de_la_app) = (capa(), capa());
    m.con("cliente", |p| {
        p.scope.own_in(&m.tree, de_la_pagina).unwrap();
    });
    m.d.cerrar_sesion();
    m.asentar();
    assert!(!m.tree.contains(de_la_pagina));
    assert!(m.tree.contains(de_la_app), "responsabilidad de la app");
    m.comprobar_login(A);
}

/// La respuesta de A llega con B dentro, aunque su tarea ignore la cancelación.
#[test]
fn una_respuesta_tardia_de_a_no_se_publica() {
    let _pool = pool_serial_guard();
    let mut m = con_a();
    m.recorrido();
    let (h, abrir) = m.d.cargar_lenta(&m.d.pedidos);
    m.con("configuracion", |p| assert!(p.scope.own_task(h.clone())));
    m.d.cerrar_sesion();
    m.asentar();
    m.comprobar_login(A);
    m.d.entrar(B);
    m.asentar();
    assert!(!h.is_finished(), "sigue corriendo: cancelar no interrumpe");
    drop(abrir);
    hasta("termina", || h.is_finished());
    m.asentar();
    assert_eq!(m.d.pedidos.snapshot(), ResourceState::Idle);
    assert!(matches!(
        h.outcome(),
        Some(TaskOutcome::Cancelled(Interrupted::Cancelled(
            CancelReason::Shutdown | CancelReason::ScopeDismounted
        )))
    ));
    m.comprobar_raiz("inicio", A);
}

/// Entre el cierre y el frame, una página de A todavía viva no puede cargar.
#[test]
fn una_pagina_que_se_va_no_puede_volver_a_cargar() {
    let _pool = pool_serial_guard();
    let mut m = con_a();
    m.d.cargar(&m.d.clientes);
    m.recorrido();
    assert!(m.globales().contains(A));
    let sesion = m.d.sesion.borrow().clone().unwrap();
    let rechazos = Rc::new(Cell::new(0));
    for ruta in ["configuracion", "clientes"] {
        let (sesion, rechazos) = (sesion.clone(), Rc::clone(&rechazos));
        let gancho: Gancho = Box::new(move |d| {
            let r =
                (d.clientes).load_cancellable_in(&sesion, TaskOptions::default(), |_| Ok(A.into()));
            assert!(matches!(r, Admission::Rejected(_)));
            rechazos.set(rechazos.get() + 1);
        });
        m.d.al_limpiar.borrow_mut().insert(ruta, gancho);
    }
    m.d.cerrar_sesion();
    m.asentar();
    assert_eq!(rechazos.get(), 2);
    m.comprobar_login(A);
}

/// Una respuesta publicada y todavía sin entregar cuando se cierra la sesión.
#[test]
fn una_respuesta_publicada_sin_entregar_no_llega_a_b() {
    let _pool = pool_serial_guard();
    let mut m = con_a();
    m.recorrido();
    let vistos = Arc::new(Mutex::new(Vec::new()));
    let v = Arc::clone(&vistos);
    let _sub = (m.d.clientes.state()).subscribe(move |s| v.lock().unwrap().push(format!("{s:?}")));
    let texto = {
        let clientes = m.d.clientes.clone();
        Computed::new(move || format!("{:?}", clientes.snapshot()))
    };
    m.d.cargar(&m.d.clientes);
    m.d.cerrar_sesion();
    m.asentar();
    m.comprobar_login(A);
    vistos.lock().unwrap().clear();
    m.d.entrar(B);
    m.asentar();
    assert!(vistos.lock().unwrap().iter().all(|s| !s.contains(A)));
    assert_eq!(texto.get(), "Idle");
}

/// Limpiar en la ruta de destino recoge lo que las limpiezas de A vuelven a
/// escribir; limpiar al pedir el cierre, no.
#[test]
fn el_estado_global_se_limpia_despues_de_las_paginas() {
    let mut m = con_a();
    m.recorrido();
    let durante = Rc::new(RefCell::new(String::new()));
    let copia = Rc::clone(&durante);
    let gancho: Gancho = Box::new(move |d| *copia.borrow_mut() = d.ultimo_borrador.get());
    m.d.al_limpiar.borrow_mut().insert("inicio", gancho);
    m.d.limpiar();
    m.d.cerrar_sesion();
    m.asentar();
    assert!(durante.borrow().contains(A), "la limpieza lo reescribió");
    assert_eq!(m.d.ultimo_borrador.get(), "", "Login lo volvió a limpiar");
    m.comprobar_login(A);
}

// -------------------------------------------------------------- persistencia

struct Carpeta(PathBuf);

impl Carpeta {
    fn nueva() -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("cierre-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for cuenta in [A, B] {
            std::fs::write(dir.join(cuenta), format!("{cuenta} inicial")).unwrap();
        }
        Self(dir)
    }
    /// Un archivo por cuenta. El plazo no vence nunca: solo guarda el cierre.
    fn conectar(&self, store: &Store<String>, cuenta: &str) -> PersistHandle {
        let codec = file_codec(
            self.0.join(cuenta),
            |v: &String| Ok(v.clone().into_bytes()),
            |b| Ok(String::from_utf8_lossy(b).into_owned()),
        );
        let debounce = Duration::from_secs(3600);
        persist_fallible_with_options(store, codec, None, PersistOptions { debounce })
    }
    fn leer(&self, cuenta: &str) -> String {
        assert!(flush_with_timeout(TOPE).is_completed());
        std::fs::read_to_string(self.0.join(cuenta)).unwrap()
    }
}

impl Drop for Carpeta {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Un Store global que persiste una página: se guarda lo de A y solo después se
/// vacía. Vaciarlo antes escribiría el vacío en el archivo de A.
#[test]
fn vaciar_un_store_no_pisa_el_archivo_de_la_cuenta() {
    let carpeta = Carpeta::nueva();
    for (antes, esperado) in [(false, "QA_ACCOUNT_A inicial, editado"), (true, "")] {
        let _ = std::fs::write(carpeta.0.join(A), format!("{A} inicial"));
        let mut m = con_a();
        let ajustes = Store::new(String::new());
        m.recorrido();
        let handle = carpeta.conectar(&ajustes, A);
        m.con("configuracion", |p| p.scope.own_persist(handle));
        ajustes.dispatch(|v| v.push_str(", editado"));
        let global = ajustes.clone();
        let gancho: Gancho = Box::new(move |_| {
            global.dispatch(String::clear);
        });
        m.d.al_montar.borrow_mut().insert("login", gancho);
        if antes {
            ajustes.dispatch(String::clear); // el orden equivocado
        }
        m.d.cerrar_sesion();
        m.asentar();
        assert_eq!(ajustes.get(), "");
        assert_eq!(carpeta.leer(A), esperado, "vaciado antes: {antes}");
        assert_eq!(carpeta.leer(B), format!("{B} inicial"));
    }
}

/// Un Store que no es de ninguna página: `detach_and_save` antes de vaciar.
#[test]
fn un_store_de_la_app_se_desconecta_antes_de_vaciarlo() {
    let carpeta = Carpeta::nueva();
    let mut m = con_a();
    let ajustes = Store::new(String::new());
    let mut handle = carpeta.conectar(&ajustes, A);
    for (sale, entra) in [(A, B), (B, A), (A, B)] {
        assert!(ajustes.get().starts_with(&format!("{sale} inicial")));
        ajustes.dispatch(|v| v.push('+'));
        m.d.cerrar_sesion();
        assert!(handle.detach_and_save());
        ajustes.dispatch(String::clear);
        m.asentar();
        handle = carpeta.conectar(&ajustes, entra);
        m.d.entrar(entra);
        m.asentar();
    }
    handle.detach();
    assert_eq!(carpeta.leer(A), format!("{A} inicial++"));
    assert_eq!(carpeta.leer(B), format!("{B} inicial+"));
}

/// Un borrador con `Discard` no se guarda por el cierre.
#[test]
fn un_borrador_descartable_no_se_guarda_al_cerrar() {
    let carpeta = Carpeta::nueva();
    let mut m = con_a();
    m.recorrido();
    let borrador = Store::new(String::new());
    let handle = carpeta.conectar(&borrador, A);
    m.con("cliente", |p| {
        (p.scope).own_persist_with(handle, PersistOnDismount::Discard);
    });
    borrador.dispatch(|v| v.push_str(" a medias"));
    m.d.cerrar_sesion();
    m.asentar();
    assert_eq!(carpeta.leer(A), format!("{A} inicial"));
}

// ------------------------------------------------------------- restauración

/// Bytes de A con cuatro páginas y un borrador.
fn captura_de_a() -> (Mundo, Vec<u8>) {
    let mut m = con_a();
    m.recorrido();
    let bytes = m.bytes();
    assert!(contiene(&bytes, "configuracion") && contiene(&bytes, BORRADOR_DE_A));
    (m, bytes)
}

fn restaurada() -> (Mundo, Vec<u8>) {
    let (m, bytes) = captura_de_a();
    let m = m.reabrir(Opciones {
        cuenta: A,
        bytes: Some(&bytes),
        antes: None,
    });
    assert_eq!(m.pila().len(), 4, "precondición");
    assert_eq!(m.montajes_privados(), ["monta:configuracion"]);
    m.d.eventos.borrow_mut().clear();
    (m, bytes)
}

/// Las páginas que esperaban se van sin ejecutarse, y sus valores con ellas.
#[test]
fn las_paginas_sin_montar_no_se_construyen() {
    for cambia_dueno in [true, false] {
        let (mut m, _) = restaurada();
        assert!(
            m.d.registro.stats().pending > 0,
            "hay un borrador en espera"
        );
        if cambia_dueno {
            m.d.cerrar_sesion();
        } else {
            assert!(m.d.nav.reset_to("login"));
        }
        m.asentar();
        assert_eq!(m.d.registro.stats().pending, 0);
        assert!(m.montajes_privados().is_empty(), "{:?}", m.eventos());
        m.comprobar_login(A);
    }
}

/// `change_owner` quita las que esperaban y, si no queda ninguna, abre la ruta
/// inicial. Con un cierre en curso, no.
#[test]
fn la_ruta_inicial_no_se_abre_encima_del_destino() {
    let (m, bytes) = captura_de_a();
    let mut m = m.reabrir(Opciones {
        cuenta: A,
        bytes: Some(&bytes),
        antes: None,
    });
    m.d.eventos.borrow_mut().clear();
    // La única montada se cierra desde su limpieza; las demás son de A, y
    // `pop` quita las de un dueño anterior.
    let gancho: Gancho = Box::new(|d| {
        d.cerrar_sesion();
        assert!(!d.nav.pop());
    });
    m.d.al_limpiar.borrow_mut().insert("configuracion", gancho);
    assert!(m.back());
    assert!(m.montajes_privados().is_empty(), "{:?}", m.eventos());
    m.comprobar_login(A);
}

/// Con el mismo dueño las que esperaban siguen en la pila: la de debajo tampoco
/// se monta para taparla enseguida.
#[test]
fn cerrar_desde_una_limpieza_no_monta_la_que_esperaba_debajo() {
    let (mut m, _) = restaurada();
    let gancho: Gancho = Box::new(|d| assert!(d.nav.reset_to("login")));
    m.d.al_limpiar.borrow_mut().insert("configuracion", gancho);
    assert!(m.back());
    assert_eq!(m.eventos(), ["limpia:configuracion", "monta:login"]);
    m.comprobar_login(A);
}

/// Lo mismo si el cierre ocurre mientras se aplica una pila restaurada.
#[test]
fn cerrar_sesion_mientras_se_aplica_una_pila_restaurada() {
    let (m, bytes) = captura_de_a();
    let mut m = m.reabrir(Opciones {
        cuenta: A,
        ..Opciones::default()
    });
    m.d.eventos.borrow_mut().clear();
    m.d.registro.load_bytes(&bytes).unwrap();
    let gancho: Gancho = Box::new(Datos::cerrar_sesion);
    m.d.al_limpiar.borrow_mut().insert("inicio", gancho);
    m.asentar();
    assert_eq!(m.eventos(), ["limpia:inicio", "monta:login"]);
    m.comprobar_login(A);
}

/// Una captura entre el cierre y el frame ya no lleva páginas de A.
#[test]
fn una_captura_antes_del_frame_no_lleva_paginas() {
    // Aunque la app olvide cambiar el dueño.
    let mut m = con_a();
    m.recorrido();
    assert!(m.d.nav.reset_to("login"));
    let bytes = m.bytes();
    let captura = Snapshot::decode(&bytes, &Limits::default()).unwrap();
    assert_eq!(captura.pages(), 0);
    assert!(!contiene(&bytes, BORRADOR_DE_A) && !contiene(&bytes, "cliente"));
    // Una regla nueva vuelve a publicar la pila: tampoco.
    m.d.nav.restore_with("cliente", numero);
    assert!(!contiene(&m.bytes(), "cliente"));
    // Ni desde la limpieza de una página.
    let durante = Rc::new(RefCell::new(Vec::new()));
    let copia = Rc::clone(&durante);
    let gancho: Gancho = Box::new(move |d| *copia.borrow_mut() = d.registro.save_bytes().unwrap());
    m.d.al_limpiar.borrow_mut().insert("clientes", gancho);
    m.asentar();
    assert!(!durante.borrow().is_empty() && !contiene(&durante.borrow(), "inicio"));
    let mut m = m.reabrir(Opciones {
        bytes: Some(&bytes),
        ..Opciones::default()
    });
    assert!(m.montajes_privados().is_empty());
    m.comprobar_login(A);
}

#[test]
fn una_captura_de_a_cargada_por_b_no_construye_nada() {
    let (m, bytes) = captura_de_a();
    let m = m.reabrir(Opciones {
        cuenta: B,
        bytes: Some(&bytes),
        antes: None,
    });
    assert_eq!(m.carga, Some(Err(LoadError::OtherOwner)));
    assert_eq!(m.eventos(), ["monta:inicio"]);
    m.comprobar_raiz("inicio", A);
    assert_eq!(m.con("inicio", |p| p.borrador.get()), "");
    assert_eq!(m.tree.focused(), None);
}

/// Una captura que llega tarde: en el hueco o con Login ya abierto, con el
/// dueño cambiado o sin cambiar.
#[test]
fn una_captura_tardia_de_a_no_recupera_su_pila() {
    for (cambia_dueno, antes_del_frame) in
        [(true, true), (true, false), (false, true), (false, false)]
    {
        let (m, bytes) = captura_de_a();
        let mut m = m.reabrir(Opciones {
            cuenta: A,
            ..Opciones::default()
        });
        m.d.eventos.borrow_mut().clear();
        if cambia_dueno {
            m.d.cerrar_sesion();
        } else {
            assert!(m.d.nav.reset_to("login"));
        }
        if !antes_del_frame {
            m.asentar();
        }
        let carga = m.d.registro.load_bytes(&bytes);
        assert_eq!(carga.is_err(), cambia_dueno);
        m.asentar();
        assert!(m.montajes_privados().is_empty(), "{:?}", m.eventos());
        assert_eq!(m.d.registro.stats().pending, 0);
        m.comprobar_login(A);
    }
}

/// La captura de quien entra sí vuelve, sobre un árbol sin nada de A.
#[test]
fn la_captura_de_la_cuenta_nueva_si_vuelve() {
    let mut b = Mundo::abrir(Opciones {
        cuenta: B,
        ..Opciones::default()
    });
    b.ir("clientes", "");
    let de_b = b.bytes();
    let mut m = b.reabrir(Opciones {
        cuenta: A,
        ..Opciones::default()
    });
    m.recorrido();
    let gancho: Gancho = Box::new(|d| d.nav.push_with("cliente", "7"));
    m.d.al_limpiar.borrow_mut().insert("configuracion", gancho);
    m.d.cerrar_sesion();
    m.d.abrir_sesion(B);
    m.d.registro.change_owner(B);
    m.d.registro.load_bytes(&de_b).unwrap();
    m.asentar();
    assert_eq!(m.pila(), ["inicio", "clientes"]);
    assert_eq!(m.vivos_de(A), 0);
    assert!(m.back());
    assert_eq!(m.pila(), ["inicio"]);
}

/// Si la app decide otra cosa antes de aplicarla, lo que esperaban sus páginas
/// se descarta con ellas.
#[test]
fn una_pila_descartada_no_deja_valores_en_espera() {
    let (m, de_a) = captura_de_a();
    let mut m = m.reabrir(Opciones {
        cuenta: B,
        ..Opciones::default()
    });
    m.d.cerrar_sesion();
    m.d.registro.change_owner(A);
    m.d.registro.load_bytes(&de_a).unwrap();
    let gancho: Gancho = Box::new(|d| assert!(d.nav.reset_to("pedidos")));
    m.d.al_montar.borrow_mut().insert("login", gancho);
    m.asentar();
    assert_eq!(m.pila(), ["pedidos"]);
    assert_eq!(m.d.registro.stats().pending, 0);
}

/// La primera página descubre que la sesión no vale y descarta el resto de la
/// pila inicial. Lo que navegue después la cuenta nueva sigue mandando sobre una
/// captura suya que llegue tarde.
#[test]
fn descartar_la_pila_inicial_no_confunde_a_la_cuenta_siguiente() {
    let mut b = Mundo::abrir(Opciones {
        cuenta: B,
        ..Opciones::default()
    });
    b.ir("clientes", "");
    let de_b = b.bytes();
    let mut m = b.reabrir(Opciones {
        cuenta: A,
        antes: Some(Box::new(|d| {
            d.nav.push("clientes");
            let gancho: Gancho = Box::new(Datos::cerrar_sesion);
            d.al_montar.borrow_mut().insert("inicio", gancho);
        })),
        ..Opciones::default()
    });
    assert_eq!(m.montajes_privados(), ["monta:inicio"]);
    m.comprobar_login(A);
    m.d.abrir_sesion(B);
    m.d.registro.change_owner(B);
    m.ir("pedidos", "");
    m.d.registro.load_bytes(&de_b).unwrap();
    m.asentar();
    assert_eq!(m.pila(), ["login", "pedidos"]);
}

/// La regla de una ruta descubre, al restaurar, que la sesión ya no vale.
#[test]
fn una_regla_que_cierra_la_sesion_al_restaurar() {
    let (m, bytes) = captura_de_a();
    let mut m = m.reabrir(Opciones {
        cuenta: A,
        bytes: Some(&bytes),
        antes: Some(Box::new(|d| {
            let nav = d.nav.clone();
            d.nav.restore_with("cliente", move |p| {
                nav.reset_to("login");
                numero(p)
            });
        })),
    });
    assert!(m.montajes_privados().is_empty(), "{:?}", m.eventos());
    m.comprobar_login(A);
}

/// Pedido antes de montar: ni la ruta inicial ni la pila guardada, aunque la app
/// haya cambiado de dueño antes de cargarla.
#[test]
fn antes_de_montar_reemplaza_a_la_pila_guardada() {
    for cambia_dueno in [false, true] {
        let (m, bytes) = captura_de_a();
        let copia = bytes.clone();
        let mut m = m.reabrir(Opciones {
            cuenta: A,
            bytes: Some(&bytes),
            antes: Some(Box::new(move |d| {
                assert!(d.nav.reset_to("login"));
                if cambia_dueno {
                    d.registro.change_owner(A);
                    d.registro.load_bytes(&copia).unwrap();
                }
            })),
        });
        assert_eq!(m.carga, Some(Ok(())));
        assert!(m.montajes_privados().is_empty(), "{:?}", m.eventos());
        m.comprobar_login(A);
    }
}

/// Con `await_owner`: la captura de A sigue retenida mientras Login se muestra, y
/// que entre B la descarta sin ejecutar nada.
#[test]
fn una_captura_retenida_de_a_no_se_aplica_a_b() {
    let (m, bytes) = captura_de_a();
    let Mundo { _pool, .. } = m;
    let host = engine::saved_state::SavedStateHost::install();
    host.deliver(Some(bytes));
    let montadas = Rc::new(RefCell::new(Vec::new()));
    let nav = Navigator::new();
    for ruta in ["inicio", "clientes", "cliente", "configuracion", "login"] {
        let montadas = Rc::clone(&montadas);
        nav.route(ruta, move |_, _| montadas.borrow_mut().push(ruta));
    }
    nav.restore_with("cliente", numero).start("inicio");
    let registro = RestorationRegistry::new(Config::new("cierre").await_owner());
    assert!(nav.reset_to("login"));
    let app = App::new("cierre").navigator(nav.clone());
    let mut config = ui::app::config(app.restoration(registro.clone()));
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    let mut frame = || config.on_frame.as_mut().unwrap()(&mut tree, FrameInfo::default());
    frame();
    assert!(registro.awaits_owner());
    assert_eq!(*montadas.borrow(), ["login"]);
    nav.reset_to("inicio");
    registro.confirm_owner(B);
    (0..4).for_each(|_| {
        frame();
    });
    assert_eq!(*montadas.borrow(), ["login", "inicio"]);
    assert_eq!(nav.stack().get(), ["inicio"]);
}

/// Sin registro de restauración funciona igual.
#[test]
fn sin_restauracion_tambien_cierra() {
    let _serie = SERIE.lock().unwrap_or_else(PoisonError::into_inner);
    let nav = Navigator::new();
    for ruta in ["inicio", "clientes", "login"] {
        nav.route(ruta, move |ui, _| {
            let _ = ui.text(ruta).mount();
        });
    }
    nav.start("inicio");
    let mut config = ui::app::config(App::new("cierre").navigator(nav.clone()));
    let mut tree = WidgetTree::new();
    config.build_ui.take().unwrap()(&mut tree);
    let mut frame = || config.on_frame.as_mut().unwrap()(&mut tree, FrameInfo::default());
    nav.push("clientes");
    frame();
    assert_eq!(nav.stack().get(), ["inicio", "clientes"]);
    assert!(nav.reset_to("login"));
    frame();
    assert_eq!(nav.stack().get(), ["login"]);
    assert!(!nav.pop());
    let raiz = tree.root().unwrap();
    let visibles = (tree.children(raiz).iter())
        .filter(|id| tree.style(**id).display != Display::None)
        .count();
    assert_eq!((tree.children(raiz).len(), visibles), (1, 1));
}

// --------------------------------------------------------- muchos cambios

/// A → B → A, cien veces, con navegación, borradores y tareas pendientes.
#[test]
fn cien_ciclos_a_b_a_no_acumulan_nada() {
    let _pool = pool_serial_guard();
    let mut m = Mundo::abrir(Opciones::default());
    let mut medida = None;
    for vuelta in 0..100 {
        for (cuenta, ajena) in [(A, B), (B, A)] {
            m.d.entrar(cuenta);
            m.asentar();
            m.comprobar_raiz("inicio", ajena);
            assert!(!m.back(), "vuelta {vuelta}");
            m.d.cargar(&m.d.clientes);
            m.recorrido();
            let (h, abrir) = m.d.cargar_lenta(&m.d.pedidos);
            m.con("configuracion", |p| assert!(p.scope.own_task(h.clone())));
            let gancho: Gancho = Box::new(|d| d.nav.push("pedidos"));
            m.d.al_limpiar.borrow_mut().insert("configuracion", gancho);
            m.d.cerrar_sesion();
            m.asentar();
            assert!(m.montajes_privados().is_empty());
            m.comprobar_login(cuenta);
            drop(abrir);
            hasta("respuesta tardía", || h.is_finished());
            m.asentar();
            m.comprobar_login(cuenta);
            assert!((m.d.montadas.borrow().iter()).all(|p| p.scope.disposed()));
            m.d.montadas.borrow_mut().clear();
            let ahora = (
                m.tree.len(),
                m.d.cuenta.subscriber_count(),
                m.d.registro.stats().pending,
            );
            assert_eq!(*medida.get_or_insert(ahora), ahora, "vuelta {vuelta}");
        }
    }
}

// ----------------------------------------------------------------- `nui dev`

/// La pila y los valores de `nui dev`. Usa su archivo real.
#[cfg(debug_assertions)]
mod desarrollo {
    use super::*;

    struct Dev(PathBuf);

    impl Dev {
        /// Se llama con el candado del `Mundo` ya tomado.
        fn nueva(_: &Mundo) -> Self {
            static N: AtomicUsize = AtomicUsize::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("cierre-dev-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            ui::hot::reset_kept_state_for_test();
            // SAFETY: las pruebas de este archivo corren de a una (`SERIE`).
            unsafe {
                std::env::set_var("NUI_HOT_STATE_FILE", dir.join("hot-state"));
                std::env::set_var("NUI_DEV_SESSION", "cierre");
            }
            Self(dir)
        }

        /// El archivo, con sus campos hexadecimales decodificados.
        fn archivo(&self) -> String {
            fn abrir(texto: &str, nivel: usize, out: &mut String) {
                for campo in texto.split(['\t', '\n', ',']).filter(|c| !c.is_empty()) {
                    let bytes: Option<Vec<u8>> = (0..campo.len())
                        .step_by(2)
                        .map(|n| u8::from_str_radix(campo.get(n..n + 2)?, 16).ok())
                        .collect();
                    let Some(bytes) = bytes.filter(|_| nivel > 0) else {
                        continue;
                    };
                    let interior = String::from_utf8_lossy(&bytes).into_owned();
                    out.push('\n');
                    out.push_str(&interior);
                    abrir(&interior, nivel - 1, out);
                }
            }
            let _ = ui::hot::save_kept_state();
            let crudo = std::fs::read_to_string(self.0.join("hot-state")).unwrap_or_default();
            let mut out = String::new();
            abrir(&crudo, 4, &mut out);
            out
        }

        /// Rebuild: guarda, termina el proceso y arranca otro.
        fn rebuild(&self, m: Mundo, opciones: Opciones<'_>) -> Mundo {
            let _ = ui::hot::save_kept_state();
            let Mundo {
                config,
                tree,
                d,
                _pool,
                ..
            } = m;
            drop((config, tree, d));
            ui::hot::reset_kept_state_for_test();
            Mundo::abrir_con(_pool, opciones)
        }
    }

    impl Drop for Dev {
        fn drop(&mut self) {
            ui::hot::reset_kept_state_for_test();
            // SAFETY: como en `nueva`.
            unsafe {
                std::env::remove_var("NUI_HOT_STATE_FILE");
                std::env::remove_var("NUI_DEV_SESSION");
            }
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn como<'a>(cuenta: &'a str) -> Opciones<'a> {
        Opciones {
            cuenta,
            ..Opciones::default()
        }
    }

    /// Cada campo ocupa su línea. Buscar `154` suelto no sirve: también puede
    /// salir en el número de instancia de Login.
    fn parametro(archivo: &str, valor: &str) -> bool {
        archivo.lines().any(|linea| linea == valor)
    }

    fn sin_paginas_de_a(archivo: &str) {
        assert!(!archivo.contains("clientes"), "{archivo}");
        assert!(!parametro(archivo, "154"), "{archivo}");
    }

    /// App de A bajo `nui dev`, con su recorrido.
    fn dev_con_a() -> (Dev, Mundo) {
        let m = con_a();
        let dev = Dev::nueva(&m);
        let mut m = m.reabrir(como(A));
        m.recorrido();
        let archivo = dev.archivo();
        assert!(archivo.contains("clientes") && parametro(&archivo, "154"));
        (dev, m)
    }

    /// Tras el cierre, el archivo no tiene páginas de A y un rebuild tampoco.
    #[test]
    fn el_archivo_de_desarrollo_no_conserva_la_pila() {
        let (dev, mut m) = dev_con_a();
        m.d.cerrar_sesion();
        m.asentar();
        let archivo = dev.archivo();
        sin_paginas_de_a(&archivo);
        for cuenta in ["", A, B] {
            m = dev.rebuild(m, como(cuenta));
            assert_eq!(m.pila().len(), 1, "{cuenta:?}: {:?}", m.eventos());
            assert!(!m.back());
            m.d.nav.reset_to("login");
            m.asentar();
        }
        drop((m, dev));
    }

    /// El rebuild llega entre el cierre y el frame, con y sin cambio de dueño.
    #[test]
    fn un_rebuild_antes_del_frame_no_recupera_la_pila() {
        for cambia_dueno in [true, false] {
            let (dev, m) = dev_con_a();
            if cambia_dueno {
                m.d.cerrar_sesion();
            } else {
                assert!(m.d.nav.reset_to("login"));
            }
            let archivo = dev.archivo();
            sin_paginas_de_a(&archivo);
            let m = dev.rebuild(m, como(A));
            assert_eq!(m.eventos(), ["monta:inicio"]);
            drop((m, dev));
        }
    }

    /// Otra app del mismo proceso, como al recrear la Activity.
    #[test]
    fn otra_app_del_mismo_proceso_no_hereda_la_pila() {
        let (dev, m) = dev_con_a();
        assert!(m.d.nav.reset_to("login"));
        let m = m.reabrir(como(A));
        assert_eq!(m.eventos(), ["monta:inicio"]);
        drop((m, dev));
    }

    /// Igual con Login ya abierto y excluido con `no_restore`: la pila guardada
    /// queda vacía, y la copia del último guardado no la sustituye.
    #[test]
    fn otra_app_tras_un_login_privado_no_toma_la_copia_guardada() {
        for con_reset in [true, false] {
            let (dev, mut m) = dev_con_a();
            m.d.nav.no_restore("login");
            if con_reset {
                assert!(m.d.nav.reset_to("login"));
            } else {
                while m.d.nav.pop() {}
                m.d.nav.replace("login");
            }
            m.asentar();
            assert_eq!(m.pila(), ["login"]);
            let m = m.reabrir(como(A));
            assert_eq!(m.eventos(), ["monta:inicio"], "con reset_to: {con_reset}");
            drop((m, dev));
        }
    }

    /// Pedido antes de montar: tampoco vuelve la pila de desarrollo.
    #[test]
    fn antes_de_montar_descarta_la_pila_de_desarrollo() {
        let (dev, m) = dev_con_a();
        let opciones = Opciones {
            antes: Some(Box::new(|d| assert!(d.nav.reset_to("login")))),
            ..como(A)
        };
        let m = dev.rebuild(m, opciones);
        assert_eq!(m.eventos(), ["monta:login"]);
        assert_eq!(m.pila(), ["login"]);
        drop((m, dev));
    }

    /// Una regla que cierra la sesión al validar la pila de desarrollo.
    #[test]
    fn una_regla_que_cierra_la_sesion_al_reconstruir() {
        let (dev, m) = dev_con_a();
        let opciones = Opciones {
            antes: Some(Box::new(|d| {
                let nav = d.nav.clone();
                d.nav.restore_with("cliente", move |p| {
                    nav.reset_to("login");
                    numero(p)
                });
            })),
            ..como(A)
        };
        let m = dev.rebuild(m, opciones);
        assert_eq!(m.eventos(), ["monta:login"]);
        sin_paginas_de_a(&dev.archivo());
        drop((m, dev));
    }

    /// Rechazada la captura de A, la pila de desarrollo de A no la sustituye.
    #[test]
    fn una_captura_rechazada_no_cae_en_la_pila_de_desarrollo() {
        let (dev, m) = dev_con_a();
        let bytes = m.bytes();
        let m = dev.rebuild(
            m,
            Opciones {
                bytes: Some(&bytes),
                ..como(B)
            },
        );
        assert_eq!(m.carga, Some(Err(LoadError::OtherOwner)));
        assert_eq!(m.eventos(), ["monta:inicio"]);
        sin_paginas_de_a(&dev.archivo());
        drop((m, dev));
    }

    /// `hot::keep` no sabe de cuentas: conserva lo que la app no limpie.
    #[test]
    fn hot_keep_conserva_lo_que_la_app_no_limpia() {
        let (dev, mut m) = dev_con_a();
        let (limpiada, olvidada) = (Signal::new(String::new()), Signal::new(String::new()));
        ui::hot::keep("qa.limpiada", &limpiada);
        ui::hot::keep("qa.olvidada", &olvidada);
        limpiada.set(format!("{A} uno"));
        olvidada.set(format!("{A} dos"));
        let global = limpiada.clone();
        let gancho: Gancho = Box::new(move |_| {
            global.set(String::new());
        });
        m.d.al_montar.borrow_mut().insert("login", gancho);
        m.d.cerrar_sesion();
        m.asentar();
        let archivo = dev.archivo();
        assert!(!archivo.contains("QA_ACCOUNT_A uno"));
        assert!(
            archivo.contains("QA_ACCOUNT_A dos"),
            "responsabilidad de la app"
        );
        drop((m, dev));
    }
}
