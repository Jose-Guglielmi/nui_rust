//! 014-B2.1: una operación problemática no afecta a las demás, en una app real sin
//! ventana y con el reloj verdadero. Solo API pública y datos sintéticos.
//!
//! El bucle de eventos duerme hasta que el motor lo despierta.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use engine::EngineConfig;
use engine::config::FrameInfo;
use engine::state::binding::bind_text;
use engine::state::{
    Admission, RejectReason, Resource, ResourceState, SessionHandle, Signal, StateRuntime,
    Subscription, TaskFailure, TaskHandle, TaskOptions, default_executor, drain_ui,
};
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::app::App;
use ui::nav::Navigator;

const TOPE: Duration = Duration::from_secs(10);
const CORTO: Duration = Duration::from_millis(30);

/// El drenaje de señales y el ejecutor son del proceso.
static SERIE: Mutex<()> = Mutex::new(());

type Datos = Resource<String, String>;

/// App con una página que muestra los recursos `a` y `b`.
struct Mundo {
    config: EngineConfig,
    tree: WidgetTree,
    a: Datos,
    b: Datos,
    sesion: SessionHandle,
    avisos: mpsc::Receiver<()>,
    _subs: Rc<RefCell<Vec<Subscription>>>,
    _serie: MutexGuard<'static, ()>,
}

impl Mundo {
    fn nuevo() -> Self {
        let serie = SERIE.lock().unwrap_or_else(PoisonError::into_inner);
        let (envio, avisos) = mpsc::channel();
        StateRuntime::new().set_wake(Arc::new(move || {
            let _ = envio.send(());
        }));
        let (a, b) = (Datos::new(), Datos::new());
        let nav = Navigator::new();
        let (subs, recursos) = (Rc::new(RefCell::new(Vec::new())), [a.clone(), b.clone()]);
        let guardadas = Rc::clone(&subs);
        nav.route("inicio", move |ui, _| {
            for (nombre, r) in ["A", "B"].into_iter().zip(&recursos) {
                let texto = Signal::new(format!("{nombre}:vacío"));
                let widget = ui.text("").mount();
                bind_text(ui.tree_mut(), widget.id(), &texto);
                let lectura = r.clone();
                guardadas
                    .borrow_mut()
                    .push(r.state().subscribe(move |estado| {
                        texto.set(match (estado, lectura.failure()) {
                            (_, Some(causa)) => format!("{nombre}:{causa:?}"),
                            (ResourceState::Ready(v), _) => format!("{nombre}:{v}"),
                            (ResourceState::Loading, _) => format!("{nombre}:cargando"),
                            _ => format!("{nombre}:otro"),
                        });
                    }));
            }
        });
        nav.start("inicio");
        let mut config = ui::app::config(App::new("Robustez").navigator(nav));
        let mut tree = WidgetTree::new();
        config.build_ui.take().unwrap()(&mut tree);
        let mut mundo = Self {
            config,
            tree,
            a,
            b,
            sesion: default_executor().expect("ejecutor").open_session(),
            avisos,
            _subs: subs,
            _serie: serie,
        };
        mundo.asentar();
        mundo
    }

    fn asentar(&mut self) {
        for _ in 0..20 {
            let otro = self.config.on_frame.as_mut().unwrap()(&mut self.tree, FrameInfo::default());
            let mut drenajes = 0;
            while drain_ui(&StateRuntime::new(), &mut self.tree) {
                drenajes += 1;
                assert!(drenajes < 20, "la app no deja de drenar");
            }
            if !otro {
                return;
            }
        }
        panic!("la app no deja de pedir frames");
    }

    /// Bucle de eventos: solo trabaja cuando el motor avisa.
    fn atender_hasta(&mut self, texto: &str) {
        let limite = Instant::now() + TOPE;
        while !self.pantalla().contains(texto) {
            let falta = limite.saturating_duration_since(Instant::now());
            self.avisos
                .recv_timeout(falta)
                .unwrap_or_else(|_| panic!("no avisó: {texto}; se ve {}", self.pantalla()));
            self.asentar();
        }
    }

    fn pantalla(&self) -> String {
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

    /// Carga que no retorna hasta que se suelta lo devuelto.
    fn cargar<C: Send + 'static>(
        &self,
        r: &Datos,
        plazo: Duration,
        captura: C,
    ) -> (TaskHandle, mpsc::Sender<()>) {
        let (abrir, compuerta) = mpsc::channel::<()>();
        let opciones = TaskOptions {
            deadline: Some(plazo),
        };
        match r.load_cancellable_in(&self.sesion, opciones, move |_| {
            let _ = compuerta.recv();
            drop(captura);
            Ok("tardía".into())
        }) {
            Admission::Accepted(h) | Admission::Replaced(h) => (h, abrir),
            Admission::Rejected(motivo) => panic!("rechazada: {motivo:?}"),
        }
    }
}

impl Drop for Mundo {
    fn drop(&mut self) {
        self.sesion.close(TOPE);
        StateRuntime::new().clear_wake();
        while drain_ui(&StateRuntime::new(), &mut self.tree) {}
    }
}

/// Un hilo de la app tarda en un reductor sobre `a`. El plazo de `b` se ve en
/// pantalla sin esperarlo, y el de `a` en cuanto se suelta.
#[test]
fn un_reductor_lento_no_atrasa_el_plazo_de_otro_recurso() {
    let mut w = Mundo::nuevo();
    let (ha, _abrir_a) = w.cargar(&w.a, CORTO, ());
    let (hb, _abrir_b) = w.cargar(&w.b, 2 * CORTO, ());
    let (soltar, espera) = mpsc::channel::<()>();
    let (entro, dentro) = mpsc::channel();
    let estado = w.a.state().clone();
    let escritor = thread::spawn(move || {
        estado.update(|_| {
            let _ = entro.send(());
            // Si el plazo de `b` lo esperara, la prueba fallaría en vez de colgarse.
            let _ = espera.recv_timeout(TOPE + CORTO);
        });
    });
    dentro.recv().unwrap();
    w.atender_hasta("B:TimedOut");
    assert!(hb.outcome().is_some());
    assert!(w.pantalla().contains("A:cargando"), "{}", w.pantalla());
    assert_eq!(ha.outcome(), None, "handle y recurso cuentan lo mismo");
    drop(soltar);
    w.atender_hasta("A:TimedOut");
    escritor.join().unwrap();
    assert!(ha.outcome().is_some());
}

/// Las capturas de una tarea vencida en cola tardan en destruirse. Ni el plazo de
/// la otra ni una carga posterior esperan.
#[test]
fn un_destructor_trabado_no_atrasa_a_la_app() {
    struct Trabado(mpsc::Receiver<()>);
    impl Drop for Trabado {
        fn drop(&mut self) {
            let _ = self.0.recv();
        }
    }
    let mut w = Mundo::nuevo();
    let (soltar, compuerta) = mpsc::channel::<()>();
    // La segunda carga del mismo recurso espera su turno: vence sin haber empezado.
    let (_primera, abrir_a) = w.cargar(&w.a, CORTO, ());
    let (segunda, _) = w.cargar(&w.a, CORTO, Trabado(compuerta));
    let (_hb, _abrir_b) = w.cargar(&w.b, 2 * CORTO, ());
    w.atender_hasta("A:TimedOut");
    w.atender_hasta("B:TimedOut");
    assert!(segunda.outcome().is_some());
    drop(abrir_a);
    let (_, abrir) = w.cargar(&w.a, TOPE, ());
    drop(abrir);
    w.atender_hasta("A:tardía");
    drop(soltar);
}

/// Una página que reintenta al ver un rechazo no se realimenta: la app se asienta.
#[test]
fn reintentar_al_ver_un_rechazo_no_deja_a_la_app_girando() {
    let mut w = Mundo::nuevo();
    let cerrada = default_executor().unwrap().open_session();
    cerrada.close(Duration::ZERO);
    let intentos = Arc::new(AtomicUsize::new(0));
    let intentar = {
        let (r, intentos) = (w.a.clone(), Arc::clone(&intentos));
        move || {
            intentos.fetch_add(1, SeqCst);
            let admision =
                r.load_cancellable_in(&cerrada, TaskOptions::default(), |_| Ok("a".into()));
            assert!(matches!(admision, Admission::Rejected(_)));
        }
    };
    let (r, reintentar) = (w.a.clone(), intentar.clone());
    let _sub = w.a.state().subscribe(move |_| {
        if matches!(r.failure(), Some(TaskFailure::Rejected(_))) {
            reintentar();
        }
    });
    intentar();
    w.asentar();
    let causa = format!("A:{:?}", TaskFailure::Rejected(RejectReason::ShuttingDown));
    assert!(w.pantalla().contains(&causa), "{}", w.pantalla());
    assert_eq!(intentos.load(SeqCst), 2, "el inicial y un reintento");
    // Con lugar, la misma acción vuelve a funcionar.
    let (_, abrir) = w.cargar(&w.a, TOPE, ());
    w.asentar();
    assert!(w.pantalla().contains("A:cargando"));
    drop(abrir);
    w.atender_hasta("A:tardía");
}
