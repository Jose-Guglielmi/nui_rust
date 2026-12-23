//! 014-B3.2, ASYNC-008 — un `Scope` conserva las tareas que puede tener que cancelar, y
//! ninguna más.
//!
//! El orden entre hilos lo fijan compuertas y barreras, nunca una pausa. Datos sintéticos.

mod scope_014b32;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Barrier, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use engine::state::executor::test_support::{self, PauseGate, PausePoint};
use engine::state::{
    Admission, CancelReason, Computed, Interrupted, PersistCodec, Resource, ResourceState, Signal,
    StateRuntime, Store, TaskHandle, TaskOptions, TaskOutcome, act_as_ui_thread, bind_text,
    drain_ui, persist, persistence,
};
use engine::taffy::Style;
use engine::tree::{Paint, WidgetId, WidgetTree};
use scope_014b32::{Compuerta, TOPE, Testigo, Turno, admitida, hasta, turno};
use ui::list::KeyedList;
use ui::scope::Scope;

type Carga = Resource<u32, String>;
type Fila = (u32, TaskHandle, Carga, Arc<Compuerta>);

const DESMONTADO: TaskOutcome =
    TaskOutcome::Cancelled(Interrupted::Cancelled(CancelReason::ScopeDismounted));

/// Una pantalla abierta.
struct Pantalla {
    turno: Turno,
    tree: WidgetTree,
    scope: Scope,
    /// La app conserva sus recursos: soltar el último cancela sus cargas.
    cargas: RefCell<Vec<Carga>>,
}

impl Pantalla {
    fn nueva() -> Self {
        let tree = WidgetTree::new();
        let scope = Scope::new();
        scope.bind(&tree).unwrap();
        Self {
            turno: turno(),
            tree,
            scope,
            cargas: RefCell::default(),
        }
    }

    fn carga(&self) -> Carga {
        let carga = Carga::new();
        self.cargas.borrow_mut().push(carga.clone());
        carga
    }

    fn cargar(&self, trabajo: impl FnOnce() -> Result<u32, String> + Send + 'static) -> TaskHandle {
        self.cargar_en(&self.carga(), TaskOptions::default(), trabajo)
    }

    /// Sin registrarla.
    fn cargar_en(
        &self,
        carga: &Carga,
        opciones: TaskOptions,
        trabajo: impl FnOnce() -> Result<u32, String> + Send + 'static,
    ) -> TaskHandle {
        admitida(carga.load_cancellable_in(&self.turno.sesion, opciones, move |_| trabajo()))
    }

    /// Una tarea que ya empezó y no termina hasta que se abra la compuerta.
    fn ocupada(&self, carga: &Carga, opciones: TaskOptions) -> (TaskHandle, Arc<Compuerta>) {
        let compuerta = Arc::new(Compuerta::default());
        let (aviso, empezo) = mpsc::channel();
        let paso = Arc::clone(&compuerta);
        let tarea = self.cargar_en(carga, opciones, move || {
            aviso.send(()).unwrap();
            paso.pasar();
            Ok(7)
        });
        empezo.recv_timeout(TOPE).expect("empezó");
        (tarea, compuerta)
    }

    fn retenidas(&self) -> usize {
        self.scope.stats().tasks
    }

    /// Nadie toca el scope, ni pinta, ni registra otra tarea: se vacía solo.
    #[track_caller]
    fn se_vacia_sola(&self) {
        hasta("el scope sigue reteniendo tareas", || self.retenidas() == 0);
    }

    fn desmontar(&mut self) {
        self.scope.dismount(&mut self.tree);
    }
}

fn vence_en(ms: u64) -> TaskOptions {
    TaskOptions {
        deadline: Some(Duration::from_millis(ms)),
    }
}

/// El resultado se ve junto con el estado de su recurso, que puede estar publicando otro
/// hilo.
#[track_caller]
fn resultado(tarea: &TaskHandle) -> TaskOutcome {
    hasta("tiene resultado", || tarea.outcome().is_some());
    tarea.outcome().unwrap()
}

fn venci(tarea: &TaskHandle) -> bool {
    resultado(tarea) == TaskOutcome::Cancelled(Interrupted::DeadlineExceeded)
}

// ---- Cada forma de terminar ----

#[test]
fn t01_una_tarea_exitosa_se_suelta_sola() {
    let p = Pantalla::nueva();
    let (tarea, compuerta) = p.ocupada(&p.carga(), TaskOptions::default());
    assert!(p.scope.own_task(tarea.clone()));
    assert_eq!(p.retenidas(), 1, "en curso: hay que poder cancelarla");
    compuerta.abrir();
    p.se_vacia_sola();
    assert_eq!(resultado(&tarea), TaskOutcome::Completed);
}

#[test]
fn t02_una_tarea_fallida_se_suelta_sola() {
    let p = Pantalla::nueva();
    let compuerta = Arc::new(Compuerta::default());
    let paso = Arc::clone(&compuerta);
    let tarea = p.cargar(move || {
        paso.pasar();
        Err("sin red".into())
    });
    assert!(p.scope.own_task(tarea.clone()));
    assert_eq!(p.retenidas(), 1);
    compuerta.abrir();
    p.se_vacia_sola();
    assert_eq!(resultado(&tarea), TaskOutcome::Failed);
}

#[test]
fn t03_una_tarea_que_entra_en_panico_se_suelta_sola() {
    let p = Pantalla::nueva();
    let compuerta = Arc::new(Compuerta::default());
    let paso = Arc::clone(&compuerta);
    let tarea = p.cargar(move || {
        paso.pasar();
        panic!("pánico pedido en la tarea")
    });
    assert!(p.scope.own_task(tarea.clone()));
    assert_eq!(p.retenidas(), 1);
    compuerta.abrir();
    p.se_vacia_sola();
    assert!(matches!(resultado(&tarea), TaskOutcome::Panicked(_)));
}

#[test]
fn t04_una_tarea_cancelada_se_suelta_aunque_siga_corriendo() {
    let p = Pantalla::nueva();
    let (tarea, compuerta) = p.ocupada(&p.carga(), TaskOptions::default());
    assert!(p.scope.own_task(tarea.clone()));
    assert!(tarea.cancel());
    // La soltó este mismo hilo al fijar el resultado.
    assert_eq!(p.retenidas(), 0);
    assert!(!tarea.is_finished(), "su closure sigue ocupando el worker");
    compuerta.abrir();
    hasta("retorna", || tarea.is_finished());
}

#[test]
fn t05_cancelar_el_recurso_suelta_la_tarea() {
    let p = Pantalla::nueva();
    let carga = Carga::new();
    let (tarea, compuerta) = p.ocupada(&carga, TaskOptions::default());
    p.scope.own_task(tarea.clone());
    assert!(carga.cancel());
    p.se_vacia_sola();
    compuerta.abrir();
}

#[test]
fn t06_reiniciar_el_recurso_suelta_la_tarea() {
    let p = Pantalla::nueva();
    let carga = Carga::new();
    let (tarea, compuerta) = p.ocupada(&carga, TaskOptions::default());
    p.scope.own_task(tarea);
    let _ = carga.reset();
    p.se_vacia_sola();
    compuerta.abrir();
}

#[test]
fn t07_una_tarea_vencida_mientras_corre_se_suelta_sola() {
    let p = Pantalla::nueva();
    let (tarea, compuerta) = p.ocupada(&p.carga(), vence_en(150));
    p.scope.own_task(tarea.clone());
    p.se_vacia_sola();
    assert!(venci(&tarea));
    assert!(!tarea.is_finished(), "ignora el plazo");
    compuerta.abrir();
}

#[test]
fn t08_una_tarea_vencida_en_cola_se_suelta_sola() {
    let p = Pantalla::nueva();
    let ocupadas: Vec<_> = (0..4)
        .map(|_| p.ocupada(&p.carga(), TaskOptions::default()))
        .collect();
    let corrio = Arc::new(AtomicUsize::new(0));
    let cuenta = Arc::clone(&corrio);
    let tarea = p.cargar_en(&p.carga(), vence_en(30), move || {
        cuenta.fetch_add(1, SeqCst);
        Ok(1)
    });
    p.scope.own_task(tarea.clone());
    p.se_vacia_sola();
    assert!(venci(&tarea));
    ocupadas.iter().for_each(|(_, c)| c.abrir());
    hasta("terminan", || {
        ocupadas.iter().all(|(t, _)| t.is_finished()) && tarea.is_finished()
    });
    assert_eq!(corrio.load(SeqCst), 0);
}

#[test]
fn t09_cerrar_la_sesion_suelta_todas() {
    let p = Pantalla::nueva();
    let (corriendo, compuerta) = p.ocupada(&p.carga(), TaskOptions::default());
    p.scope.own_task(corriendo);
    for _ in 0..50 {
        let paso = Arc::clone(&compuerta);
        p.scope.own_task(p.cargar(move || {
            paso.pasar();
            Ok(1)
        }));
    }
    assert_eq!(p.retenidas(), 51);
    p.turno.sesion.close(Duration::ZERO);
    p.se_vacia_sola();
    compuerta.abrir();
}

/// Una carga pendiente que otra reemplaza no llega a correr nunca.
#[test]
fn t10_una_pendiente_reemplazada_se_suelta() {
    let p = Pantalla::nueva();
    let carga = Carga::new();
    let (activa, compuerta) = p.ocupada(&carga, TaskOptions::default());
    p.scope.own_task(activa);
    for _ in 0..100 {
        p.scope
            .own_task(p.cargar_en(&carga, TaskOptions::default(), || Ok(2)));
        assert!(p.retenidas() <= 2, "la activa y la última pendiente");
    }
    compuerta.abrir();
    p.se_vacia_sola();
}

#[test]
fn t11_una_carga_rechazada_no_deja_nada() {
    let p = Pantalla::nueva();
    p.turno.sesion.close(Duration::ZERO);
    let carga = Carga::new();
    let admision = carga.load_cancellable_in(&p.turno.sesion, TaskOptions::default(), |_| Ok(1));
    assert!(matches!(admision, Admission::Rejected(_)));
    assert_eq!(p.retenidas(), 0);
    assert_eq!(carga.snapshot(), ResourceState::Idle);
}

// ---- Cuándo termina respecto del registro ----

#[test]
fn t12_terminada_antes_de_registrarla_no_se_guarda() {
    let p = Pantalla::nueva();
    let tarea = p.cargar(|| Ok(1));
    hasta("termina", || tarea.is_finished());
    assert!(p.scope.own_task(tarea), "el scope sigue montado");
    assert_eq!(p.retenidas(), 0);
}

/// El resultado llega entre guardar el handle y pedirle a la tarea que avise.
#[test]
fn t13_termina_durante_el_registro() {
    let _gancho = test_support::pool_serial_guard();
    let p = Pantalla::nueva();
    for vencida in [false, true] {
        let opciones = if vencida {
            vence_en(150)
        } else {
            TaskOptions::default()
        };
        let (tarea, compuerta) = p.ocupada(&p.carga(), opciones);
        let puerta = PauseGate::new();
        test_support::install(PausePoint::OwnTask, Arc::clone(&puerta));
        let en_medio = thread::spawn({
            let tarea = tarea.clone();
            let compuerta = Arc::clone(&compuerta);
            move || {
                puerta.wait_reached();
                if !vencida {
                    compuerta.abrir();
                }
                hasta("tiene resultado", || tarea.outcome().is_some());
                puerta.release();
            }
        });
        assert!(p.scope.own_task(tarea.clone()));
        test_support::clear();
        en_medio.join().unwrap();
        assert_eq!(p.retenidas(), 0, "nadie más iba a retirarla");
        compuerta.abrir();
        hasta("retorna", || tarea.is_finished());
    }
}

#[test]
fn t14_termina_justo_despues_de_registrarla() {
    let p = Pantalla::nueva();
    for _ in 0..500 {
        let salida = Arc::new(Barrier::new(2));
        let en_la_tarea = Arc::clone(&salida);
        let tarea = p.cargar(move || {
            en_la_tarea.wait();
            Ok(1)
        });
        salida.wait();
        assert!(p.scope.own_task(tarea));
    }
    p.se_vacia_sola();
}

#[test]
fn t15_registrar_dos_veces_la_misma_no_la_duplica() {
    let mut p = Pantalla::nueva();
    let (tarea, compuerta) = p.ocupada(&p.carga(), TaskOptions::default());
    for _ in 0..5 {
        assert!(p.scope.own_task(tarea.clone()));
        assert_eq!(p.retenidas(), 1);
    }
    p.desmontar();
    assert_eq!(tarea.outcome(), Some(DESMONTADO));
    compuerta.abrir();
}

// ---- Tareas compartidas ----

#[test]
fn t16_dos_scopes_duenos_de_la_misma_tarea() {
    let mut p = Pantalla::nueva();
    let (uno, mut otro) = (p.scope.child(), p.scope.child());
    let (tarea, compuerta) = p.ocupada(&p.carga(), TaskOptions::default());
    uno.own_task(tarea.clone());
    otro.own_task(tarea.clone());
    assert_eq!((uno.stats().tasks, otro.stats().tasks), (1, 1));
    // El primero que se desmonta la cancela, y el otro deja de tenerla.
    otro.dismount(&mut p.tree);
    assert_eq!(tarea.outcome(), Some(DESMONTADO));
    assert_eq!(uno.stats().tasks, 0);
    compuerta.abrir();
}

#[test]
fn t17_dos_scopes_con_tareas_del_mismo_recurso() {
    let mut p = Pantalla::nueva();
    let (mut uno, otro) = (p.scope.child(), p.scope.child());
    let carga = Carga::new();
    let (activa, compuerta) = p.ocupada(&carga, TaskOptions::default());
    let pendiente = p.cargar_en(&carga, TaskOptions::default(), || Ok(8));
    uno.own_task(activa.clone());
    otro.own_task(pendiente.clone());
    uno.dismount(&mut p.tree);
    assert_eq!(activa.outcome(), Some(DESMONTADO));
    assert_eq!(otro.stats().tasks, 1, "la suya sigue pendiente");
    compuerta.abrir();
    hasta("publica la segunda", || carga.value() == Some(8));
    hasta("se suelta", || otro.stats().tasks == 0);
    assert_eq!(resultado(&pendiente), TaskOutcome::Completed);
}

/// Una tarea larga registrada por muchas filas efímeras no las acumula.
#[test]
fn t18_una_tarea_larga_registrada_en_muchos_scopes_efimeros() {
    let p = Pantalla::nueva();
    let (tarea, compuerta) = p.ocupada(&p.carga(), TaskOptions::default());
    p.scope.own_task(tarea.clone());
    for _ in 0..1_000 {
        // Se suelta sin desmontar: no cancela.
        Scope::new().own_task(tarea.clone());
    }
    assert_eq!(tarea.outcome(), None);
    assert_eq!(p.retenidas(), 1);
    compuerta.abrir();
    p.se_vacia_sola();
}

// ---- Volumen ----

#[test]
fn t19_diez_mil_cargas_en_una_pantalla_abierta() {
    let mut p = Pantalla::nueva();
    let vivos = Arc::new(AtomicUsize::new(0));
    let mut maximo = 0;
    for n in 0..10_000_u32 {
        let testigo = Testigo::nuevo(&vivos, None);
        p.scope.own_task(p.cargar(move || {
            drop(testigo);
            if n % 3 == 0 {
                Err("falla".into())
            } else {
                Ok(n)
            }
        }));
        maximo = maximo.max(p.retenidas());
        if n % 64 == 63 {
            p.se_vacia_sola();
            p.cargas.borrow_mut().clear();
        }
    }
    p.se_vacia_sola();
    assert!(maximo <= 64, "retuvo {maximo}");
    assert_eq!(vivos.load(SeqCst), 0);
    p.desmontar();
}

#[test]
fn t20_un_pico_de_tareas_simultaneas_vuelve_a_cero() {
    let p = Pantalla::nueva();
    let compuerta = Arc::new(Compuerta::default());
    let tareas: Vec<_> = (0..5_000)
        .map(|_| {
            let paso = Arc::clone(&compuerta);
            let tarea = p.cargar(move || {
                paso.pasar();
                Ok(1)
            });
            p.scope.own_task(tarea.clone());
            tarea
        })
        .collect();
    assert_eq!(p.retenidas(), 5_000);
    // Terminan en cualquier orden.
    for tarea in tareas.iter().skip(1).step_by(2) {
        tarea.cancel();
    }
    assert_eq!(p.retenidas(), 2_500);
    compuerta.abrir();
    p.se_vacia_sola();
}

// ---- Desmontar ----

#[test]
fn t21_desmontar_cancela_todas_las_vivas_y_ninguna_publica() {
    let mut p = Pantalla::nueva();
    let compuerta = Arc::new(Compuerta::default());
    let hijo = p.scope.child();
    let nieto = hijo.child();
    let cargas: Vec<_> = (0..300)
        .map(|n| {
            let carga = Carga::new();
            let paso = Arc::clone(&compuerta);
            let tarea = p.cargar_en(&carga, TaskOptions::default(), move || {
                paso.pasar();
                Ok(n)
            });
            [&p.scope, &hijo, &nieto][n as usize % 3].own_task(tarea.clone());
            (tarea, carga)
        })
        .collect();
    p.desmontar();
    assert!(cargas.iter().all(|(t, _)| t.outcome() == Some(DESMONTADO)));
    assert_eq!(nieto.stats().tasks + hijo.stats().tasks + p.retenidas(), 0);
    compuerta.abrir();
    hasta("terminan", || cargas.iter().all(|(t, _)| t.is_finished()));
    assert!(cargas.iter().all(|(_, c)| c.value().is_none()));
}

#[test]
fn t22_desmontar_dos_veces() {
    let mut p = Pantalla::nueva();
    let (tarea, compuerta) = p.ocupada(&p.carga(), TaskOptions::default());
    p.scope.own_task(tarea.clone());
    p.desmontar();
    p.desmontar();
    assert_eq!(p.scope.try_dismount(&mut p.tree), Ok(()));
    assert_eq!(tarea.outcome(), Some(DESMONTADO));
    compuerta.abrir();
}

#[test]
fn t23_registrar_despues_de_desmontar_la_cancela_en_el_acto() {
    let mut p = Pantalla::nueva();
    let carga = Carga::new();
    let (tarea, compuerta) = p.ocupada(&carga, TaskOptions::default());
    p.desmontar();
    assert!(!p.scope.own_task(tarea.clone()));
    assert_eq!(tarea.outcome(), Some(DESMONTADO));
    assert_eq!(p.retenidas(), 0);
    compuerta.abrir();
    hasta("retorna", || tarea.is_finished());
    assert_eq!(carga.value(), None);
}

#[test]
fn t24_registrar_durante_una_limpieza_la_cancela() {
    let mut p = Pantalla::nueva();
    let (tarea, compuerta) = p.ocupada(&p.carga(), TaskOptions::default());
    let aceptada = Rc::new(Cell::new(None));
    p.scope.on_cleanup({
        let (scope, tarea, aceptada) = (p.scope.clone(), tarea.clone(), Rc::clone(&aceptada));
        move || aceptada.set(Some(scope.own_task(tarea)))
    });
    p.desmontar();
    assert_eq!(aceptada.get(), Some(false));
    assert_eq!(tarea.outcome(), Some(DESMONTADO));
    compuerta.abrir();
}

/// Un scope que nace en una limpieza es independiente del que se desmonta.
#[test]
fn t25_una_limpieza_crea_otro_scope() {
    let mut p = Pantalla::nueva();
    let nuevo: Rc<RefCell<Option<Scope>>> = Rc::default();
    let otro_arbol = Rc::new(RefCell::new(WidgetTree::new()));
    let (tarea, compuerta) = p.ocupada(&p.carga(), TaskOptions::default());
    p.scope.on_cleanup({
        let (nuevo, tarea) = (Rc::clone(&nuevo), tarea.clone());
        let otro_arbol = Rc::clone(&otro_arbol);
        move || {
            let scope = Scope::new();
            scope.bind(&otro_arbol.borrow()).unwrap();
            assert!(scope.own_task(tarea));
            *nuevo.borrow_mut() = Some(scope);
        }
    });
    p.desmontar();
    let mut nuevo = nuevo.take().unwrap();
    assert_eq!((nuevo.stats().tasks, tarea.outcome()), (1, None));
    nuevo.dismount(&mut otro_arbol.borrow_mut());
    assert_eq!(tarea.outcome(), Some(DESMONTADO));
    compuerta.abrir();
}

/// Ni el aviso de una tarea ni el desmontaje esperan a una closure que ignora su
/// cancelación.
#[test]
fn t26_una_tarea_que_ignora_la_cancelacion_no_detiene_el_desmontaje() {
    let mut p = Pantalla::nueva();
    let carga = Carga::new();
    let (tarea, compuerta) = p.ocupada(&carga, TaskOptions::default());
    p.scope.own_task(tarea.clone());
    p.desmontar();
    // La compuerta sigue cerrada: si desmontar esperase, no se llegaría aquí.
    assert!(!tarea.is_finished());
    compuerta.abrir();
    hasta("retorna", || tarea.is_finished());
    assert_eq!(carga.value(), None);
}

#[test]
fn t27_desmontar_con_una_tarea_vencida_que_sigue_corriendo() {
    let mut p = Pantalla::nueva();
    let carga = Carga::new();
    let (tarea, compuerta) = p.ocupada(&carga, vence_en(150));
    p.scope.own_task(tarea.clone());
    p.se_vacia_sola();
    p.desmontar();
    assert!(venci(&tarea), "conserva su propio resultado");
    compuerta.abrir();
    hasta("retorna", || tarea.is_finished());
    assert_eq!(carga.value(), None);
}

/// El scope se suelta sin desmontar: no cancela, y a la tarea no le queda a quién avisar.
#[test]
fn t28_el_scope_desaparece_antes_de_que_termine() {
    let p = Pantalla::nueva();
    let carga = Carga::new();
    let (tarea, compuerta) = p.ocupada(&carga, TaskOptions::default());
    let scope = Scope::new();
    scope.own_task(tarea.clone());
    drop(scope);
    compuerta.abrir();
    hasta("termina", || tarea.is_finished());
    assert_eq!(carga.value(), Some(7));
}

// ---- Carreras con el desmontaje ----

/// Repite `vueltas` veces: una tarea en curso, su desmontaje y `otra` cosa, a la vez.
fn a_la_vez(
    vueltas: usize,
    otra: impl Fn(&TaskHandle, &Carga, &Compuerta) + Send + Sync + 'static,
) {
    let otra = Arc::new(otra);
    for _ in 0..vueltas {
        let mut p = Pantalla::nueva();
        let carga = Carga::new();
        let (tarea, compuerta) = p.ocupada(&carga, TaskOptions::default());
        p.scope.own_task(tarea.clone());
        let salida = Arc::new(Barrier::new(2));
        let hilo = thread::spawn({
            let (otra, salida) = (Arc::clone(&otra), Arc::clone(&salida));
            let (tarea, carga, compuerta) = (tarea.clone(), carga.clone(), Arc::clone(&compuerta));
            move || {
                salida.wait();
                otra(&tarea, &carga, &compuerta);
            }
        });
        salida.wait();
        p.desmontar();
        // Nadie abrió la compuerta en su nombre: si escapase, no tendría resultado nunca.
        let al_desmontar = resultado(&tarea);
        hilo.join().unwrap();
        compuerta.abrir();
        hasta("retorna", || tarea.is_finished());
        assert_eq!(resultado(&tarea), al_desmontar, "uno solo");
        assert_eq!(
            carga.value().is_some(),
            al_desmontar == TaskOutcome::Completed,
            "publica solo la que ganó: {al_desmontar:?}"
        );
        assert_eq!(p.retenidas(), 0);
    }
}

#[test]
fn t29_terminar_y_desmontar_a_la_vez() {
    a_la_vez(400, |_, _, compuerta| compuerta.abrir());
}

#[test]
fn t30_cancelar_y_desmontar_a_la_vez() {
    a_la_vez(400, |tarea, _, _| {
        tarea.cancel();
    });
}

#[test]
fn t31_reiniciar_el_recurso_y_desmontar_a_la_vez() {
    a_la_vez(400, |_, carga, _| {
        let _ = carga.reset();
    });
}

#[test]
fn t32_vencer_y_desmontar_a_la_vez() {
    for n in 0..120 {
        let mut p = Pantalla::nueva();
        let carga = Carga::new();
        let compuerta = Arc::new(Compuerta::default());
        let paso = Arc::clone(&compuerta);
        let plazo = Duration::from_micros(500 + n * 10);
        let opciones = TaskOptions {
            deadline: Some(plazo),
        };
        let desde = Instant::now();
        let tarea = p.cargar_en(&carga, opciones, move || {
            paso.pasar();
            Ok(1)
        });
        p.scope.own_task(tarea.clone());
        while desde.elapsed() < plazo {
            std::hint::spin_loop();
        }
        p.desmontar();
        let final_ = resultado(&tarea);
        assert!(final_ == DESMONTADO || venci(&tarea), "{final_:?}");
        compuerta.abrir();
        hasta("retorna", || tarea.is_finished());
        assert_eq!((carga.value(), p.retenidas()), (None, 0));
    }
}

#[test]
fn t33_cerrar_la_sesion_y_desmontar_a_la_vez() {
    for _ in 0..200 {
        let mut p = Pantalla::nueva();
        let compuerta = Arc::new(Compuerta::default());
        let tareas: Vec<_> = (0..20)
            .map(|_| {
                let paso = Arc::clone(&compuerta);
                let tarea = p.cargar(move || {
                    paso.pasar();
                    Ok(1)
                });
                p.scope.own_task(tarea.clone());
                tarea
            })
            .collect();
        let salida = Barrier::new(2);
        thread::scope(|hilos| {
            hilos.spawn(|| {
                salida.wait();
                p.turno.sesion.close(Duration::ZERO);
            });
            salida.wait();
            p.scope.dismount(&mut p.tree);
        });
        tareas.iter().for_each(|t| drop(resultado(t)));
        assert_eq!(p.retenidas(), 0);
        compuerta.abrir();
        hasta("retornan", || tareas.iter().all(TaskHandle::is_finished));
    }
}

/// Entre comprobar que puede publicar y hacerlo, la pantalla se desmonta.
#[test]
fn t34_publicar_despues_del_desmontaje() {
    let _gancho = test_support::pool_serial_guard();
    let mut p = Pantalla::nueva();
    let carga = Carga::new();
    let puerta = PauseGate::new();
    let (tarea, compuerta) = p.ocupada(&carga, TaskOptions::default());
    p.scope.own_task(tarea.clone());
    test_support::install(PausePoint::PublishAfterLatchCheck, Arc::clone(&puerta));
    compuerta.abrir();
    puerta.wait_reached();
    p.desmontar();
    test_support::clear();
    puerta.release();
    hasta("retorna", || tarea.is_finished());
    assert_eq!(tarea.outcome(), Some(DESMONTADO));
    assert_eq!(carga.value(), None);
}

// ---- No esperar a nadie (ASYNC-039) ----

/// Otro hilo escribe en el recurso y no termina: ni registrar, ni soltar, ni desmontar
/// esperan.
#[test]
fn t35_desmontar_con_un_escritor_retenido() {
    let mut p = Pantalla::nueva();
    let _ui = act_as_ui_thread();
    let carga = Carga::new();
    let (tarea, compuerta) = p.ocupada(&carga, TaskOptions::default());
    let escribe = Arc::new(Compuerta::default());
    let (aviso, dentro) = mpsc::channel();
    let escritor = thread::spawn({
        let (carga, escribe) = (carga.clone(), Arc::clone(&escribe));
        move || {
            carga.state().update(|_| {
                aviso.send(()).unwrap();
                escribe.pasar();
            });
        }
    });
    dentro.recv_timeout(TOPE).unwrap();
    assert!(p.scope.own_task(tarea.clone()));
    p.desmontar();
    // Se decidió sin esperarlo; se verá cuando el recurso quede libre.
    assert_eq!(p.retenidas(), 0);
    assert!(!escritor.is_finished(), "sigue escribiendo");
    escribe.abrir();
    compuerta.abrir();
    escritor.join().unwrap();
    hasta("retorna", || tarea.is_finished());
    assert_eq!(resultado(&tarea), DESMONTADO);
    assert_eq!(carga.value(), None);
}

/// Comparar dos estados es código de la app y corre con la señal tomada.
#[test]
fn t36_desmontar_durante_una_comparacion_lenta() {
    #[derive(Clone)]
    struct Lento(Arc<Compuerta>, mpsc::Sender<()>);
    impl PartialEq for Lento {
        fn eq(&self, _: &Self) -> bool {
            let _ = self.1.send(());
            self.0.pasar();
            false
        }
    }
    let mut p = Pantalla::nueva();
    let _ui = act_as_ui_thread();
    let compara = Arc::new(Compuerta::default());
    let (aviso, dentro) = mpsc::channel();
    let carga = Resource::<Lento, String>::new();
    let valor = Lento(Arc::clone(&compara), aviso);
    carga.state().set(ResourceState::Ready(valor.clone()));
    let escritor = thread::spawn({
        let carga = carga.clone();
        move || carga.state().set(ResourceState::Ready(valor))
    });
    dentro.recv_timeout(TOPE).unwrap();
    let compuerta = Arc::new(Compuerta::default());
    // Otra tarea del mismo scope: la que se cancela no comparte nada con ese recurso.
    let (tarea, otra) = p.ocupada(&p.carga(), TaskOptions::default());
    p.scope.own_task(tarea.clone());
    p.desmontar();
    assert_eq!(tarea.outcome(), Some(DESMONTADO));
    assert!(!escritor.is_finished());
    compara.abrir();
    otra.abrir();
    compuerta.abrir();
    escritor.join().unwrap();
}

/// Corre `desmontar` mientras otro hilo escribe en `senal` sin terminar. Devuelve si
/// terminó antes que el escritor.
fn sin_esperar_al_escritor<T: Clone + PartialEq + Send + Sync + 'static>(
    senal: &Signal<T>,
    desmontar: impl FnOnce(),
) -> bool {
    let escribe = Arc::new(Compuerta::default());
    let (aviso, dentro) = mpsc::channel();
    let escritor = thread::spawn({
        let (senal, escribe) = (senal.clone(), Arc::clone(&escribe));
        move || {
            senal.update(|_| {
                aviso.send(()).unwrap();
                escribe.pasar();
            });
        }
    });
    dentro.recv_timeout(TOPE).unwrap();
    // Si desmontar espera, el escritor termina solo a los pocos segundos y se nota.
    let relevo = thread::spawn({
        let escribe = Arc::clone(&escribe);
        move || {
            thread::park_timeout(Duration::from_secs(3));
            escribe.abrir();
        }
    });
    desmontar();
    let a_tiempo = !escritor.is_finished();
    relevo.thread().unpark();
    relevo.join().unwrap();
    escritor.join().unwrap();
    a_tiempo
}

/// Lo demás que posee una pantalla tampoco espera: suscripciones, enlaces del árbol y
/// derivados de la señal que otro hilo está escribiendo.
#[test]
fn t44_desmontar_suscripciones_y_enlaces_con_un_escritor_retenido() {
    let mut p = Pantalla::nueva();
    let _ui = act_as_ui_thread();
    let carga = Carga::new();
    let nodo = p.tree.create_widget(None, Style::default(), Paint::None);
    let hijo = p
        .tree
        .create_widget(Some(nodo), Style::default(), Paint::None);
    p.scope.own_in(&p.tree, hijo).unwrap();
    let texto = Computed::new({
        let carga = carga.clone();
        move || format!("{:?}", carga.snapshot())
    });
    bind_text(&mut p.tree, hijo, &texto);
    p.scope.own_subscription(carga.state().subscribe(|_| {}));
    p.scope.on_cleanup(move || drop(texto));
    let (tree, scope) = (&mut p.tree, &mut p.scope);
    assert!(sin_esperar_al_escritor(carga.state(), || {
        scope.dismount(tree)
    }));
    assert_eq!(carga.state().subscriber_count(), 0);
}

/// Un `Store` persistido que otro hilo está modificando.
#[test]
fn t45_desmontar_una_persistencia_con_un_escritor_retenido() {
    let mut p = Pantalla::nueva();
    let _ui = act_as_ui_thread();
    let store = Store::new(1_u32);
    let guardado = Arc::new(AtomicUsize::new(0));
    let destino = Arc::clone(&guardado);
    p.scope.own_persist(persist(
        &store,
        PersistCodec {
            load: Box::new(|| None),
            save: Box::new(move |v| destino.store(*v as usize, SeqCst)),
        },
    ));
    store.dispatch(|v| *v = 2);
    let (tree, scope) = (&mut p.tree, &mut p.scope);
    assert!(sin_esperar_al_escritor(store.signal(), || {
        scope.dismount(tree)
    }));
    let _ = persistence::flush_with_timeout(TOPE);
    assert_eq!(guardado.load(SeqCst), 2);
}

/// Con todos los workers ocupados, lo que estaba en cola no corre y suelta lo que capturó.
#[test]
fn t37_desmontar_con_todos_los_workers_ocupados() {
    let mut p = Pantalla::nueva();
    let ocupadas: Vec<_> = (0..4)
        .map(|_| p.ocupada(&p.carga(), TaskOptions::default()))
        .collect();
    let (corrieron, vivos) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let en_cola: Vec<_> = (0..200)
        .map(|_| {
            let (cuenta, testigo) = (Arc::clone(&corrieron), Testigo::nuevo(&vivos, None));
            let tarea = p.cargar(move || {
                drop(testigo);
                cuenta.fetch_add(1, SeqCst);
                Ok(1)
            });
            p.scope.own_task(tarea.clone());
            tarea
        })
        .collect();
    p.desmontar();
    assert!(en_cola.iter().all(|t| t.outcome() == Some(DESMONTADO)));
    assert!(
        ocupadas.iter().all(|(t, _)| t.outcome().is_none()),
        "no eran suyas"
    );
    ocupadas.iter().for_each(|(_, c)| c.abrir());
    hasta("se vacía la cola", || {
        en_cola.iter().all(TaskHandle::is_finished)
    });
    hasta("sueltan sus capturas", || vivos.load(SeqCst) == 0);
    assert_eq!(corrieron.load(SeqCst), 0);
}

// ---- Uso real ----

/// Al recibir una respuesta, la pantalla pide la siguiente: el registro no crece.
#[test]
fn t38_una_respuesta_inicia_la_carga_siguiente() {
    let mut p = Pantalla::nueva();
    let runtime = StateRuntime::new();
    let carga = Carga::new();
    p.scope
        .own_task(p.cargar_en(&carga, TaskOptions::default(), || Ok(0)));
    let mut recibidas = 0;
    // Lo que hace `on_frame`: atiende lo que llegó y pide lo que sigue.
    hasta("llega la última", || {
        drain_ui(&runtime, &mut p.tree);
        if carga.value() == Some(recibidas) {
            recibidas += 1;
            let n = recibidas;
            let siguiente = p.cargar_en(&carga, TaskOptions::default(), move || Ok(n));
            assert!(p.scope.own_task(siguiente));
            assert!(p.retenidas() <= 2, "{}", p.retenidas());
        }
        recibidas == 300
    });
    p.se_vacia_sola();
    p.desmontar();
}

/// Filas efímeras: quitar una mientras su carga termina no afecta a las demás.
#[test]
fn t39_quitar_una_fila_mientras_termina_su_carga() {
    let mut p = Pantalla::nueva();
    let contenedor = p.tree.create_widget(None, Style::default(), Paint::None);
    let mut lista: KeyedList<u32, WidgetId> = KeyedList::new(&p.scope);
    for vuelta in 0..100_u32 {
        let filas: Rc<RefCell<Vec<Fila>>> = Rc::default();
        let ids: Vec<u32> = (0..3).map(|n| vuelta * 10 + n).collect();
        lista.set_items(
            &mut p.tree,
            contenedor,
            &ids,
            |id| *id,
            |tree, scope, padre, id, _| {
                let carga = Carga::new();
                let compuerta = Arc::new(Compuerta::default());
                let paso = Arc::clone(&compuerta);
                let tarea = admitida(carga.load_cancellable_in(
                    &p.turno.sesion,
                    TaskOptions::default(),
                    move |_| {
                        paso.pasar();
                        Ok(1)
                    },
                ));
                assert!(scope.own_task(tarea.clone()));
                filas.borrow_mut().push((*id, tarea, carga, compuerta));
                let nodo = tree.create_widget(padre, Style::default(), Paint::None);
                scope.own_in(tree, nodo).unwrap()
            },
            |_, _, _| {},
        );
        let filas = filas.take();
        // Se quita la del medio al mismo tiempo que llega su respuesta.
        filas[1].3.abrir();
        let quedan = [ids[0], ids[2]];
        lista.set_items(
            &mut p.tree,
            contenedor,
            &quedan,
            |id| *id,
            |_, _, _, _, _| unreachable!("ya estaban"),
            |_, _, _| {},
        );
        let quitada = resultado(&filas[1].1);
        assert!(quitada == DESMONTADO || quitada == TaskOutcome::Completed);
        assert_eq!((filas[0].1.outcome(), filas[2].1.outcome()), (None, None));
        filas.iter().for_each(|f| f.3.abrir());
        hasta("cargan", || {
            filas[0].2.value() == Some(1) && filas[2].2.value() == Some(1)
        });
    }
    p.desmontar();
    assert_eq!(p.tree.len(), 1);
}

/// Al destruirse lo que capturó un listener, la app intenta registrar otra tarea.
#[test]
fn t40_un_destructor_reentrante_no_deja_una_tarea_suelta() {
    struct Reentra(Scope, Option<TaskHandle>, Rc<Cell<Option<bool>>>);
    impl Drop for Reentra {
        fn drop(&mut self) {
            self.2
                .set(self.1.take().map(|tarea| self.0.own_task(tarea)));
        }
    }
    let mut p = Pantalla::nueva();
    let (tarea, compuerta) = p.ocupada(&p.carga(), TaskOptions::default());
    let nodo = p.tree.create_widget(None, Style::default(), Paint::None);
    let aceptada = Rc::new(Cell::new(None));
    let reentra = Reentra(p.scope.clone(), Some(tarea.clone()), Rc::clone(&aceptada));
    let listener = p.tree.add_click_listener(
        nodo,
        Box::new(move |_, _| {
            let _ = &reentra;
        }),
    );
    let _ = p.scope.own_listener(listener);
    p.desmontar();
    assert_eq!(aceptada.get(), Some(false));
    assert_eq!(tarea.outcome(), Some(DESMONTADO));
    compuerta.abrir();
}

/// `ScopeStats::tasks` cuenta exactamente las que se cancelarían al desmontar.
#[test]
fn t41_el_diagnostico_cuenta_las_que_se_cancelarian() {
    let mut p = Pantalla::nueva();
    let hijo = p.scope.child();
    let pares: Vec<_> = (0..4)
        .map(|_| p.ocupada(&p.carga(), TaskOptions::default()))
        .collect();
    for (n, (tarea, _)) in pares.iter().enumerate() {
        [&p.scope, &hijo][n % 2].own_task(tarea.clone());
    }
    assert_eq!((p.retenidas(), hijo.stats().tasks), (2, 2));
    pares[0].0.cancel();
    pares[1].1.abrir();
    hasta("quedan dos", || p.retenidas() + hijo.stats().tasks == 2);
    p.desmontar();
    let canceladas = (pares.iter())
        .filter(|(t, _)| t.outcome() == Some(DESMONTADO))
        .count();
    assert_eq!(canceladas, 2);
    pares.iter().for_each(|(_, c)| c.abrir());
}

/// La señal del estado de la app no se entera de nada de esto: soltar un handle no
/// despierta a la interfaz.
#[test]
fn t42_soltar_un_handle_no_despierta_a_la_app() {
    let p = Pantalla::nueva();
    let runtime = StateRuntime::new();
    let ajena = Signal::new(0);
    let (tarea, compuerta) = p.ocupada(&p.carga(), TaskOptions::default());
    p.scope.own_task(tarea.clone());
    while runtime.has_pending() {
        runtime.drain();
    }
    tarea.cancel();
    assert_eq!(p.retenidas(), 0);
    let avisos = Arc::new(AtomicUsize::new(0));
    let cuenta = Arc::clone(&avisos);
    runtime.set_wake(Arc::new(move || {
        cuenta.fetch_add(1, SeqCst);
    }));
    compuerta.abrir();
    hasta("retorna", || tarea.is_finished());
    runtime.clear_wake();
    assert_eq!((avisos.load(SeqCst), ajena.get()), (0, 0));
}

// ---- Generativa ----

/// Congruencial de 64 bits: la semilla que falla se puede repetir.
struct Azar(u64);

impl Azar {
    fn hasta(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(0x5851_F42D_4C95_7F2D)
            .wrapping_add(0x1405_7B7E_F767_814F);
        (self.0 >> 33) % n
    }
}

/// 120 000 operaciones sobre un modelo: cada scope tiene exactamente las tareas que se le
/// registraron y todavía no tienen resultado, y ninguna escapa de un desmontaje.
#[test]
fn t43_operaciones_al_azar_contra_un_modelo() {
    const SEMILLAS: u64 = 12;
    const OPERACIONES: usize = 10_000;
    for semilla in 0..SEMILLAS {
        let mut azar = Azar(semilla);
        let p = Pantalla::nueva();
        let mut tree = WidgetTree::new();
        // Cada scope con las tareas que se le registraron.
        let raiz = |tree: &WidgetTree| {
            let scope = Scope::new();
            scope.bind(tree).unwrap();
            vec![(scope, Vec::new())]
        };
        let mut scopes: Vec<(Scope, Vec<usize>)> = raiz(&tree);
        let mut tareas: Vec<(TaskHandle, Carga, Arc<Compuerta>)> = Vec::new();
        let mut desmontajes = 0;
        for paso in 0..OPERACIONES {
            let contexto = format!("semilla {semilla}, paso {paso}");
            let cual = azar.hasta(scopes.len() as u64) as usize;
            let tarea = (!tareas.is_empty()).then(|| azar.hasta(tareas.len() as u64) as usize);
            match (azar.hasta(20), tarea) {
                (0..=5, _) => {
                    let carga = Carga::new();
                    let compuerta = Arc::new(Compuerta::default());
                    let paso = Arc::clone(&compuerta);
                    let falla = azar.hasta(4) == 0;
                    let opciones = if azar.hasta(8) == 0 {
                        vence_en(azar.hasta(3))
                    } else {
                        TaskOptions::default()
                    };
                    let espera = azar.hasta(3) == 0;
                    let nueva = p.cargar_en(&carga, opciones, move || {
                        if espera {
                            paso.pasar();
                        }
                        if falla { Err("falla".into()) } else { Ok(1) }
                    });
                    tareas.push((nueva, carga, compuerta));
                }
                (6..=11, Some(n)) => {
                    let viva = !scopes[cual].0.disposed();
                    let suya = scopes[cual].0.own_task(tareas[n].0.clone());
                    assert_eq!(suya, viva, "{contexto}");
                    if viva {
                        scopes[cual].1.push(n);
                    } else {
                        resultado(&tareas[n].0);
                    }
                }
                (12..=13, Some(n)) => {
                    tareas[n].0.cancel();
                }
                (14..=15, Some(n)) => tareas[n].2.abrir(),
                (16..=17, _) if scopes.len() < 40 => {
                    let hijo = scopes[cual].0.child();
                    scopes.push((hijo, Vec::new()));
                }
                (18, _) => {
                    scopes[cual].0.dismount(&mut tree);
                    desmontajes += 1;
                    for (scope, suyas) in &scopes {
                        if scope.disposed() {
                            assert_eq!(scope.stats().tasks, 0, "{contexto}");
                            suyas.iter().for_each(|n| drop(resultado(&tareas[*n].0)));
                        }
                    }
                    if scopes[0].0.disposed() {
                        scopes = raiz(&tree);
                    }
                }
                (19, _) => {
                    scopes[cual].0.prune_disposed_children();
                }
                _ => {}
            }
            if tareas.len() > 200 {
                // Las que siguen registradas se quedan en sus scopes; el modelo las olvida.
                tareas.iter().for_each(|t| t.2.abrir());
                hasta(&contexto, || tareas.iter().all(|t| t.0.is_finished()));
                for (scope, suyas) in &mut scopes {
                    assert_eq!(scope.stats().tasks, 0, "{contexto}: retenidas");
                    suyas.clear();
                }
                tareas.clear();
            }
        }
        assert!(desmontajes > 100);
        // En reposo, cada scope tiene exactamente las suyas sin resultado.
        hasta("exactas", || {
            scopes.iter().all(|(scope, suyas)| {
                let mut vivas: Vec<_> = (suyas.iter())
                    .filter(|n| tareas[**n].0.outcome().is_none())
                    .collect();
                vivas.sort();
                vivas.dedup();
                scope.disposed() || scope.stats().tasks == vivas.len()
            })
        });
        tareas.iter().for_each(|t| t.2.abrir());
        hasta("terminan", || tareas.iter().all(|t| t.0.is_finished()));
        for (_, carga, _) in &tareas {
            assert!(!carga.is_loading(), "semilla {semilla}: colgada");
        }
    }
}
