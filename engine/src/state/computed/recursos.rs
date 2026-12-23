//! 014-B2.2 — un `Computed` que elige entre recursos recibe el primer resultado del
//! recurso nuevo, cualquiera sea su desenlace. Datos sintéticos.

use std::sync::{MutexGuard, mpsc};
use std::time::{Duration, Instant};

use super::dinamicas::{Banco, tomar};
use super::*;
use crate::state::executor::{
    self, Admission, ExecutorHandle, PoolConfig, RejectReason, SessionHandle, test_support,
};
use crate::state::resource::{CancelToken, Resource, ResourceState};
use crate::state::task::{TaskFailure, TaskHandle, TaskOptions};

type Datos = Resource<String, String>;
type Visto = (ResourceState<String, String>, Option<TaskFailure>);

const TOPE: Duration = Duration::from_secs(10);
const PRIVADO_A: &str = "QA_PRIVATE_ACCOUNT_A";
const PRIVADO_B: &str = "QA_PRIVATE_ACCOUNT_B";

fn listo(v: &str) -> ResourceState<String, String> {
    ResourceState::Ready(v.to_owned())
}

fn hasta(que: &str, mut condicion: impl FnMut() -> bool) {
    let limite = Instant::now() + TOPE;
    while !condicion() {
        assert!(Instant::now() < limite, "no ocurrió: {que}");
        std::thread::yield_now();
    }
}

/// Dos recursos, un selector y un computed que muestra estado y causa del elegido.
struct Pantalla {
    banco: Banco,
    ver_b: Signal<bool>,
    a: Datos,
    b: Datos,
    visto: Computed<Visto>,
    executor: ExecutorHandle,
    sesion: SessionHandle,
    _serie: MutexGuard<'static, ()>,
}

impl Pantalla {
    /// Con los datos de A publicados y a la vista.
    fn nueva() -> Self {
        let serie = test_support::pool_serial_guard();
        test_support::clear();
        executor::reset_default_executor_for_tests();
        let executor = executor::test_executor(PoolConfig {
            workers: 2,
            queue_capacity: 2,
            legacy_threads: 0,
        });
        let sesion = executor.open_session();
        let banco = Banco::nuevo();
        let ver_b = banco.senal(false);
        let recurso = || Datos::new_in(Arc::clone(&banco.hub));
        let (a, b) = (recurso(), recurso());
        assert!(a.start() && a.resolve(PRIVADO_A.to_owned()));
        let visto = {
            let (ver_b, a, b) = (ver_b.clone(), a.clone(), b.clone());
            Computed::new(move || if ver_b.get() { &b } else { &a }.snapshot_with_failure())
        };
        banco.drenar();
        assert_eq!(visto.get(), (listo(PRIVADO_A), None));
        Self {
            banco,
            ver_b,
            a,
            b,
            visto,
            executor,
            sesion,
            _serie: serie,
        }
    }

    /// Pasa a mostrar B. Desde acá, nada vuelve a tocar el selector.
    fn mostrar_b(&self) {
        self.ver_b.set(true);
        self.banco.drenar();
    }

    fn ver(&self) -> Visto {
        self.banco.drenar();
        self.visto.get()
    }

    fn intentar(
        &self,
        r: &Datos,
        opciones: TaskOptions,
        tarea: impl FnOnce(&CancelToken) -> Result<String, String> + Send + 'static,
    ) -> Admission {
        r.load_cancellable_in(&self.sesion, opciones, tarea)
    }

    fn cargar(
        &self,
        r: &Datos,
        tarea: impl FnOnce(&CancelToken) -> Result<String, String> + Send + 'static,
    ) -> TaskHandle {
        match self.intentar(r, TaskOptions::default(), tarea) {
            Admission::Accepted(h) | Admission::Replaced(h) => h,
            Admission::Rejected(motivo) => panic!("rechazada: {motivo:?}"),
        }
    }

    /// Carga que ignora la cancelación y retorna al abrirse la compuerta.
    fn cargar_trabada(&self, r: &Datos, v: &str) -> (TaskHandle, mpsc::Sender<()>) {
        let ((arranco, espera), (abrir, compuerta)) = (mpsc::channel(), mpsc::channel::<()>());
        let v = v.to_owned();
        let h = self.cargar(r, move |_| {
            let _ = arranco.send(());
            let _ = compuerta.recv();
            Ok(v)
        });
        espera.recv_timeout(TOPE).expect("arranca");
        (h, abrir)
    }

    fn terminar(&self, h: &TaskHandle) {
        hasta("la tarea termina", || h.is_finished());
    }
}

impl Drop for Pantalla {
    fn drop(&mut self) {
        test_support::clear();
        let _ = self.executor.shutdown(TOPE);
    }
}

#[test]
fn llega_loading_y_despues_el_resultado_del_recurso_nuevo() {
    let p = Pantalla::nueva();
    p.mostrar_b();
    let (h, abrir) = p.cargar_trabada(&p.b, PRIVADO_B);
    let cargando = p.ver();
    drop(abrir);
    p.terminar(&h);
    assert_eq!(cargando, (ResourceState::Loading, None));
    assert_eq!(p.ver(), (listo(PRIVADO_B), None));
}

/// La carga de B termina entre el cambio de selector y el próximo aviso: es su primera
/// y única notificación.
#[test]
fn llega_el_primer_ready_del_recurso_nuevo() {
    let p = Pantalla::nueva();
    let (h, abrir) = p.cargar_trabada(&p.b, PRIVADO_B);
    p.mostrar_b();
    assert_eq!(p.visto.get().0, ResourceState::Loading);
    drop(abrir);
    p.terminar(&h);
    assert_eq!(p.ver(), (listo(PRIVADO_B), None));
}

#[test]
fn llega_el_primer_failed_del_recurso_nuevo() {
    let p = Pantalla::nueva();
    let (seguir, espera) = mpsc::channel::<()>();
    let h = p.cargar(&p.b, move |_| {
        let _ = espera.recv();
        Err("sin red".to_owned())
    });
    p.mostrar_b();
    drop(seguir);
    p.terminar(&h);
    assert_eq!(p.ver().0, ResourceState::Failed("sin red".to_owned()));
}

#[test]
fn llega_la_primera_cancelacion_del_recurso_nuevo() {
    let p = Pantalla::nueva();
    let (_h, _abrir) = p.cargar_trabada(&p.b, PRIVADO_B);
    p.mostrar_b();
    assert_eq!(p.visto.get().0, ResourceState::Loading);
    assert!(p.b.cancel());
    assert_eq!(p.ver().0, ResourceState::Idle, "vuelve al último estable");
}

#[test]
fn llega_el_primer_vencimiento_del_recurso_nuevo() {
    let p = Pantalla::nueva();
    let (_no_termina, espera) = mpsc::channel::<()>();
    let opciones = TaskOptions {
        deadline: Some(Duration::from_millis(80)),
    };
    let admision = p.intentar(&p.b, opciones, move |_| {
        let _ = espera.recv();
        Ok(PRIVADO_B.to_owned())
    });
    assert!(!matches!(admision, Admission::Rejected(_)));
    p.mostrar_b();
    hasta("vence", || p.b.failure().is_some());
    assert_eq!(p.ver(), (ResourceState::Idle, Some(TaskFailure::TimedOut)));
}

#[test]
fn llega_el_primer_panico_del_recurso_nuevo() {
    let p = Pantalla::nueva();
    let (seguir, espera) = mpsc::channel::<()>();
    let h = p.cargar(&p.b, move |_| {
        let _ = espera.recv();
        std::panic::resume_unwind(Box::new("sintético"))
    });
    p.mostrar_b();
    drop(seguir);
    p.terminar(&h);
    assert_eq!(p.ver(), (ResourceState::Idle, Some(TaskFailure::Panicked)));
}

/// Un rechazo solo cambia la causa: el estado es el mismo.
#[test]
fn llega_el_primer_rechazo_del_recurso_nuevo() {
    let p = Pantalla::nueva();
    p.mostrar_b();
    p.sesion.close(TOPE);
    let admision = p.intentar(&p.b, TaskOptions::default(), |_| Ok(String::new()));
    let Admission::Rejected(motivo) = admision else {
        panic!("se esperaba un rechazo");
    };
    assert_eq!(motivo, RejectReason::ShuttingDown);
    assert_eq!(
        p.ver(),
        (ResourceState::Idle, Some(TaskFailure::Rejected(motivo)))
    );
}

/// `reset()` del recurso recién elegido se ve, y borra también la causa.
#[test]
fn llega_el_primer_reset_del_recurso_nuevo() {
    let p = Pantalla::nueva();
    assert!(p.b.start() && p.b.resolve(PRIVADO_B.to_owned()));
    p.mostrar_b();
    assert_eq!(p.visto.get(), (listo(PRIVADO_B), None));
    assert!(p.b.reset());
    assert_eq!(p.ver(), (ResourceState::Idle, None));
    // Y la carga siguiente también.
    assert!(p.b.start() && p.b.resolve("otra".to_owned()));
    assert_eq!(p.ver(), (listo("otra"), None));
}

/// ASYNC-005 obliga a usar un recurso nuevo por intento mientras el anterior sigue
/// trabado. Un único computed alcanza: no hace falta una suscripción por intento.
#[test]
fn un_recurso_nuevo_por_intento_con_un_solo_computed() {
    let serie = Pantalla::nueva();
    let p = &serie;
    let intentos: Vec<Datos> = (0..4)
        .map(|_| Datos::new_in(Arc::clone(&p.banco.hub)))
        .collect();
    let actual = p.banco.senal(0_usize);
    let visto = {
        let (actual, intentos) = (actual.clone(), intentos.clone());
        Computed::new(move || intentos[actual.get()].snapshot_with_failure())
    };
    // El primero queda trabado y no se recupera.
    let (_h, _abrir) = p.cargar_trabada(&intentos[0], "tarde");
    for (i, r) in intentos.iter().enumerate().skip(1) {
        actual.set(i);
        p.banco.drenar();
        let h = p.cargar(r, move |_| Ok(format!("intento {i}")));
        p.terminar(&h);
        p.banco.drenar();
        assert_eq!(visto.get().0, listo(&format!("intento {i}")));
    }
    let suscriptores: Vec<_> = intentos
        .iter()
        .map(|r| r.state().subscriber_count())
        .collect();
    assert_eq!(suscriptores, [0, 0, 0, 1]);
}

/// La respuesta tardía de A, invalidada por `reset()`, no vuelve ni al mostrar B ni al
/// volver a A.
#[test]
fn una_respuesta_tardia_invalidada_no_reaparece() {
    let p = Pantalla::nueva();
    let (h, abrir) = p.cargar_trabada(&p.a, "tarde de A");
    p.mostrar_b();
    assert!(p.a.reset());
    assert!(p.b.start() && p.b.resolve(PRIVADO_B.to_owned()));
    let con_b = p.ver();
    drop(abrir);
    p.terminar(&h);
    let tras_la_tardia = p.ver();
    p.ver_b.set(false);
    assert_eq!(con_b, (listo(PRIVADO_B), None));
    assert_eq!(tras_la_tardia, con_b);
    assert_eq!(p.ver(), (ResourceState::Idle, None));
}

/// `reset()` mientras el computed está evaluando con los datos anteriores: converge al
/// estado limpio sin otra intervención.
#[test]
fn reset_durante_la_evaluacion_converge_al_estado_limpio() {
    let banco = Banco::nuevo();
    let r = Datos::new_in(Arc::clone(&banco.hub));
    assert!(r.start() && r.resolve(PRIVADO_A.to_owned()));
    banco.drenar();
    let ((leyo, espera), (seguir, compuerta)) = (mpsc::channel(), mpsc::channel::<()>());
    let compuerta = Mutex::new(Some((leyo, compuerta)));
    let visto = std::thread::scope(|s| {
        let construye = s.spawn(|| {
            let r = r.clone();
            Computed::new(move || {
                let v = r.snapshot();
                if let Some((leyo, compuerta)) = tomar(&compuerta).take() {
                    leyo.send(()).unwrap();
                    let _ = compuerta.recv_timeout(TOPE);
                }
                v
            })
        });
        espera.recv_timeout(TOPE).unwrap();
        assert!(r.reset());
        banco.drenar();
        drop(seguir);
        construye.join().unwrap()
    });
    banco.drenar();
    assert_eq!(visto.get(), ResourceState::Idle);
}

/// Computed selector → recurso → computed de resultado, los tres encadenados.
#[test]
fn selector_derivado_recurso_y_resultado_encadenados() {
    let p = Pantalla::nueva();
    let cuenta = p.banco.senal(1_u32);
    let es_b = {
        let cuenta = cuenta.clone();
        Computed::new(move || cuenta.get().is_multiple_of(2))
    };
    let elegido = {
        let (es_b, a, b) = (es_b.clone(), p.a.clone(), p.b.clone());
        Computed::new(move || if es_b.get() { &b } else { &a }.snapshot())
    };
    let texto = {
        let elegido = elegido.clone();
        Computed::new(move || match elegido.get() {
            ResourceState::Ready(v) => format!("{} letras", v.len()),
            _ => "sin datos".to_owned(),
        })
    };
    cuenta.set(2);
    p.banco.drenar();
    let vacio = texto.get();
    let h = p.cargar(&p.b, |_| Ok("cinco".to_owned()));
    p.terminar(&h);
    p.banco.drenar();
    assert_eq!(
        (vacio.as_str(), texto.get().as_str()),
        ("sin datos", "5 letras")
    );
    cuenta.set(4);
    p.banco.drenar();
    assert_eq!(
        p.b.state().subscriber_count(),
        1,
        "sigue siendo B: sin churn"
    );
}

/// Un vencimiento del recurso retirado no despierta al computed que ya no lo lee.
#[test]
fn el_recurso_retirado_no_despierta_al_computed() {
    let p = Pantalla::nueva();
    p.mostrar_b();
    let version = p.visto.version();
    for i in 0..20 {
        assert!(p.a.start() && p.a.resolve(format!("a{i}")));
        p.banco.drenar();
    }
    assert_eq!(p.visto.version(), version);
    assert_eq!(p.a.state().subscriber_count(), 0);
}

/// La marca de sensible es de cada señal: un computed no la hereda, y su `Debug` no
/// muestra el valor en ningún caso.
#[test]
fn el_diagnostico_del_computed_no_muestra_el_valor() {
    let p = Pantalla::nueva();
    p.b.state().mark_sensitive();
    p.mostrar_b();
    assert!(p.b.start() && p.b.resolve(PRIVADO_B.to_owned()));
    assert_eq!(p.ver().0, listo(PRIVADO_B));
    let diagnostico = format!("{:?}", p.visto);
    assert!(!diagnostico.contains("QA_PRIVATE"), "{diagnostico}");
    assert!(!p.visto.is_sensitive(), "hay que marcarlo aparte");
}
