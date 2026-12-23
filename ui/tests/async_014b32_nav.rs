//! 014-B3.2 — páginas cuyas limpiezas fallan, con el `Navigator` real.
//!
//! La app sigue después del pánico porque la prueba lo captura, como haría un contenedor.
//! Dos cuentas ficticias comparten el proceso: nada de una puede aparecer en la otra.

mod cuentas_014b23;
mod scope_014b32;

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cuentas_014b23::{Bucle, Mundo, en_serie};
use engine::state::{
    Computed, PersistCodec, Resource, ResourceState, SessionHandle, Signal, Store, TaskHandle,
    TaskOptions, TaskOutcome, bind_text, default_executor, install_default_executor, persist,
    persistence,
};
use scope_014b32::{Compuerta, TOPE, admitida, hasta};
use ui::nav::Navigator;

const POOL: engine::state::PoolConfig = engine::state::PoolConfig {
    workers: 4,
    queue_capacity: 4_096,
    legacy_threads: 0,
};

type Pedidos = Resource<String, String>;

/// Lo que comparten las páginas de la app.
#[derive(Clone)]
struct Tienda {
    cuenta: Signal<Option<char>>,
    pedidos: Pedidos,
    sesion: Rc<RefCell<Option<SessionHandle>>>,
    /// Cada carga iniciada, con la cuenta que la pidió.
    cargas: Rc<RefCell<Vec<(char, TaskHandle)>>>,
    /// Recursos propios de cada página, que la app conserva.
    propios: Rc<RefCell<Vec<Pedidos>>>,
    responde: Arc<Compuerta>,
    /// Limpiezas que corrieron.
    cerradas: Rc<RefCell<Vec<String>>>,
    /// Páginas cuya limpieza falla.
    falla: Rc<RefCell<Vec<&'static str>>>,
    /// Al cerrarse, una página pide otra navegación.
    al_cerrar: Rc<RefCell<BTreeMap<String, &'static str>>>,
    disco: Arc<Mutex<BTreeMap<String, u32>>>,
    borrador: Rc<Cell<u32>>,
    montajes: Rc<Cell<usize>>,
}

impl Tienda {
    fn pedir(&self, recurso: &Pedidos) -> TaskHandle {
        let cuenta = self.cuenta.get().unwrap();
        let responde = Arc::clone(&self.responde);
        let sesion = self.sesion.borrow().clone().unwrap();
        let tarea =
            admitida(
                recurso.load_cancellable_in(&sesion, TaskOptions::default(), move |_| {
                    responde.pasar();
                    Ok(format!("DATOS-{cuenta}"))
                }),
            );
        self.cargas.borrow_mut().push((cuenta, tarea.clone()));
        tarea
    }

    fn entrar(&self, cuenta: char) {
        *self.sesion.borrow_mut() = Some(default_executor().unwrap().open_session());
        self.cuenta.set(Some(cuenta));
    }

    fn salir(&self) {
        if let Some(sesion) = self.sesion.take() {
            let _ = sesion.close(Duration::ZERO);
        }
        self.cuenta.set(None);
        self.pedidos.reset();
        self.propios.borrow_mut().drain(..).for_each(|p| {
            p.reset();
        });
    }
}

struct App {
    mundo: Mundo,
    nav: Navigator,
    t: Tienda,
}

impl App {
    fn nueva() -> Self {
        let serie = en_serie();
        let _ = install_default_executor(POOL);
        let t = Tienda {
            cuenta: Signal::new(None),
            pedidos: Pedidos::new(),
            sesion: Rc::default(),
            cargas: Rc::default(),
            propios: Rc::default(),
            responde: Arc::default(),
            cerradas: Rc::default(),
            falla: Rc::default(),
            al_cerrar: Rc::default(),
            disco: Arc::default(),
            borrador: Rc::default(),
            montajes: Rc::default(),
        };
        let mundo = Mundo::con_serie(serie, Bucle::AtiendeAvisos, |nav| {
            nav.route("ingreso", |ui, _| {
                let _ = ui.text("Ingresar").mount();
            });
            for ruta in ["inicio", "clientes", "pedidos", "detalle"] {
                let (t, nav_) = (t.clone(), nav.clone());
                nav.route(ruta, move |ui, _| pagina(ui, ruta, &t, &nav_));
            }
            nav.start("ingreso");
        });
        Self {
            nav: mundo.nav.clone(),
            mundo,
            t,
        }
    }

    /// Entra con la cuenta y abre estas páginas.
    fn con_paginas(cuenta: char, paginas: &[&str]) -> Self {
        let mut app = Self::nueva();
        app.t.entrar(cuenta);
        app.nav.replace(paginas[0]);
        for pagina in &paginas[1..] {
            app.nav.push(*pagina);
        }
        assert_eq!(app.frames(), None);
        assert_eq!(app.pila(), paginas);
        app
    }

    fn fallan(&self, paginas: &[&'static str]) {
        *self.t.falla.borrow_mut() = paginas.to_vec();
    }

    /// Frames hasta asentarse. Un pánico no detiene la app: devuelve el primero.
    fn frames(&mut self) -> Option<String> {
        let mut primero = None;
        for _ in 0..50 {
            match catch_unwind(AssertUnwindSafe(|| self.mundo.asentar())) {
                Ok(_) => return primero,
                Err(panico) => {
                    let texto = panico.downcast_ref::<String>().cloned();
                    primero = primero.or(Some(texto.unwrap_or_default()));
                }
            }
        }
        panic!("no deja de fallar");
    }

    fn pila(&self) -> Vec<String> {
        self.nav.stack().get()
    }

    fn cerradas(&self) -> Vec<String> {
        self.t.cerradas.take()
    }

    fn cambiar_a(&self, cuenta: char) {
        let (sale, entra) = (self.t.clone(), self.t.clone());
        assert!(self.nav.switch_session(
            "inicio",
            move || sale.salir(),
            move || entra.entrar(cuenta)
        ));
    }

    /// Llegan las respuestas tardías y la app las atiende.
    fn responder(&mut self) {
        self.t.responde.abrir();
        let cargas = self.t.cargas.borrow().clone();
        hasta("terminan", || cargas.iter().all(|(_, t)| t.is_finished()));
        assert_eq!(self.frames(), None);
    }

    fn sin_rastro_de(&self, cuenta: char) {
        let dato = format!("DATOS-{cuenta}");
        assert_eq!(self.mundo.frames_con(&dato), 0, "{:?}", self.mundo.frames);
        assert!(!self.mundo.pantalla().contains(&dato));
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.t.responde.abrir();
    }
}

fn pagina(ui: &mut ui::ui_context::UiContext, ruta: &'static str, t: &Tienda, nav: &Navigator) {
    t.montajes.set(t.montajes.get() + 1);
    let _ = ui.text(format!("[{ruta}]")).mount();
    let texto = Computed::new({
        let (cuenta, pedidos) = (t.cuenta.clone(), t.pedidos.clone());
        move || match pedidos.snapshot() {
            ResourceState::Ready(datos) => format!("{:?} {datos}", cuenta.get()),
            _ => format!("{:?}", cuenta.get()),
        }
    });
    let linea = ui.text("").mount();
    bind_text(ui.tree_mut(), linea.id(), &texto);
    let scope = ui.scope().clone();
    scope.on_cleanup(move || drop(texto));
    // Una carga compartida por las páginas y dos propias, una en un componente.
    let propio = Pedidos::new();
    t.propios.borrow_mut().push(propio.clone());
    scope.own_task(t.pedir(&t.pedidos));
    scope.own_task(t.pedir(&propio));
    let componente = scope.child();
    let otro = Pedidos::new();
    t.propios.borrow_mut().push(otro.clone());
    componente.own_task(t.pedir(&otro));
    // Un borrador propio de la página.
    let store = Store::new(0_u32);
    let (lee, escribe) = (Arc::clone(&t.disco), Arc::clone(&t.disco));
    scope.own_persist(persist(
        &store,
        PersistCodec {
            load: Box::new(move || lee.lock().unwrap().get(ruta).copied()),
            save: Box::new(move |v| {
                escribe.lock().unwrap().insert(ruta.into(), *v);
            }),
        },
    ));
    t.borrador.set(t.borrador.get() + 1);
    let borrador = t.borrador.get();
    store.dispatch(|v| *v = borrador);
    let (t, nav) = (t.clone(), nav.clone());
    componente.on_cleanup(move || {
        t.cerradas.borrow_mut().push(ruta.into());
        if let Some(destino) = t.al_cerrar.borrow_mut().remove(ruta) {
            nav.push(destino);
        }
        let mut fallan = t.falla.borrow_mut();
        if let Some(n) = fallan.iter().position(|f| *f == ruta) {
            fallan.remove(n);
            drop(fallan);
            panic!("falla {ruta}");
        }
    });
}

/// La página del tope es la única visible.
fn visible(app: &App, ruta: &str) {
    let instancias = app.nav.mounted_instances();
    assert_eq!(instancias.len(), app.pila().len());
    assert_eq!(app.nav.current().as_deref(), Some(ruta));
    assert!(app.mundo.pantalla().contains(&format!("[{ruta}]")));
}

#[test]
fn n01_volver_de_una_pagina_que_falla_muestra_la_anterior() {
    let mut app = App::con_paginas('A', &["inicio", "pedidos"]);
    app.fallan(&["pedidos"]);
    assert!(app.nav.pop());
    assert_eq!(app.frames().as_deref(), Some("falla pedidos"));
    assert_eq!(app.pila(), ["inicio"]);
    visible(&app, "inicio");
    assert_eq!(app.cerradas(), ["pedidos"]);
    // Y se puede seguir navegando.
    app.nav.push("detalle");
    assert_eq!(app.frames(), None);
    visible(&app, "detalle");
}

/// Lo que publica `stack()` ya no incluye la página cerrada, aunque nadie pinte otro frame.
#[test]
fn n02_la_pila_publicada_no_conserva_la_pagina_que_fallo() {
    let mut app = App::con_paginas('A', &["inicio", "pedidos"]);
    app.fallan(&["pedidos"]);
    app.nav.pop();
    let salio = catch_unwind(AssertUnwindSafe(|| app.mundo.frame()));
    assert!(salio.is_err());
    assert_eq!(app.pila(), ["inicio"]);
    app.frames();
}

#[test]
fn n03_reemplazar_una_pagina_que_falla_abre_el_destino() {
    let mut app = App::con_paginas('A', &["inicio", "pedidos"]);
    app.fallan(&["pedidos"]);
    app.nav.replace("detalle");
    assert_eq!(app.frames().as_deref(), Some("falla pedidos"));
    assert_eq!(app.pila(), ["inicio", "detalle"]);
    visible(&app, "detalle");
    assert_eq!(app.cerradas(), ["pedidos"]);
}

#[test]
fn n04_reemplazar_la_raiz_que_falla_no_deja_la_app_vacia() {
    let mut app = App::con_paginas('A', &["inicio"]);
    app.fallan(&["inicio"]);
    app.nav.replace("clientes");
    assert_eq!(app.frames().as_deref(), Some("falla inicio"));
    assert_eq!(app.pila(), ["clientes"]);
    visible(&app, "clientes");
}

#[test]
fn n05_reset_to_cierra_todas_en_la_misma_pasada() {
    let mut app = App::con_paginas('A', &["inicio", "clientes", "pedidos", "detalle"]);
    app.fallan(&["detalle", "clientes"]);
    assert!(app.nav.reset_to("ingreso"));
    let salio = catch_unwind(AssertUnwindSafe(|| app.mundo.frame()));
    assert_eq!(
        salio.unwrap_err().downcast_ref::<String>().unwrap(),
        "falla detalle"
    );
    // De arriba abajo, y ninguna queda para después.
    assert_eq!(app.cerradas(), ["detalle", "pedidos", "clientes", "inicio"]);
    assert!(app.nav.mounted_instances().is_empty());
    assert_eq!(app.frames(), None);
    assert_eq!(app.pila(), ["ingreso"]);
}

/// Lo que piden las páginas que se cierran en un cambio de raíz no se aplica.
#[test]
fn n06_una_pagina_que_se_cierra_no_navega_en_la_cuenta_nueva() {
    let mut app = App::con_paginas('A', &["inicio", "pedidos"]);
    app.fallan(&["pedidos"]);
    let pide = [("pedidos", "detalle"), ("inicio", "clientes")];
    let pide = pide.map(|(de, a)| (de.to_owned(), a));
    *app.t.al_cerrar.borrow_mut() = BTreeMap::from(pide);
    app.cambiar_a('B');
    assert_eq!(app.frames().as_deref(), Some("falla pedidos"));
    assert_eq!(app.pila(), ["inicio"]);
    assert_eq!(app.t.cuenta.get(), Some('B'));
}

/// En una navegación normal, en cambio, lo pedido se aplica después.
#[test]
fn n07_una_pagina_que_navega_al_cerrarse_y_falla() {
    let mut app = App::con_paginas('A', &["inicio", "pedidos"]);
    app.fallan(&["pedidos"]);
    app.t
        .al_cerrar
        .borrow_mut()
        .insert("pedidos".into(), "detalle");
    app.nav.replace("clientes");
    assert_eq!(app.frames().as_deref(), Some("falla pedidos"));
    assert_eq!(app.pila(), ["inicio", "clientes", "detalle"]);
    visible(&app, "detalle");
}

/// El escenario obligatorio: A con tres páginas y solicitudes, una limpieza que falla, el
/// cambio de cuenta y las respuestas tardías.
#[test]
fn n08_cambio_de_cuenta_con_una_pagina_que_falla() {
    for falla in ["inicio", "clientes", "pedidos"] {
        let mut app = App::con_paginas('A', &["inicio", "clientes", "pedidos"]);
        assert_eq!(app.t.cargas.borrow().len(), 9);
        app.fallan(&[falla]);
        app.mundo.frames.clear();
        app.cambiar_a('B');
        assert_eq!(app.frames(), Some(format!("falla {falla}")));
        // Todas las de A quedaron canceladas, también las de las otras páginas.
        let cargas = app.t.cargas.borrow().clone();
        let de_a: Vec<_> = cargas.iter().filter(|(c, _)| *c == 'A').collect();
        assert_eq!(de_a.len(), 9);
        for (_, tarea) in de_a {
            hasta("se decide", || tarea.outcome().is_some());
            assert!(matches!(tarea.outcome(), Some(TaskOutcome::Cancelled(_))));
        }
        app.responder();
        assert_eq!(app.pila(), ["inicio"]);
        assert_eq!(app.t.cuenta.get(), Some('B'));
        assert_eq!(app.t.pedidos.value().as_deref(), Some("DATOS-B"));
        app.sin_rastro_de('A');
        assert_eq!(app.nav.switch_failure(), None);
    }
}

#[test]
fn n09_todas_las_paginas_fallan_al_cambiar_de_cuenta() {
    let mut app = App::con_paginas('A', &["inicio", "clientes", "pedidos", "detalle"]);
    app.fallan(&["inicio", "clientes", "pedidos", "detalle"]);
    app.mundo.frames.clear();
    app.cambiar_a('B');
    assert_eq!(app.frames().as_deref(), Some("falla detalle"));
    app.responder();
    assert_eq!(app.pila(), ["inicio"]);
    app.sin_rastro_de('A');
}

/// Mientras la app no vuelva a pintar, nada de B se ejecuta: ni su acción ni su página.
#[test]
fn n10_en_la_pasada_que_falla_no_entra_la_cuenta_nueva() {
    let mut app = App::con_paginas('A', &["inicio", "pedidos"]);
    app.fallan(&["pedidos"]);
    let montajes = app.t.montajes.get();
    app.cambiar_a('B');
    assert!(catch_unwind(AssertUnwindSafe(|| app.mundo.frame())).is_err());
    assert_eq!(app.t.cuenta.get(), Some('A'), "todavía no salió");
    assert_eq!(app.t.montajes.get(), montajes);
    assert!(app.nav.mounted_instances().is_empty());
    assert_eq!(app.frames(), None);
    assert_eq!(app.t.cuenta.get(), Some('B'));
}

/// Un pánico en `clear` no se confunde con el de una página: falla cerrado, como antes.
#[test]
fn n11_un_panico_al_limpiar_la_cuenta_sigue_fallando_cerrado() {
    let mut app = App::con_paginas('A', &["inicio", "pedidos"]);
    app.fallan(&["pedidos"]);
    let entra = app.t.clone();
    assert!(
        app.nav
            .switch_session("inicio", || panic!("clear"), move || entra.entrar('B'))
    );
    assert!(app.frames().is_some());
    assert_eq!(
        app.nav.switch_failure(),
        Some(ui::nav::SwitchFailure::Panicked)
    );
    assert_eq!(app.pila(), ["ingreso"]);
    assert_ne!(app.t.cuenta.get(), Some('B'));
}

#[test]
fn n12_restaurar_paginas_sobre_una_que_falla() {
    let mut app = App::con_paginas('A', &["inicio", "pedidos"]);
    app.fallan(&["pedidos", "inicio"]);
    let paginas = ["clientes", "detalle"].map(|r| (r.to_owned(), String::new(), 0));
    let paginas = paginas.into_iter().zip(70..).map(|(p, n)| (p.0, p.1, n));
    app.nav.restore_pages(paginas.collect());
    assert_eq!(app.frames().as_deref(), Some("falla pedidos"));
    assert_eq!(app.pila(), ["clientes", "detalle"]);
    assert_eq!(app.nav.page_instances(), [70, 71]);
    assert_eq!(app.cerradas(), ["pedidos", "inicio"]);
}

#[test]
fn n13_rutas_repetidas() {
    let mut app = App::con_paginas('A', &["inicio", "detalle", "detalle", "detalle"]);
    app.fallan(&["detalle", "detalle"]);
    app.nav.pop();
    app.nav.pop();
    assert_eq!(app.frames().as_deref(), Some("falla detalle"));
    assert_eq!(app.pila(), ["inicio", "detalle"]);
    assert_eq!(app.cerradas(), ["detalle", "detalle"]);
    visible(&app, "detalle");
}

/// El borrador de cada página se guarda aunque falle la limpieza de otra.
#[test]
fn n14_los_borradores_se_guardan() {
    let mut app = App::con_paginas('A', &["inicio", "clientes", "pedidos"]);
    app.fallan(&["pedidos", "clientes"]);
    app.nav.reset_to("ingreso");
    assert!(app.frames().is_some());
    let _ = persistence::flush_with_timeout(TOPE);
    let disco = app.t.disco.lock().unwrap().clone();
    assert_eq!(disco["inicio"], 1);
    assert_eq!(disco["clientes"], 2);
    assert_eq!(disco["pedidos"], 3);
}

/// Una pantalla abierta mucho tiempo no acumula las cargas que ya respondieron.
#[test]
fn n15_mil_navegaciones_no_dejan_tareas_ni_scopes() {
    let mut app = App::con_paginas('A', &["inicio"]);
    app.t.responde.abrir();
    for n in 0..1_000 {
        let ruta = ["clientes", "pedidos", "detalle"][n % 3];
        match n % 4 {
            0 | 1 => app.nav.push(ruta),
            2 => app.nav.replace(ruta),
            _ => {
                app.nav.pop();
                app.nav.pop();
            }
        }
        if n % 50 == 0 {
            app.fallan(&[ruta]);
        }
        app.frames();
        app.t.cargas.borrow_mut().retain(|(_, t)| !t.is_finished());
        app.t.propios.borrow_mut().retain(|p| p.is_loading());
    }
    app.nav.reset_to("ingreso");
    app.frames();
    app.responder();
    // La app de la prueba conserva su señal: solo quedan sus propios observadores.
    assert_eq!(app.t.pedidos.state().subscriber_count(), 0);
    assert_eq!(app.t.cuenta.subscriber_count(), 0);
    assert_eq!(app.pila(), ["ingreso"]);
}

/// Cien cambios de cuenta con respuestas pendientes y limpiezas que fallan.
#[test]
fn n16_cien_cambios_de_cuenta_con_fallas() {
    let mut app = App::con_paginas('A', &["inicio", "pedidos"]);
    let cuentas = ['A', 'B', 'C'];
    for n in 1..=100 {
        let (sale, entra) = (cuentas[(n - 1) % 3], cuentas[n % 3]);
        if n % 2 == 0 {
            app.fallan(&["pedidos"]);
        }
        app.mundo.frames.clear();
        app.cambiar_a(entra);
        assert_eq!(app.frames().is_some(), n % 2 == 0);
        app.nav.push("pedidos");
        assert_eq!(app.frames(), None);
        assert!(app.mundo.pantalla().contains(&format!("{:?}", Some(entra))));
        app.sin_rastro_de(sale);
        app.t.cargas.borrow_mut().retain(|(c, _)| *c == entra);
    }
    app.responder();
    assert_eq!(app.t.pedidos.value().as_deref(), Some("DATOS-B"));
}
