//! 014-B2.2: `Computed` con dependencias que cambian, en una app sin ventana.
//! Cambio de cuenta con el procedimiento de 014-B1.1 (`reset_to` y limpieza en la
//! ruta de destino), registrando lo que pintaría cada frame. Datos sintéticos.
//!
//! El orden de un frame es el de `engine/src/app.rs`: a lo sumo UN drenaje, pintado y
//! después el manejador que monta páginas. Entre frames puede haber más drenajes
//! (`StateDrain`); aquí se omiten, que es el peor caso.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak as WeakArc, mpsc};
use std::time::{Duration, Instant};

use engine::EngineConfig;
use engine::config::FrameInfo;
use engine::state::binding::bind_text;
use engine::state::{
    Admission, Computed, Resource, ResourceState, SessionHandle, Signal, StateRuntime, TaskHandle,
    TaskOptions, default_executor, drain_ui,
};
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::app::App;
use ui::nav::Navigator;

const TOPE: Duration = Duration::from_secs(10);
const A: &str = "QA_PRIVATE_ACCOUNT_A";
const B: &str = "QA_PRIVATE_ACCOUNT_B";

/// El drenaje de señales y el ejecutor son del proceso.
static SERIE: Mutex<()> = Mutex::new(());

type Datos = Resource<String, String>;

struct Modelo {
    nav: Navigator,
    /// 0 = A, 1 = B.
    activa: Signal<usize>,
    datos: [Datos; 2],
    /// Globales: viven más que las páginas. El primero muestra lo de la cuenta activa y
    /// cada uno de los siguientes lee al anterior.
    globales: Vec<Computed<String>>,
    /// Si el cambio directo reevalúa los globales antes de abrir la otra cuenta.
    refrescar: Cell<bool>,
    sesion: RefCell<Option<SessionHandle>>,
    /// Qué muestra «inicio».
    pagina: Cell<Pagina>,
    /// Capturas de los computed creados por las páginas.
    de_pagina: RefCell<Vec<WeakArc<()>>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Pagina {
    /// El primer `Computed` global.
    Global,
    /// El último de los cuatro globales encadenados.
    CadenaGlobal,
    /// La página crea su propia cadena al montarse.
    Propia,
}

fn texto_de(datos: &Datos) -> String {
    match datos.snapshot() {
        ResourceState::Ready(v) => v,
        otro => format!("<{otro:?}>"),
    }
}

/// Cuatro `Computed` en cadena: el primero lee `base` y los demás, al anterior.
fn encadenar(base: impl Fn() -> String + Send + Sync + 'static) -> Vec<Computed<String>> {
    let mut cadena = vec![Computed::new(base)];
    for _ in 0..3 {
        let anterior = cadena[cadena.len() - 1].clone();
        cadena.push(Computed::new(move || format!("{}.", anterior.get())));
    }
    cadena
}

impl Modelo {
    fn nuevo(nav: Navigator) -> Self {
        let activa = Signal::new(0);
        let datos = [Datos::new(), Datos::new()];
        let globales = {
            let (activa, datos) = (activa.clone(), datos.clone());
            encadenar(move || texto_de(&datos[activa.get()]))
        };
        Self {
            nav,
            activa,
            datos,
            globales,
            refrescar: Cell::new(false),
            sesion: RefCell::new(None),
            pagina: Cell::new(Pagina::Global),
            de_pagina: RefCell::default(),
        }
    }

    fn cerrar(&self, destino: &str) {
        if let Some(sesion) = self.sesion.borrow_mut().take() {
            let _ = sesion.close(Duration::ZERO);
        }
        self.nav.reset_to(destino);
    }

    /// Lo primero que hace la ruta de destino: ya no queda ninguna página.
    fn olvidar(&self) {
        for datos in &self.datos {
            datos.reset();
        }
    }

    fn abrir(&self, cuenta: usize) {
        *self.sesion.borrow_mut() = Some(default_executor().expect("ejecutor").open_session());
        self.activa.set(cuenta);
        if self.refrescar.get() {
            // En orden: cada uno lee al anterior ya reevaluado.
            for global in &self.globales {
                global.refresh();
            }
        }
        self.nav.reset_to("inicio");
    }
}

struct Mundo {
    config: EngineConfig,
    tree: WidgetTree,
    m: Rc<Modelo>,
    runtime: StateRuntime,
    avisos: mpsc::Receiver<()>,
    /// Lo que se vio en cada frame desde la última consulta.
    frames: Vec<String>,
    _serie: MutexGuard<'static, ()>,
}

impl Mundo {
    /// Con A adentro y sus datos en pantalla.
    fn nuevo(pagina: Pagina) -> Self {
        let serie = SERIE.lock().unwrap_or_else(PoisonError::into_inner);
        let (envio, avisos) = mpsc::channel();
        let runtime = StateRuntime::new();
        runtime.set_wake(Arc::new(move || {
            let _ = envio.send(());
        }));
        let nav = Navigator::new();
        let m = Rc::new(Modelo::nuevo(nav.clone()));
        m.pagina.set(pagina);
        let debil: Weak<Modelo> = Rc::downgrade(&m);
        let de_login = debil.clone();
        nav.route("login", move |ui, _| {
            de_login.upgrade().unwrap().olvidar();
            let _ = ui.text("Login").mount();
        });
        // Cambio directo: limpia y sigue a la otra cuenta en el mismo frame.
        let de_cambio = debil.clone();
        nav.route("cambio", move |_, _| {
            let m = de_cambio.upgrade().unwrap();
            m.olvidar();
            m.abrir(1 - m.activa.get());
        });
        nav.route("inicio", move |ui, _| {
            let m = debil.upgrade().unwrap();
            let texto = ui.text("").mount();
            let propia = match m.pagina.get() {
                Pagina::Global => m.globales[0].clone(),
                Pagina::CadenaGlobal => m.globales[3].clone(),
                Pagina::Propia => {
                    let (activa, datos) = (m.activa.clone(), m.datos.clone());
                    let captura = Arc::new(());
                    m.de_pagina.borrow_mut().push(Arc::downgrade(&captura));
                    let cadena = encadenar(move || {
                        let _ = &captura;
                        texto_de(&datos[activa.get()])
                    })
                    .pop()
                    .unwrap();
                    // La página es la dueña: vive hasta que se desmonta.
                    let hasta_el_cierre = cadena.clone();
                    ui.scope().on_cleanup(move || drop(hasta_el_cierre));
                    cadena
                }
            };
            bind_text(ui.tree_mut(), texto.id(), propia.signal());
        });
        nav.start("login");
        let mut config = ui::app::config(App::new("Cuentas").navigator(nav));
        let mut tree = WidgetTree::new();
        config.build_ui.take().unwrap()(&mut tree);
        let mut mundo = Self {
            config,
            tree,
            m,
            runtime,
            avisos,
            frames: Vec::new(),
            _serie: serie,
        };
        mundo.asentar();
        mundo.m.abrir(0);
        mundo.asentar();
        mundo.publicar(0, A);
        assert!(mundo.pantalla().starts_with(A));
        mundo.frames.clear();
        mundo
    }

    /// Un frame de la app: un tramo de drenaje si hay algo, pintado y manejador.
    /// Retorna si hay que pedir otro.
    fn frame(&mut self) -> bool {
        if self.runtime.has_pending() {
            let _ = drain_ui(&self.runtime, &mut self.tree);
        }
        self.frames.push(self.pantalla());
        let otro = self.config.on_frame.as_mut().unwrap()(&mut self.tree, FrameInfo::default());
        otro || self.runtime.has_pending()
    }

    fn asentar(&mut self) {
        for _ in 0..60 {
            if !self.frame() {
                return;
            }
        }
        panic!("la app no deja de pedir frames");
    }

    fn pantalla(&self) -> String {
        fn recorrer(tree: &WidgetTree, id: WidgetId, out: &mut String) {
            if let Paint::Text { content, .. } = tree.paint(id) {
                out.push_str(content);
            }
            for hijo in tree.children(id) {
                recorrer(tree, *hijo, out);
            }
        }
        let mut out = String::new();
        recorrer(&self.tree, self.tree.root().unwrap(), &mut out);
        out
    }

    fn cargar(
        &self,
        cuenta: usize,
        tarea: impl FnOnce() -> Result<String, String> + Send + 'static,
    ) -> TaskHandle {
        let sesion = self.m.sesion.borrow();
        let opciones = TaskOptions::default();
        match self.m.datos[cuenta]
            .load_cancellable_in(sesion.as_ref().unwrap(), opciones, |_| tarea())
        {
            Admission::Accepted(h) | Admission::Replaced(h) => h,
            Admission::Rejected(motivo) => panic!("rechazada: {motivo:?}"),
        }
    }

    /// Carga que retorna al soltarse la compuerta, aunque se cancele.
    fn cargar_lenta(&self, cuenta: usize, v: &str) -> (TaskHandle, mpsc::Sender<()>) {
        let ((arranco, espera), (abrir, compuerta)) = (mpsc::channel(), mpsc::channel::<()>());
        let v = v.to_owned();
        let h = self.cargar(cuenta, move || {
            let _ = arranco.send(());
            let _ = compuerta.recv();
            Ok(v)
        });
        espera.recv_timeout(TOPE).expect("arranca");
        (h, abrir)
    }

    fn publicar(&mut self, cuenta: usize, v: &str) {
        let v = v.to_owned();
        let h = self.cargar(cuenta, move || Ok(v));
        terminar(&h);
        self.asentar();
    }

    /// De A a B sin pasar por Login. Deja en `frames` solo los de la página de B.
    fn cambio_directo(&mut self) {
        self.m.cerrar("cambio");
        self.frame();
        self.frames.clear();
        self.asentar();
    }

    fn suscriptores(&self) -> [usize; 2] {
        [0, 1].map(|i| self.m.datos[i].state().subscriber_count())
    }

    fn frames_con(&self, dato: &str) -> usize {
        self.frames.iter().filter(|f| f.contains(dato)).count()
    }
}

impl Drop for Mundo {
    fn drop(&mut self) {
        self.m.cerrar("login");
        self.runtime.clear_wake();
        while drain_ui(&self.runtime, &mut self.tree) {}
    }
}

fn terminar(h: &TaskHandle) {
    let limite = Instant::now() + TOPE;
    while !h.is_finished() {
        assert!(Instant::now() < limite, "la tarea no termina");
        std::thread::yield_now();
    }
}

/// El recorrido completo de §13: A, operación lenta, cierre, B, primer dato de B y
/// respuesta tardía de A.
#[test]
fn a_cierra_sesion_entra_b_y_llega_la_respuesta_tardia_de_a() {
    let mut w = Mundo::nuevo(Pagina::Global);
    let (tarde, abrir) = w.cargar_lenta(0, A);
    w.m.cerrar("login");
    w.frame();
    w.frames.clear(); // El frame en que A todavía estaba adentro.
    w.asentar();
    assert_eq!(w.pantalla(), "Login");
    w.m.abrir(1);
    w.asentar();
    w.publicar(1, B);
    let con_b = w.pantalla();
    drop(abrir);
    terminar(&tarde);
    w.asentar();
    assert_eq!((con_b.as_str(), w.pantalla().as_str()), (B, B));
    assert_eq!(w.frames_con(A), 0, "{:?}", w.frames);
    assert_eq!(w.m.datos[0].snapshot(), ResourceState::Idle);
    // La única suscripción está en B: nada retiene ni escucha lo de A.
    assert_eq!(w.suscriptores(), [0, 1]);
}

/// ASYNC-037, corregido en 014-B2.3: `reset_to` espera a que se propague lo que se
/// limpió antes de abrir la página de B. Sin eso, un `Computed` global conservaba el
/// valor de A un frame por nivel.
#[test]
fn un_computed_global_no_pinta_lo_anterior() {
    for (pagina, sufijo) in [(Pagina::Global, ""), (Pagina::CadenaGlobal, "...")] {
        let mut w = Mundo::nuevo(pagina);
        w.cambio_directo();
        assert_eq!(w.frames_con(A), 0, "{:?}", w.frames);
        w.publicar(1, B);
        assert_eq!(w.pantalla(), format!("{B}{sufijo}"));
    }
}

/// Reevaluar los globales en orden después de limpiar, como hasta 014-B2.2, sigue valiendo.
#[test]
fn refrescar_los_globales_antes_de_abrir_evita_pintar_lo_anterior() {
    for pagina in [Pagina::Global, Pagina::CadenaGlobal] {
        let mut w = Mundo::nuevo(pagina);
        w.m.refrescar.set(true);
        w.cambio_directo();
        w.publicar(1, B);
        assert!(w.pantalla().starts_with(B));
        assert_eq!(w.frames_con(A), 0, "{:?}", w.frames);
    }
}

/// La misma cadena, creada por la página, se evalúa al montarse, ya con todo limpio.
#[test]
fn una_cadena_creada_por_la_pagina_no_pinta_lo_anterior() {
    let mut w = Mundo::nuevo(Pagina::Propia);
    w.cambio_directo();
    w.publicar(1, B);
    assert_eq!(w.pantalla(), format!("{B}..."));
    assert_eq!(w.frames_con(A), 0, "{:?}", w.frames);
}

/// Al desmontar la página se libera su cadena entera, con lo que capturó.
#[test]
fn los_computed_de_la_pagina_se_liberan_al_desmontarla() {
    let mut w = Mundo::nuevo(Pagina::Propia);
    for _ in 0..20 {
        w.m.cerrar("cambio");
        w.asentar();
    }
    let capturas = w.m.de_pagina.borrow().clone();
    let vivas = capturas.iter().filter(|c| c.upgrade().is_some()).count();
    assert_eq!((capturas.len(), vivas), (21, 1), "solo la página montada");
    w.m.cerrar("login");
    w.asentar();
    assert!(capturas.iter().all(|c| c.upgrade().is_none()));
    // Quedan los computed globales: uno solo lee los recursos.
    assert_eq!(w.suscriptores().iter().sum::<usize>(), 1);
}

/// Cien idas y vueltas: el primer dato de cada cuenta llega siempre y las
/// suscripciones no crecen.
#[test]
fn cien_cambios_de_cuenta_muestran_siempre_el_primer_dato() {
    let mut w = Mundo::nuevo(Pagina::Global);
    for n in 0..100 {
        let cuenta = 1 - w.m.activa.get();
        w.m.cerrar("cambio");
        w.asentar();
        let dato = format!("dato {n} de {cuenta}");
        w.publicar(cuenta, &dato);
        assert_eq!(w.pantalla(), dato);
        let mut esperado = [0, 0];
        esperado[cuenta] = 1;
        assert_eq!(w.suscriptores(), esperado);
        w.frames.clear();
    }
}

/// El primer dato de B despierta al bucle de eventos: nadie más llama a la app.
#[test]
fn el_primer_dato_de_la_cuenta_nueva_despierta_a_la_app() {
    let mut w = Mundo::nuevo(Pagina::Global);
    w.m.cerrar("cambio");
    w.asentar();
    let (_h, abrir) = w.cargar_lenta(1, B);
    w.asentar();
    while w.avisos.try_recv().is_ok() {}
    drop(abrir);
    while w.pantalla() != B {
        w.avisos
            .recv_timeout(TOPE)
            .expect("nadie despertó a la app");
        w.asentar();
    }
}

/// Los diagnósticos del `Computed` no muestran datos; marcar sensible es aparte.
#[test]
fn los_diagnosticos_no_muestran_datos_de_la_cuenta() {
    let w = Mundo::nuevo(Pagina::Global);
    let global = &w.m.globales[0];
    assert_eq!(global.get(), A);
    global.mark_sensitive();
    let diagnostico = format!("{:?}", w.m.globales);
    assert!(!diagnostico.contains("QA_PRIVATE"), "{diagnostico}");
    assert!(global.is_sensitive());
    assert!(!w.m.globales[1].is_sensitive(), "no se hereda");
}
