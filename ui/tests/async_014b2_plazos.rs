//! 014-B2: plazos en una app real sin ventana, con el reloj verdadero. `App`,
//! `Navigator`, `Scope`, `Resource` y el ejecutor del proceso.
//!
//! El bucle de eventos duerme hasta que el motor lo despierta: si el temporizador
//! no avisara, estas pruebas no terminarían. Datos sintéticos.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use engine::EngineConfig;
use engine::config::FrameInfo;
use engine::state::binding::bind_text;
use engine::state::{
    Admission, CancelReason, Interrupted, Resource, ResourceState, SessionHandle, Signal,
    StateRuntime, TaskFailure, TaskHandle, TaskOptions, TaskOutcome, default_executor, drain_ui,
};
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::Scope;
use ui::app::App;
use ui::nav::Navigator;

const TOPE: Duration = Duration::from_secs(10);
const CORTO: Duration = Duration::from_millis(30);
const HORA: Duration = Duration::from_secs(3600);

/// El drenaje de señales y el ejecutor son del proceso.
static SERIE: Mutex<()> = Mutex::new(());

type Datos = Resource<String, String>;

/// Lo que la página retiene mientras está montada.
struct Pagina {
    scope: Scope,
    /// Lo capturan la página y su carga: si queda vivo, algo la retiene.
    privado: Arc<()>,
}

struct Modelo {
    nav: Navigator,
    datos: Datos,
    texto: Signal<String>,
    paginas: RefCell<Vec<Pagina>>,
}

struct Mundo {
    config: EngineConfig,
    tree: WidgetTree,
    m: Rc<Modelo>,
    sesion: SessionHandle,
    avisos: mpsc::Receiver<()>,
    _serie: MutexGuard<'static, ()>,
}

fn hasta(que: &str, mut condicion: impl FnMut() -> bool) {
    let limite = Instant::now() + TOPE;
    while !condicion() {
        assert!(Instant::now() < limite, "no ocurrió: {que}");
        std::thread::yield_now();
    }
}

fn admitida(admision: Admission) -> TaskHandle {
    match admision {
        Admission::Accepted(h) | Admission::Replaced(h) => h,
        Admission::Rejected(motivo) => panic!("rechazada: {motivo:?}"),
    }
}

fn plazo(d: Duration) -> TaskOptions {
    TaskOptions { deadline: Some(d) }
}

fn cancelada(motivo: CancelReason) -> Option<TaskOutcome> {
    Some(TaskOutcome::Cancelled(Interrupted::Cancelled(motivo)))
}

const VENCIDA: Option<TaskOutcome> = Some(TaskOutcome::Cancelled(Interrupted::DeadlineExceeded));

impl Mundo {
    /// App con la página «detalle» abierta sobre «inicio».
    fn nuevo() -> Self {
        let serie = SERIE.lock().unwrap_or_else(PoisonError::into_inner);
        let (envio, avisos) = mpsc::channel();
        StateRuntime::new().set_wake(Arc::new(move || {
            let _ = envio.send(());
        }));
        let nav = Navigator::new();
        let m = Rc::new(Modelo {
            nav: nav.clone(),
            datos: Datos::new(),
            texto: Signal::new("vacío".into()),
            paginas: RefCell::default(),
        });
        nav.route("inicio", |ui, _| {
            let _ = ui.text("Inicio").mount();
        });
        let debil: Weak<Modelo> = Rc::downgrade(&m);
        nav.route("detalle", move |ui, _| {
            let m = debil.upgrade().unwrap();
            let texto = ui.text("").mount();
            bind_text(ui.tree_mut(), texto.id(), &m.texto);
            let (lectura, salida) = (m.datos.clone(), m.texto.clone());
            let aviso = m.datos.state().subscribe(move |_| {
                salida.set(format!("{:?}", lectura.snapshot_with_failure()));
            });
            ui.scope().own_subscription(aviso);
            m.paginas.borrow_mut().push(Pagina {
                scope: ui.scope().clone(),
                privado: Arc::new(()),
            });
        });
        nav.start("inicio");
        let mut config = ui::app::config(App::new("Plazos").navigator(nav));
        let mut tree = WidgetTree::new();
        config.build_ui.take().unwrap()(&mut tree);
        let sesion = default_executor().expect("ejecutor").open_session();
        let mut mundo = Self {
            config,
            tree,
            m,
            sesion,
            avisos,
            _serie: serie,
        };
        mundo.asentar();
        mundo.m.nav.push("detalle");
        mundo.asentar();
        mundo
    }

    fn asentar(&mut self) {
        for _ in 0..20 {
            let otro = self.config.on_frame.as_mut().unwrap()(&mut self.tree, FrameInfo::default());
            while drain_ui(&StateRuntime::new(), &mut self.tree) {}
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

    /// Carga de la página visible, que es su dueña. Ignora la cancelación y
    /// retorna cuando se suelta lo devuelto.
    fn cargar(&self, d: Duration) -> (TaskHandle, mpsc::Sender<()>) {
        let (listo, espera) = mpsc::channel();
        let (abrir, compuerta) = mpsc::channel::<()>();
        let paginas = self.m.paginas.borrow();
        let pagina = paginas.last().unwrap();
        let privado = Arc::clone(&pagina.privado);
        let h = admitida(
            self.m
                .datos
                .load_cancellable_in(&self.sesion, plazo(d), move |_| {
                    let _ = listo.send(());
                    let _ = compuerta.recv();
                    drop(privado);
                    Ok("tardía".into())
                }),
        );
        assert!(pagina.scope.own_task(h.clone()));
        // Con un plazo corto puede vencer antes de que haya un worker.
        let _ = espera.recv_timeout(TOPE);
        (h, abrir)
    }
}

impl Drop for Mundo {
    fn drop(&mut self) {
        self.sesion.close(TOPE);
        StateRuntime::new().clear_wake();
        while drain_ui(&StateRuntime::new(), &mut self.tree) {}
    }
}

#[test]
fn el_vencimiento_despierta_a_la_app_y_la_pagina_lo_muestra() {
    let mut w = Mundo::nuevo();
    let (h, abrir) = w.cargar(CORTO);
    w.atender_hasta("(Idle, Some(TimedOut))");
    assert_eq!(h.outcome(), VENCIDA);
    assert!(w.m.paginas.borrow()[0].scope.is_mounted());
    // El resultado tardío no llega a la pantalla.
    drop(abrir);
    hasta("retorna", || h.is_finished());
    w.asentar();
    assert!(w.pantalla().contains("(Idle, Some(TimedOut))"));
}

#[test]
fn salir_de_la_pagina_cancela_y_el_plazo_ya_no_opina() {
    let mut w = Mundo::nuevo();
    let (h, abrir) = w.cargar(Duration::from_millis(120));
    let privado = Arc::downgrade(&w.m.paginas.borrow()[0].privado);
    assert!(w.tree.handle_back_for_test(false, false));
    w.asentar();
    let motivo = cancelada(CancelReason::ScopeDismounted);
    // En un sistema muy cargado pudo vencer antes de salir.
    if h.outcome() != VENCIDA {
        assert_eq!(h.outcome(), motivo);
        std::thread::sleep(Duration::from_millis(150));
        w.asentar();
        assert_eq!(h.outcome(), motivo, "pasó el plazo");
        assert_eq!(
            w.m.datos.snapshot_with_failure(),
            (ResourceState::Idle, None)
        );
    }
    assert!(w.pantalla().starts_with("Inicio"));
    w.m.paginas.borrow_mut().clear();
    drop(abrir);
    hasta("se suelta lo de la página", || privado.upgrade().is_none());
}

#[test]
fn un_plazo_lejano_no_retiene_a_la_pagina_que_se_fue() {
    let mut w = Mundo::nuevo();
    // Todos los workers ocupados: la carga de la página queda en cola.
    let ocupadas: Vec<_> = (0..8)
        .map(|_| {
            let (abrir, compuerta) = mpsc::channel::<()>();
            let r = Resource::<(), ()>::new();
            admitida(
                r.load_cancellable_in(&w.sesion, TaskOptions::default(), move |_| {
                    let _ = compuerta.recv();
                    Ok(())
                }),
            );
            (r, abrir)
        })
        .collect();
    let privado = {
        let paginas = w.m.paginas.borrow();
        let captura = Arc::clone(&paginas[0].privado);
        let admision =
            w.m.datos
                .load_cancellable_in(&w.sesion, plazo(HORA), move |_| {
                    drop(captura);
                    Ok("no llega".into())
                });
        assert!(paginas[0].scope.own_task(admitida(admision)));
        Arc::downgrade(&paginas[0].privado)
    };
    assert!(w.tree.handle_back_for_test(false, false));
    w.asentar();
    w.m.paginas.borrow_mut().clear();
    assert!(
        privado.upgrade().is_none(),
        "se suelta al salir, sin esperar un worker ni el plazo"
    );
    assert!(ocupadas.iter().all(|(r, _)| r.is_loading()));
}

#[test]
fn el_plazo_de_la_cuenta_anterior_no_toca_a_la_nueva() {
    let mut w = Mundo::nuevo();
    let (de_a, abrir) = w.cargar(Duration::from_millis(150));
    // A cierra sesión: tareas, páginas y datos.
    w.sesion.close(Duration::ZERO);
    assert!(w.m.nav.reset_to("inicio"));
    w.asentar();
    w.m.datos.reset();
    // Entra B, con recurso nuevo (ASYNC-005) y una operación que dura más que
    // el plazo de A.
    w.sesion = default_executor().unwrap().open_session();
    let de_b = Datos::new();
    let (abrir_b, compuerta) = mpsc::channel::<()>();
    let tarea_b = admitida(de_b.load_cancellable_in(&w.sesion, plazo(HORA), move |_| {
        let _ = compuerta.recv();
        Ok("QA_ACCOUNT_B".into())
    }));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(tarea_b.outcome(), None, "el plazo de A no vence a B");
    drop(abrir);
    hasta("retorna A", || de_a.is_finished());
    drop(abrir_b);
    hasta("termina B", || tarea_b.is_finished());
    w.asentar();
    assert_eq!(
        de_b.snapshot_with_failure(),
        (ResourceState::Ready("QA_ACCOUNT_B".into()), None)
    );
    assert_eq!(
        w.m.datos.snapshot_with_failure(),
        (ResourceState::Idle, None)
    );
}

#[test]
fn reintentar_despues_de_vencer_vuelve_a_mostrar_la_carga() {
    let mut w = Mundo::nuevo();
    let (h, abrir) = w.cargar(CORTO);
    w.atender_hasta("TimedOut");
    drop(abrir);
    hasta("retorna", || h.is_finished());
    // `is_finished` puede adelantarse a que el recurso suelte su lugar.
    hasta("se libera", || w.m.datos.start() && w.m.datos.cancel());
    let (h, abrir) = w.cargar(HORA);
    w.atender_hasta("(Loading, None)");
    drop(abrir);
    w.atender_hasta("(Ready(\"tardía\"), None)");
    assert_eq!(h.outcome(), Some(TaskOutcome::Completed));
}

#[test]
fn cien_apps_creadas_y_destruidas_no_dejan_nada() {
    let mut privados = Vec::new();
    let mut nucleos = Vec::new();
    let mut tareas = Vec::new();
    for i in 0..100 {
        let mut w = Mundo::nuevo();
        // Una de cada dos vence; las otras se van con el plazo sin cumplir.
        let vence = i % 2 == 0;
        let (h, abrir) = w.cargar(if vence {
            Duration::from_millis(2)
        } else {
            HORA
        });
        if vence {
            w.atender_hasta("TimedOut");
            assert_eq!(w.m.datos.failure(), Some(TaskFailure::TimedOut));
        }
        nucleos.push(w.m.datos.state().downgrade());
        privados.push(Arc::downgrade(&w.m.paginas.borrow()[0].privado));
        drop(abrir);
        drop(w);
        tareas.push(h);
    }
    hasta("terminan", || tareas.iter().all(TaskHandle::is_finished));
    hasta("se sueltan los recursos", || {
        nucleos.iter().all(|n| n.upgrade().is_none())
    });
    hasta("se sueltan las capturas", || {
        privados.iter().all(|p| p.upgrade().is_none())
    });
}
