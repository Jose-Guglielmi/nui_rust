//! Volumen y memoria (§17): los contadores vuelven a cero cuando termina el trabajo.

use super::*;

/// Vive mientras algo la retenga.
struct Viva(Arc<AtomicUsize>);

impl Viva {
    fn nueva(vivas: &Arc<AtomicUsize>) -> Self {
        vivas.fetch_add(1, SeqCst);
        Self(Arc::clone(vivas))
    }
}

impl Drop for Viva {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}

fn en_reposo(banco: &Banco) {
    banco.exigir_vacio();
    hasta("no quedan hilos de más", || {
        banco.executor.helper_threads() <= 2
    });
    let carga = banco.executor.load();
    assert_eq!((carga.closed_sessions, carga.residual_tasks), (0, 0));
    assert_eq!(banco.executor.timer().armed(), 0);
    assert_eq!(banco.executor.timer().set_aside(), 0);
    let estado = lock(&banco.executor.pool.state);
    assert!(estado.queued_tasks.is_empty() && estado.executing_tasks.is_empty());
    assert!(estado.task_sessions.is_empty());
    assert!(estado.unpublished.is_empty() && estado.destroying.is_empty());
    // De cada worker queda anotada su última tarea, nada más.
    assert!(estado.thread_sessions.len() <= banco.executor.pool.config.workers);
}

/// `n` tareas en cola, una de cada diez con el recurso retenido.
fn cerrar_con(n: usize) {
    let banco = Banco::crear(4, n.max(4));
    let ocupado = banco.ocupar(4);
    let vivas = Arc::new(AtomicUsize::new(0));
    let recursos: Vec<_> = (0..n).map(|_| banco.con_valor("viejo")).collect();
    let tareas: Vec<_> = recursos
        .iter()
        .map(|r| {
            let viva = Viva::nueva(&vivas);
            banco.cargar(r, move |_| {
                let _ = &viva;
                panic!("no debe correr")
            })
        })
        .collect();
    assert_eq!(vivas.load(SeqCst), n);
    let mut retenidos: Vec<_> = recursos
        .iter()
        .step_by(10)
        .take(20)
        .map(Retenido::nuevo)
        .collect();
    let caso = format!("{n} tareas, {} retenidas, close 50 ms", retenidos.len());
    let medida = medir(
        &caso,
        || banco.session.close(ms(50)),
        || {
            retenidos.iter_mut().for_each(Retenido::soltar);
        },
    );
    assert!(medida.antes, "el cierre esperó a un recurso retenido");
    assert_eq!(
        (medida.valor.cancelled, medida.valor.finished_in_time),
        (n, n)
    );
    retenidos.iter_mut().for_each(Retenido::soltar);
    hasta("salen de Loading", || {
        recursos.iter().all(|r| r.snapshot() == listo("viejo"))
    });
    hasta("se sueltan las capturas", || vivas.load(SeqCst) == 0);
    assert!(tareas.iter().all(|t| t.outcome() == cerrada()));
    drop(ocupado);
    en_reposo(&banco);
}

#[test]
fn e01_una_tarea() {
    cerrar_con(1);
}

#[test]
fn e02_diez_tareas() {
    cerrar_con(10);
}

#[test]
fn e03_cien_tareas() {
    cerrar_con(100);
}

#[test]
fn e04_mil_tareas() {
    cerrar_con(1000);
}

/// Diez mil operaciones respetando el límite de admisión, con un cierre cada cien.
#[test]
fn e05_diez_mil_operaciones() {
    let banco = Banco::crear(4, 128);
    let vivas = Arc::new(AtomicUsize::new(0));
    let recursos: Vec<_> = (0..100).map(|_| banco.con_valor("viejo")).collect();
    let corrieron = Arc::new(AtomicUsize::new(0));
    let (mut admitidas, mut canceladas) = (0, 0);
    for _ in 0..100 {
        let sesion = banco.executor.open_session();
        for r in &recursos {
            let (viva, corrieron) = (Viva::nueva(&vivas), Arc::clone(&corrieron));
            banco.cargar_en(&sesion, r, move |_| {
                let _ = &viva;
                corrieron.fetch_add(1, SeqCst);
                Ok("nueva".into())
            });
            admitidas += 1;
        }
        let informe = sesion.close(TOPE);
        assert_eq!(informe.still_running, 0);
        assert_eq!(informe.pending_cleanup, 0);
        canceladas += informe.cancelled;
    }
    assert_eq!(admitidas, 10_000);
    // Una cancelada ya empezada también corrió: nunca faltan.
    assert!(corrieron.load(SeqCst) + canceladas >= admitidas);
    hasta("se sueltan las capturas", || vivas.load(SeqCst) == 0);
    en_reposo(&banco);
}

#[test]
fn e06_mil_sesiones_seguidas() {
    let banco = Banco::nuevo(2);
    let r = banco.con_valor("viejo");
    let antes = banco.executor.session_count();
    for _ in 0..1000 {
        let sesion = banco.executor.open_session();
        banco.cargar_en(&sesion, &r, |_| Ok("nueva".into()));
        assert_eq!(sesion.close(TOPE).still_running, 0);
    }
    assert_eq!(banco.executor.session_count(), antes);
    en_reposo(&banco);
}

/// Cien sesiones que dejan una tarea corriendo cada una, de a cuatro.
#[test]
fn e07_cien_sesiones_con_residuales() {
    let banco = Banco::nuevo(4);
    let avisos = Arc::new(AtomicUsize::new(0));
    for _ in 0..25 {
        let mut abrir = Vec::new();
        for _ in 0..4 {
            let sesion = banco.executor.open_session();
            let r = banco.con_valor("viejo");
            abrir.push(banco.bloqueada_en(&sesion, &r, "tardía"));
            let avisos = Arc::clone(&avisos);
            let informe = sesion.close_detached(Box::new(move |_| {
                avisos.fetch_add(1, SeqCst);
            }));
            assert_eq!(informe.still_running, 1);
            assert_eq!(r.snapshot(), listo("viejo"));
        }
        assert_eq!(banco.executor.load().closed_sessions, 4);
        drop(abrir);
        hasta("salen del pool", || {
            banco.executor.load().closed_sessions == 0
        });
    }
    hasta("un aviso por sesión", || avisos.load(SeqCst) == 100);
    en_reposo(&banco);
}

/// Entrar y salir de una cuenta con todo saturado: los cuatro workers y la cola llenos,
/// y un recurso retenido en cada vuelta.
#[test]
fn e08_entradas_y_salidas_con_el_pool_saturado() {
    let banco = Banco::crear(4, 4);
    let ocupado = banco.ocupar(4);
    for vuelta in 0..50 {
        let sesion = banco.executor.open_session();
        let recursos: Vec<_> = (0..4).map(|_| banco.con_valor("viejo")).collect();
        let mut admitidas = 0;
        for r in &recursos {
            match r.load_cancellable_in(&sesion, TaskOptions::default(), |_| Ok("no".into())) {
                Admission::Accepted(_) | Admission::Replaced(_) => admitidas += 1,
                Admission::Rejected(motivo) => panic!("vuelta {vuelta}: {motivo:?}"),
            }
        }
        let de_mas = banco.con_valor("viejo");
        assert!(matches!(
            de_mas.load_cancellable_in(&sesion, TaskOptions::default(), |_| Ok("no".into())),
            Admission::Rejected(RejectReason::QueueFull)
        ));
        let mut retenido = Retenido::nuevo(&recursos[vuelta % 4]);
        let informe = sesion.close(CERO);
        assert_eq!(informe.cancelled, admitidas);
        assert!(!retenido.esta_suelto());
        retenido.soltar();
        // La cola queda libre para la cuenta siguiente.
        hasta("se libera la cola", || {
            banco.executor.counters().queued == 0
        });
    }
    drop(ocupado);
    en_reposo(&banco);
}
