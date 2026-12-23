//! 014-B3.1.1: `Navigator::switch_session` con los recursos de la cuenta que sale todavía
//! tomados por otros hilos. La app comparte sus recursos entre cuentas y los limpia con
//! `reset()`, o los estrena en cada ingreso. En ningún caso el hilo de la interfaz espera,
//! y ningún frame muestra datos de otra cuenta. Datos sintéticos.
//!
//! La prueba de que no espera es de orden: el cambio termina antes de soltar lo retenido.

mod cuentas_014b23;

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use cuentas_014b23::*;
use engine::state::binding::bind_text;
use engine::state::{
    Admission, Computed, Resource, ResourceState, SessionHandle, TaskHandle, TaskOptions,
    act_as_ui_thread, default_executor,
};
use ui::nav::Navigator;

const TOPE: Duration = Duration::from_secs(10);
/// Los del ejecutor del proceso, sin configurarlo.
const WORKERS: usize = 4;

/// Traba la próxima comparación de un [`Lote`] hasta soltar el emisor.
struct Freno {
    armado: AtomicBool,
    llego: mpsc::Sender<()>,
    orden: Mutex<mpsc::Receiver<()>>,
}

/// Lo que devuelve el servidor para una cuenta.
#[derive(Clone)]
struct Lote {
    cuenta: usize,
    freno: Option<Arc<Freno>>,
}

impl PartialEq for Lote {
    fn eq(&self, otro: &Self) -> bool {
        if let Some(freno) = &self.freno
            && freno.armado.swap(false, SeqCst)
        {
            let _ = freno.llego.send(());
            let _ = freno.orden.lock().unwrap().recv_timeout(TOPE);
        }
        self.cuenta == otro.cuenta
    }
}

impl fmt::Debug for Lote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Lote({})", self.cuenta)
    }
}

fn lote(cuenta: usize) -> Lote {
    Lote {
        cuenta,
        freno: None,
    }
}

type Datos = Resource<Lote, String>;

/// Recursos y derivados de la app, comunes a todas las cuentas.
struct Tienda {
    clientes: Datos,
    pedidos: Datos,
    perfil: Datos,
    saludo: Computed<String>,
    total: Computed<i64>,
}

impl Tienda {
    fn nueva() -> Rc<Self> {
        let (clientes, pedidos, perfil) = (Datos::new(), Datos::new(), Datos::new());
        let saludo = {
            let perfil = perfil.clone();
            Computed::new(move || match perfil.value() {
                Some(l) => format!("Hola {}", CUENTAS[l.cuenta].marcador),
                None => "Hola".into(),
            })
        };
        let total = {
            let pedidos = pedidos.clone();
            Computed::new(move || match pedidos.value() {
                Some(l) => CUENTAS[l.cuenta].pedidos.iter().map(|(_, n)| n).sum(),
                None => 0,
            })
        };
        Rc::new(Self {
            clientes,
            pedidos,
            perfil,
            saludo,
            total,
        })
    }

    fn todos(&self) -> [&Datos; 3] {
        [&self.clientes, &self.pedidos, &self.perfil]
    }
}

fn describir(estado: &ResourceState<Lote, String>) -> String {
    match estado {
        ResourceState::Ready(l) => {
            let c = &CUENTAS[l.cuenta];
            let pedidos: Vec<_> = c.pedidos.iter().map(|(id, _)| *id).collect();
            format!("{} {} [{}]", c.marcador, c.cliente, pedidos.join(","))
        }
        otro => format!("sin datos: {}", matches!(otro, ResourceState::Loading)),
    }
}

/// La app, el hilo que hace de interfaz y lo que se cobró.
struct Caso {
    mundo: Mundo,
    nav: Navigator,
    tienda: Rc<Tienda>,
    sesion: Rc<RefCell<Option<SessionHandle>>>,
    /// Tareas de las que es dueña la próxima página que se monte.
    de_la_pagina: Rc<RefCell<Vec<TaskHandle>>>,
    activa: Rc<Cell<Option<usize>>>,
    /// Este hilo cuenta como el de la interfaz: no ejecuta destructores de los recursos.
    _ui: Box<dyn Any>,
}

impl Caso {
    fn nuevo() -> Self {
        let serie = en_serie();
        let tienda = Tienda::nueva();
        let de_la_pagina: Rc<RefCell<Vec<TaskHandle>>> = Rc::default();
        let mundo = Mundo::con_serie(serie, Bucle::AtiendeAvisos, |nav| {
            nav.route("ingreso", |ui, _| {
                let _ = ui.text("Ingresar").mount();
            });
            for ruta in ["inicio", "detalle"] {
                let (tienda, tareas) = (Rc::clone(&tienda), Rc::clone(&de_la_pagina));
                nav.route(ruta, move |ui, _| {
                    let saludo = ui.text("").mount();
                    bind_text(ui.tree_mut(), saludo.id(), &tienda.saludo);
                    let recurso =
                        [&tienda.clientes, &tienda.pedidos][usize::from(ruta == "detalle")];
                    let local = Computed::new({
                        let recurso = recurso.clone();
                        move || describir(&recurso.snapshot())
                    });
                    let texto = ui.text("").mount();
                    bind_text(ui.tree_mut(), texto.id(), &local);
                    let importe = Computed::new({
                        let total = tienda.total.clone();
                        move || format!("Total {}", total.get())
                    });
                    let texto = ui.text("").mount();
                    bind_text(ui.tree_mut(), texto.id(), &importe);
                    ui.scope().on_cleanup(move || drop((local, importe)));
                    for tarea in tareas.borrow_mut().drain(..) {
                        ui.scope().own_task(tarea);
                    }
                });
            }
            nav.start("ingreso");
        });
        Self {
            nav: mundo.nav.clone(),
            mundo,
            tienda,
            sesion: Rc::default(),
            de_la_pagina,
            activa: Rc::default(),
            _ui: Box::new(act_as_ui_thread()),
        }
    }

    fn sesion(&self) -> SessionHandle {
        self.sesion.borrow().clone().expect("hay sesión")
    }

    /// El cambio de cuenta como lo haría una app. Lo llama el hilo de la interfaz.
    fn cambiar(&self, a: Option<usize>) {
        if let Some(anterior) = self.sesion.borrow_mut().take() {
            let _ = anterior.close(Duration::ZERO);
        }
        let (tienda, sesion, activa) = (
            Rc::clone(&self.tienda),
            Rc::clone(&self.sesion),
            Rc::clone(&self.activa),
        );
        let sale = Rc::clone(&self.activa);
        let limpiar = move || {
            sale.set(None);
            for r in tienda.todos() {
                r.reset();
            }
        };
        let entrar = move || {
            if a.is_some() {
                *sesion.borrow_mut() = Some(default_executor().unwrap().open_session());
            }
            activa.set(a);
        };
        let ruta = ["ingreso", "inicio"][usize::from(a.is_some())];
        assert!(self.nav.switch_session(ruta, limpiar, entrar));
    }

    /// Pide los tres recursos de la cuenta activa y espera a que lleguen.
    fn cargar_todo(&mut self) {
        let cuenta = self.activa.get().expect("hay cuenta");
        for r in self.tienda.todos() {
            admitida(
                r.load_cancellable_in(&self.sesion(), TaskOptions::default(), move |_| {
                    Ok(lote(cuenta))
                }),
            );
        }
        for r in self.tienda.todos() {
            hasta("carga", || {
                r.snapshot() == ResourceState::Ready(lote(cuenta))
            });
        }
        self.asentar();
    }

    /// Un frame. Lo pintado no muestra otra cuenta que la activa en ese momento, ni un
    /// total que no sea el suyo.
    #[track_caller]
    fn frame(&mut self) -> bool {
        let activa = self.activa.get();
        let otro = self.mundo.frame();
        let total_de = |n: usize| -> i64 { CUENTAS[n].pedidos.iter().map(|(_, n)| n).sum() };
        for frame in self.mundo.frames.drain(..) {
            for (n, cuenta) in CUENTAS.iter().enumerate() {
                if activa != Some(n) {
                    let ajeno = frame.contains(cuenta.marcador)
                        || cuenta.pedidos.iter().any(|(id, _)| frame.contains(id));
                    assert!(!ajeno, "con {activa:?} se pintó {frame}");
                }
            }
            for total in frame.split('|').filter_map(|t| t.strip_prefix("Total ")) {
                let total: i64 = total.parse().unwrap();
                assert!(
                    total == 0 || Some(total) == activa.map(total_de),
                    "con {activa:?}: {frame}"
                );
            }
        }
        // Lo que cobraría el botón ahora mismo.
        let cobro = self.tienda.pedidos.value().map(|l| l.cuenta);
        assert!(
            cobro.is_none() || cobro == self.activa.get(),
            "cobra a {cobro:?}"
        );
        otro
    }

    /// Frames hasta estabilizarse.
    #[track_caller]
    fn asentar(&mut self) {
        for _ in 0..5_000 {
            if !self.frame() {
                return;
            }
        }
        panic!("la app no deja de pedir frames");
    }

    fn pantalla(&self) -> String {
        self.mundo.pantalla()
    }

    fn entrar_y_cargar(&mut self, cuenta: usize) {
        self.cambiar(Some(cuenta));
        self.asentar();
        self.cargar_todo();
        assert!(self.pantalla().contains(CUENTAS[cuenta].marcador));
    }
}

fn admitida(admision: Admission) -> TaskHandle {
    match admision {
        Admission::Accepted(tarea) | Admission::Replaced(tarea) => tarea,
        Admission::Rejected(motivo) => panic!("no se admitió: {motivo:?}"),
    }
}

/// Otro hilo escribiendo el recurso, con un dato de `cuenta` por publicar.
struct Retenido {
    soltar: mpsc::Sender<()>,
    suelto: Arc<AtomicBool>,
    hilo: thread::JoinHandle<bool>,
}

impl Retenido {
    fn nuevo(recurso: &Datos, cuenta: usize) -> Self {
        let (entro, espera) = mpsc::channel();
        let (soltar, orden) = mpsc::channel::<()>();
        let suelto = Arc::new(AtomicBool::new(false));
        let (estado, marca) = (recurso.state().clone(), Arc::clone(&suelto));
        let hilo = thread::spawn(move || {
            estado
                .update(|valor| {
                    let _ = entro.send(());
                    // El tope hace fallar la prueba en lugar de colgarla.
                    let _ = orden.recv_timeout(TOPE);
                    marca.store(true, SeqCst);
                    *valor = ResourceState::Ready(lote(cuenta));
                })
                .is_some()
        });
        espera.recv_timeout(TOPE).expect("lo retiene");
        Self {
            soltar,
            suelto,
            hilo,
        }
    }

    fn sigue(&self) -> bool {
        !self.suelto.load(SeqCst)
    }

    /// Lo suelta. `true` si su escritura se aplicó.
    fn terminar(self) -> bool {
        drop(self.soltar);
        self.hilo.join().unwrap()
    }
}

/// Respuesta de `cuenta` que no llega hasta soltar lo que devuelve. Ya está corriendo.
fn respuesta_trabada(
    sesion: &SessionHandle,
    recurso: &Datos,
    cuenta: usize,
) -> (TaskHandle, mpsc::Sender<()>) {
    let (arranco, espera) = mpsc::channel();
    let (soltar, orden) = mpsc::channel::<()>();
    let tarea = admitida(
        recurso.load_cancellable_in(sesion, TaskOptions::default(), move |_| {
            let _ = arranco.send(());
            let _ = orden.recv();
            Ok(lote(cuenta))
        }),
    );
    espera.recv_timeout(TOPE).expect("arranca");
    (tarea, soltar)
}

/// El escenario completo: entrar como A, retener y consultar, salir, entrar como B, y
/// recién entonces soltar todo lo de A.
#[test]
fn salir_y_entrar_con_un_recurso_retenido_y_una_respuesta_pendiente() {
    let mut caso = Caso::nuevo();
    caso.entrar_y_cargar(0);
    let retenido = Retenido::nuevo(&caso.tienda.pedidos, 0);
    let (tarea, responder) = respuesta_trabada(&caso.sesion(), &caso.tienda.perfil, 0);

    caso.cambiar(None);
    caso.asentar();
    assert!(caso.pantalla().contains("Ingresar"));
    assert!(retenido.sigue(), "salir no esperó");
    caso.cambiar(Some(1));
    caso.asentar();
    assert!(retenido.sigue(), "entrar no esperó");
    // Lo que no comparte con la respuesta de A carga ya; el perfil, cuando ella vuelva.
    for r in [&caso.tienda.clientes, &caso.tienda.pedidos] {
        admitida(r.load_cancellable_in(&caso.sesion(), TaskOptions::default(), |_| Ok(lote(1))));
        hasta("carga", || r.snapshot() == ResourceState::Ready(lote(1)));
    }
    caso.asentar();
    assert!(caso.pantalla().contains("782"), "{}", caso.pantalla());
    assert!(retenido.sigue(), "con el recurso de A todavía retenido");

    assert!(!retenido.terminar(), "lo de A no se aplica");
    caso.asentar();
    drop(responder);
    hasta("retorna", || tarea.is_finished());
    caso.asentar();
    assert!(!caso.pantalla().contains(A));
    caso.cargar_todo();
    assert!(caso.pantalla().contains(B));
    assert!(caso.pantalla().contains("Total 5000"));
}

/// A, B, C, A… con los tres recursos retenidos en cada cambio. Todo se suelta al final.
#[test]
fn treinta_cambios_con_los_tres_recursos_retenidos() {
    let mut caso = Caso::nuevo();
    let mut retenidos = Vec::new();
    for cambio in 0..30 {
        let cuenta = cambio % 3;
        caso.entrar_y_cargar(cuenta);
        for r in caso.tienda.todos() {
            retenidos.push(Retenido::nuevo(r, cuenta));
        }
        if cambio % 5 == 4 {
            caso.cambiar(None);
            caso.asentar();
            assert!(caso.pantalla().contains("Ingresar"));
        }
        assert!(retenidos.iter().all(Retenido::sigue), "cambio {cambio}");
        // Los más viejos terminan con otra cuenta en pantalla.
        while retenidos.len() > 9 {
            assert!(!retenidos.remove(0).terminar() || cambio < 3);
            caso.asentar();
        }
    }
    caso.cambiar(None);
    caso.asentar();
    for retenido in retenidos {
        assert!(!retenido.terminar());
        caso.asentar();
    }
    for r in caso.tienda.todos() {
        assert_eq!(r.snapshot(), ResourceState::Idle);
    }
}

/// Quien retiene no es un `update`: es la comparación de un valor de la app.
#[test]
fn cambiar_de_cuenta_durante_una_comparacion_lenta() {
    let mut caso = Caso::nuevo();
    caso.entrar_y_cargar(0);
    let (llego, avisos) = mpsc::channel();
    let (soltar, orden) = mpsc::channel::<()>();
    let freno = Arc::new(Freno {
        armado: AtomicBool::new(false),
        llego,
        orden: Mutex::new(orden),
    });
    let mut lento = lote(0);
    lento.freno = Some(Arc::clone(&freno));
    caso.tienda.pedidos.reset();
    assert!(caso.tienda.pedidos.start() && caso.tienda.pedidos.resolve(lento));
    caso.asentar();
    freno.armado.store(true, SeqCst);
    let senal = caso.tienda.pedidos.state().clone();
    let hilo = thread::spawn(move || senal.set(ResourceState::Ready(lote(2))));
    avisos.recv_timeout(TOPE).expect("está comparando");
    caso.cambiar(Some(1));
    caso.asentar();
    caso.cargar_todo();
    assert!(caso.pantalla().contains(B));
    drop(soltar);
    assert!(!hilo.join().unwrap(), "no se aplica");
    caso.asentar();
    assert_eq!(
        caso.tienda.pedidos.snapshot(),
        ResourceState::Ready(lote(1))
    );
}

/// La página abierta es dueña de su consulta y nadie cerró la sesión: desmontarla no
/// espera, y BACK no la recupera.
#[test]
fn desmontar_paginas_con_su_consulta_y_el_recurso_retenidos() {
    let mut caso = Caso::nuevo();
    caso.entrar_y_cargar(0);
    let (tarea, responder) = respuesta_trabada(&caso.sesion(), &caso.tienda.clientes, 0);
    caso.de_la_pagina.borrow_mut().push(tarea.clone());
    caso.nav.push("detalle");
    caso.asentar();
    assert!(caso.pantalla().contains("A-001"));
    let retenido = Retenido::nuevo(&caso.tienda.clientes, 0);
    // La sesión sigue abierta: el único que cancela es el desmontaje.
    let sesion = caso.sesion.borrow_mut().take();
    caso.cambiar(Some(1));
    caso.asentar();
    assert!(retenido.sigue(), "ni desmontar ni limpiar esperaron");
    assert!(!caso.nav.pop(), "BACK no tiene a dónde volver");
    caso.asentar();
    assert!(!retenido.terminar());
    drop(responder);
    hasta("retorna", || tarea.is_finished());
    caso.asentar();
    caso.cargar_todo();
    assert!(caso.pantalla().contains(B));
    assert_eq!(sesion.unwrap().close(TOPE).still_running, 0);
}

/// Los cuatro workers siguen con respuestas de A: B entra, ve su pantalla neutral y carga
/// cuando hay capacidad.
#[test]
fn cambiar_de_cuenta_con_todos_los_workers_ocupados() {
    let mut caso = Caso::nuevo();
    caso.entrar_y_cargar(0);
    let otros: Vec<Datos> = (0..8).map(|_| Datos::new()).collect();
    let trabadas: Vec<_> = otros
        .iter()
        .take(WORKERS)
        .map(|r| respuesta_trabada(&caso.sesion(), r, 0))
        .collect();
    let retenido = Retenido::nuevo(&caso.tienda.clientes, 0);
    caso.cambiar(Some(1));
    caso.asentar();
    let carga = admitida(caso.tienda.clientes.load_cancellable_in(
        &caso.sesion(),
        TaskOptions::default(),
        |_| Ok(lote(1)),
    ));
    for _ in 0..20 {
        caso.frame();
    }
    assert!(!carga.is_finished() && retenido.sigue());
    assert_eq!(caso.tienda.clientes.snapshot(), ResourceState::Loading);
    for (tarea, responder) in trabadas {
        drop(responder);
        hasta("retorna", || tarea.is_finished());
    }
    hasta("B carga", || carga.is_finished());
    assert!(!retenido.terminar());
    caso.cargar_todo();
    assert!(caso.pantalla().contains(B));
}

/// Recursos nuevos en cada ingreso: soltar el último dueño en `limpiar`, y con él la
/// página, tampoco espera; y lo que quedaba en curso no publica.
#[test]
fn soltar_los_recursos_de_la_cuenta_con_un_escritor_dentro() {
    let mut caso = Caso::nuevo();
    caso.cambiar(Some(0));
    caso.asentar();
    let propio: Rc<RefCell<Option<Datos>>> = Rc::new(RefCell::new(Some(Datos::new())));
    let senal = {
        let r = propio.borrow();
        let r = r.as_ref().unwrap();
        assert!(r.start() && r.resolve(lote(0)));
        r.state().clone()
    };
    let (tarea, responder) = {
        let r = propio.borrow();
        respuesta_trabada(&caso.sesion(), r.as_ref().unwrap(), 0)
    };
    let retenido = Retenido::nuevo(propio.borrow().as_ref().unwrap(), 0);
    let suelto = Rc::clone(&propio);
    let activa = Rc::clone(&caso.activa);
    let limpiar = move || {
        activa.set(None);
        drop(suelto.take());
    };
    assert!(caso.nav.switch_session("ingreso", limpiar, || ()));
    caso.asentar();
    assert!(propio.borrow().is_none() && retenido.sigue());
    assert!(caso.pantalla().contains("Ingresar"));
    assert!(
        retenido.terminar(),
        "es una escritura de quien tiene la señal"
    );
    drop(responder);
    hasta("retorna", || tarea.is_finished());
    hasta("sale de Loading", || senal.get() != ResourceState::Loading);
    caso.asentar();
}

/// Ni el estado, ni la tarea, ni la causa del fallo nombran a la cuenta.
#[test]
fn los_diagnosticos_no_llevan_datos_de_la_cuenta() {
    let mut caso = Caso::nuevo();
    caso.entrar_y_cargar(0);
    caso.tienda.perfil.state().mark_sensitive();
    let retenido = Retenido::nuevo(&caso.tienda.perfil, 0);
    let tarea = admitida(caso.tienda.pedidos.load_cancellable_in(
        &caso.sesion(),
        TaskOptions::default(),
        |_| panic!("clave de {A}"),
    ));
    hasta("falla", || tarea.is_finished());
    let causa = format!("{:?}", caso.tienda.pedidos.failure());
    assert!(!causa.contains(A), "{causa}");
    caso.cambiar(None);
    caso.asentar();
    assert!(retenido.sigue());
    assert!(caso.tienda.perfil.state().is_sensitive(), "lo sigue siendo");
    assert_eq!(caso.tienda.pedidos.failure(), None);
    assert!(!retenido.terminar());
    caso.asentar();
}
