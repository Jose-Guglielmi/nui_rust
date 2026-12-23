//! 014-B3.1: cerrar la sesión de tareas y cambiar de cuenta con operaciones que no
//! terminan. Los pasos son los del hilo de la interfaz: `close(0)`, `switch_session` y
//! frames. Todo lo trabado se suelta **después** de comprobar lo que importa. Datos
//! sintéticos.

mod cuentas_014b23;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use cuentas_014b23::*;
use engine::state::binding::bind_text;
use engine::state::{
    Admission, Computed, Resource, ResourceState, SessionHandle, TaskHandle, TaskOptions,
    default_executor,
};
use ui::nav::Navigator;

type Pedidos = Resource<String, String>;

const TOPE: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Cuenta {
    nombre: &'static str,
    pedidos: Pedidos,
}

/// La cuenta que muestra la página; una nueva, con sus propios recursos, en cada ingreso.
type Vigente = Rc<RefCell<Option<Rc<Cuenta>>>>;

fn rutas(nav: &Navigator, vigente: &Vigente) {
    nav.route("ingreso", |ui, _| {
        let _ = ui.text("Ingresar").mount();
    });
    let vigente = Rc::clone(vigente);
    nav.route("pedidos", move |ui, _| {
        let cuenta = Rc::clone(vigente.borrow().as_ref().expect("hay cuenta"));
        let _ = ui.text(cuenta.nombre).mount();
        let texto = ui.text("").mount();
        let valor = Computed::new({
            let pedidos = cuenta.pedidos.clone();
            move || pedidos.value().unwrap_or_else(|| "sin pedidos".into())
        });
        bind_text(ui.tree_mut(), texto.id(), &valor);
        ui.scope().on_cleanup(move || drop(valor));
    });
    nav.start("ingreso");
}

fn sesion() -> SessionHandle {
    default_executor().expect("ejecutor").open_session()
}

/// Una carga que ignora la cancelación hasta soltar lo que devuelve. Ya está corriendo.
fn cargar_trabada(
    sesion: &SessionHandle,
    recurso: &Pedidos,
    respuesta: &'static str,
) -> (TaskHandle, mpsc::Sender<()>) {
    let (arranco, espera) = mpsc::channel();
    let (soltar, orden) = mpsc::channel::<()>();
    let admision = recurso.load_cancellable_in(sesion, TaskOptions::default(), move |_| {
        let _ = arranco.send(());
        let _ = orden.recv();
        Ok(respuesta.into())
    });
    let Admission::Accepted(tarea) = admision else {
        panic!("no se admitió");
    };
    espera.recv_timeout(TOPE).expect("arranca");
    (tarea, soltar)
}

/// Otro hilo dentro de un `update` del recurso, hasta soltar lo que devuelve.
fn retener(recurso: &Pedidos) -> (mpsc::Sender<()>, Arc<AtomicBool>, thread::JoinHandle<()>) {
    let (entro, espera) = mpsc::channel();
    let (soltar, orden) = mpsc::channel::<()>();
    let suelto = Arc::new(AtomicBool::new(false));
    let (estado, marca) = (recurso.state().clone(), Arc::clone(&suelto));
    let hilo = thread::spawn(move || {
        let _ = estado.update(|_| {
            let _ = entro.send(());
            // El tope hace fallar la prueba en lugar de colgarla.
            let _ = orden.recv_timeout(TOPE);
            marca.store(true, SeqCst);
        });
    });
    espera.recv_timeout(TOPE).expect("lo retiene");
    (soltar, suelto, hilo)
}

fn entrar(nav: &Navigator, vigente: &Vigente, nombre: &'static str, valor: &str) -> Rc<Cuenta> {
    let cuenta = Rc::new(Cuenta {
        nombre,
        ..Cuenta::default()
    });
    assert!(cuenta.pedidos.start() && cuenta.pedidos.resolve(valor.into()));
    let (sale, entra) = (Rc::clone(vigente), Rc::clone(vigente));
    let nueva = Rc::clone(&cuenta);
    assert!(nav.switch_session(
        "pedidos",
        move || drop(sale.take()),
        move || *entra.borrow_mut() = Some(nueva),
    ));
    cuenta
}

fn salir(nav: &Navigator, vigente: &Vigente) {
    let vigente = Rc::clone(vigente);
    assert!(nav.switch_session("ingreso", move || drop(vigente.take()), || ()));
}

/// Un mundo con Ana ya en su página.
fn con_ana() -> (Mundo, Navigator, Vigente, Rc<Cuenta>) {
    let vigente = Vigente::default();
    let mut nav = None;
    let mut mundo = Mundo::nuevo(Bucle::AtiendeAvisos, |n| {
        rutas(n, &vigente);
        nav = Some(n.clone());
    });
    let nav = nav.expect("navegador");
    mundo.asentar();
    let ana = entrar(&nav, &vigente, "Ana", "A-1 Café");
    mundo.asentar();
    assert!(
        mundo.pantalla().contains("A-1 Café"),
        "{}",
        mundo.pantalla()
    );
    (mundo, nav, vigente, ana)
}

/// Salir y entrar con otra cuenta sin que lo trabado de la primera se entere, y sin que
/// lo suyo, al destrabarse, llegue a la segunda.
#[test]
fn cambiar_de_cuenta_con_el_recurso_retenido_y_una_respuesta_pendiente() {
    let (mut mundo, nav, vigente, ana) = con_ana();
    let de_ana = sesion();
    let (tarea, responder) = cargar_trabada(&de_ana, &ana.pedidos, "A-2 tardío");
    let (soltar, suelto, hilo) = retener(&ana.pedidos);

    let informe = de_ana.close(Duration::ZERO);
    assert_eq!((informe.cancelled, informe.still_running), (1, 1));
    salir(&nav, &vigente);
    mundo.asentar();
    assert!(mundo.pantalla().contains("Ingresar"));
    let de_bruno = sesion();
    let bruno = entrar(&nav, &vigente, "Bruno", "B-1 Té");
    mundo.asentar();
    assert!(mundo.pantalla().contains("B-1 Té"), "{}", mundo.pantalla());
    let (carga, contestar) = cargar_trabada(&de_bruno, &bruno.pedidos, "B-2 Mate");
    drop(contestar);
    hasta("la carga nueva termina", || carga.is_finished());
    mundo.asentar();
    assert!(
        mundo.pantalla().contains("B-2 Mate"),
        "{}",
        mundo.pantalla()
    );
    assert!(
        !suelto.load(SeqCst),
        "todo eso, con el recurso de Ana retenido"
    );
    assert!(!tarea.is_finished(), "y su pedido todavía sin respuesta");

    drop(soltar);
    hilo.join().unwrap();
    drop(responder);
    hasta("retorna", || tarea.is_finished());
    mundo.asentar();
    assert!(mundo.pantalla().contains("B-2 Mate"));
    assert_eq!(mundo.frames_con("A-2"), 0, "lo tardío no se pintó nunca");
    assert_eq!(
        ana.pedidos.snapshot(),
        ResourceState::Ready("A-1 Café".into())
    );
    assert_eq!(de_bruno.close(TOPE).still_running, 0);
}

/// La página era dueña de la tarea: desmontarla tampoco espera al recurso.
#[test]
fn desmontar_la_pagina_duena_de_la_tarea_no_espera() {
    let vigente = Vigente::default();
    let mut nav = None;
    let entregar: Rc<RefCell<Option<TaskHandle>>> = Rc::default();
    let mut mundo = Mundo::nuevo(Bucle::AtiendeAvisos, |n| {
        rutas(n, &vigente);
        let entregar = Rc::clone(&entregar);
        n.route("detalle", move |ui, _| {
            let _ = ui.text("Detalle").mount();
            ui.scope().own_task(entregar.take().expect("hay tarea"));
        });
        nav = Some(n.clone());
    });
    let nav = nav.expect("navegador");
    mundo.asentar();
    let recurso = Pedidos::new();
    let de_ana = sesion();
    let (tarea, responder) = cargar_trabada(&de_ana, &recurso, "tardío");
    *entregar.borrow_mut() = Some(tarea);
    nav.push("detalle");
    mundo.asentar();
    assert!(mundo.pantalla().contains("Detalle"));
    let (soltar, suelto, hilo) = retener(&recurso);
    assert_eq!(de_ana.close(Duration::ZERO).still_running, 1);
    salir(&nav, &vigente);
    mundo.asentar();
    assert!(mundo.pantalla().contains("Ingresar"));
    assert!(!suelto.load(SeqCst), "se desmontó con el recurso retenido");
    drop(soltar);
    hilo.join().unwrap();
    hasta("sale de Loading", || {
        recurso.snapshot() == ResourceState::Idle
    });
    drop(responder);
    assert_eq!(de_ana.close(TOPE).still_running, 0);
}

/// Limpiar la cuenta sobre un recurso retenido no espera (014-B3.1.1; antes sí, y esta
/// prueba lo documentaba). Al volver ya no queda nada de la cuenta, y lo que escribía el
/// otro hilo no aparece después. Vale para `reset()` y para soltar el último `Resource`.
#[test]
fn la_limpieza_de_la_app_no_espera() {
    let _serie = en_serie();
    for limpiar in [
        (|recurso| {
            recurso.reset();
        }) as fn(Pedidos),
        drop,
    ] {
        let recurso = Pedidos::new();
        assert!(recurso.start() && recurso.resolve("A-1".into()));
        let clon = recurso.clone();
        let (soltar, suelto, hilo) = retener(&recurso);
        assert!(clon.reset(), "el primero en limpiar no espera");
        assert_eq!(clon.snapshot(), ResourceState::Idle);
        drop(clon);
        assert!(recurso.start(), "y el recurso queda utilizable");
        limpiar(recurso);
        assert!(!suelto.load(SeqCst), "todo eso con el escritor dentro");
        drop(soltar);
        hilo.join().unwrap();
    }
}

/// Cincuenta ingresos y salidas con una respuesta pendiente en cada uno.
#[test]
fn cincuenta_cambios_con_respuestas_tardias() {
    let (mut mundo, nav, vigente, mut actual) = con_ana();
    let mut pendientes = Vec::new();
    for vuelta in 0..50 {
        let de_quien_sale = sesion();
        let tardia = if vuelta % 2 == 0 {
            "A-9 tardío"
        } else {
            "B-9 tardío"
        };
        let (tarea, responder) = cargar_trabada(&de_quien_sale, &actual.pedidos, tardia);
        let informe = de_quien_sale.close(Duration::ZERO);
        assert_eq!((informe.cancelled, informe.still_running), (1, 1));
        salir(&nav, &vigente);
        mundo.asentar();
        let (nombre, valor) = if vuelta % 2 == 0 {
            ("Bruno", "B-1 Té")
        } else {
            ("Ana", "A-1 Café")
        };
        actual = entrar(&nav, &vigente, nombre, valor);
        mundo.asentar();
        assert!(mundo.pantalla().contains(valor), "vuelta {vuelta}");
        // Dos respuestas en vuelo como mucho: quedan workers para la siguiente.
        pendientes.push((tarea, responder));
        if pendientes.len() > 2 {
            let (tarea, responder) = pendientes.remove(0);
            drop(responder);
            hasta("retorna", || tarea.is_finished());
        }
    }
    for (tarea, responder) in pendientes {
        drop(responder);
        hasta("retorna", || tarea.is_finished());
    }
    mundo.asentar();
    assert_eq!(mundo.frames_con("tardío"), 0);
}
