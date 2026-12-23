//! Tareas de las que es dueño un `Scope`, solo mientras puede tener que cancelarlas.
//!
//! El `Scope` es del hilo de la interfaz y las tareas terminan en cualquier otro. Lo único
//! que comparten es este registro. Cada tarea registrada guarda una referencia débil a él y
//! se retira sola en cuanto tiene resultado: lo hace el hilo que lo fija, sin sondeo, sin
//! frames y sin que el `Scope` haga nada.
//!
//! # Cuándo deja de hacer falta el handle
//!
//! Cuando la tarea tiene **resultado**, aunque su closure siga corriendo: desde ahí
//! [`TaskHandle::cancel_scope_dismounted`] no tiene efecto y nada suyo se publica. Una
//! tarea vencida o cancelada que ignora su `CancelToken` sigue siendo del ejecutor, no de
//! la pantalla que la pidió.
//!
//! # Candados
//!
//! El del registro es una hoja y nunca se toma junto con el de una tarea: ni al registrar
//! ni al avisar. Se puede avisar con el `L_write` de un `Resource` tomado. Bajo él no se
//! destruye nada ni corre código de la aplicación.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use super::task::TaskHandle;

/// (interno del motor) Registro de las tareas de un `Scope`. Para el crate `ui`; no forma
/// parte de la API estable.
#[doc(hidden)]
#[derive(Default)]
pub struct OwnedTasks(Arc<Registry>);

#[derive(Default)]
struct Registry(Mutex<Entries>);

#[derive(Default)]
struct Entries {
    /// Por orden de registro. Un árbol y no un vector con huecos: devuelve su memoria a
    /// medida que se vacía, también tras un pico de tareas simultáneas.
    tasks: BTreeMap<u64, TaskHandle>,
    next: u64,
}

impl Registry {
    fn lock(&self) -> MutexGuard<'_, Entries> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn remove(&self, key: u64) {
        let removed = self.lock().tasks.remove(&key);
        // Con el candado suelto.
        drop(removed);
    }
}

/// Lo que guarda una tarea para retirarse de un registro.
pub(crate) struct Watcher {
    registry: Weak<Registry>,
    key: u64,
}

impl Watcher {
    /// La tarea ya tiene resultado. Quien llama conserva una referencia a ella, así que
    /// aquí no se destruye.
    pub(crate) fn settled(self) {
        if let Some(registry) = self.registry.upgrade() {
            registry.remove(self.key);
        }
    }

    /// ¿Sigue existiendo el registro?
    pub(crate) fn is_live(&self) -> bool {
        self.registry.strong_count() > 0
    }

    pub(crate) fn same_registry(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.registry, &other.registry)
    }
}

impl OwnedTasks {
    /// Conserva `task` mientras no tenga resultado. No hace nada si ya lo tiene o si ya
    /// estaba.
    pub fn own(&self, task: TaskHandle) {
        if task.record().is_settled() {
            return;
        }
        let key = {
            let mut entries = self.0.lock();
            let key = entries.next;
            entries.next += 1;
            entries.tasks.insert(key, task.clone());
            key
        };
        #[cfg(any(test, feature = "test-hooks"))]
        super::executor::test_support::pause(super::executor::test_support::PausePoint::OwnTask);
        // Después de guardarla: si termina entre una cosa y la otra, `watch` lo dice; si
        // termina más tarde, su aviso la encuentra.
        let watcher = Watcher {
            registry: Arc::downgrade(&self.0),
            key,
        };
        if !task.record().watch(watcher) {
            self.0.remove(key);
        }
    }

    /// Tareas registradas que todavía no tienen resultado.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.lock().tasks.len()
    }

    /// ¿No queda ninguna?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Las retira todas, en el orden en que se registraron.
    #[must_use]
    pub fn take(&self) -> Vec<TaskHandle> {
        let tasks = std::mem::take(&mut self.0.lock().tasks);
        tasks.into_values().collect()
    }
}

/// Un aviso en curso puede ser el último dueño del registro: que lo encuentre vacío y no
/// destruya desde otro hilo las tareas que quedaban.
impl Drop for OwnedTasks {
    fn drop(&mut self) {
        drop(self.take());
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;
    use std::thread;
    use std::time::Instant;

    use super::super::task::{CancelReason, TaskOptions, TaskOutcome, TaskRecord, TaskWork};
    use super::*;

    fn tarea() -> TaskHandle {
        let work: TaskWork = Box::new(|| TaskOutcome::Completed);
        let record = TaskRecord::new(work, TaskOptions::default(), Instant::now());
        TaskHandle::from_record(Arc::new(record))
    }

    /// Referencias a la tarea además de `de_la_prueba`.
    fn ajenas(tarea: &TaskHandle, de_la_prueba: usize) -> usize {
        Arc::strong_count(tarea.record_for_test()) - de_la_prueba
    }

    #[test]
    fn al_terminar_no_queda_ninguna_referencia() {
        let mias = OwnedTasks::default();
        let tarea = tarea();
        mias.own(tarea.clone());
        assert_eq!((mias.len(), ajenas(&tarea, 1)), (1, 1));
        assert!(tarea.cancel());
        assert!(mias.is_empty());
        assert_eq!(ajenas(&tarea, 1), 0);
        // Ya con resultado no se guarda.
        mias.own(tarea.clone());
        assert_eq!((mias.len(), ajenas(&tarea, 1)), (0, 0));
    }

    #[test]
    fn registrar_la_misma_varias_veces_la_guarda_una() {
        let mias = OwnedTasks::default();
        let tarea = tarea();
        (0..10).for_each(|_| mias.own(tarea.clone()));
        assert_eq!((mias.len(), ajenas(&tarea, 1)), (1, 1));
        assert_eq!(tarea.record().watchers(), 1);
    }

    #[test]
    fn se_retiran_en_el_orden_en_que_se_registraron() {
        let mias = OwnedTasks::default();
        let tareas: Vec<_> = (0..50).map(|_| tarea()).collect();
        tareas.iter().for_each(|t| mias.own(t.clone()));
        tareas.iter().step_by(3).for_each(|t| {
            t.cancel();
        });
        let esperado: Vec<_> = (tareas.iter())
            .filter(|t| t.outcome().is_none())
            .map(TaskHandle::id)
            .collect();
        let quedaban: Vec<_> = mias.take().iter().map(TaskHandle::id).collect();
        assert_eq!(quedaban, esperado);
        assert!(mias.is_empty());
    }

    /// Una tarea larga no guarda un observador por cada scope que ya no existe.
    #[test]
    fn los_registros_muertos_no_se_acumulan_en_una_tarea_viva() {
        let vivo = OwnedTasks::default();
        let tarea = tarea();
        vivo.own(tarea.clone());
        let mut maximo = 0;
        for _ in 0..10_000 {
            OwnedTasks::default().own(tarea.clone());
            maximo = maximo.max(tarea.record().watchers());
        }
        assert!(maximo <= 8, "{maximo}");
        tarea.cancel();
        assert!(vivo.is_empty());
    }

    /// Un aviso que quedó a medias conserva el registro, pero no las tareas de otros.
    #[test]
    fn soltar_el_registro_suelta_sus_tareas_en_este_hilo() {
        let mias = OwnedTasks::default();
        let tarea = tarea();
        mias.own(tarea.clone());
        let aviso_en_curso = Arc::clone(&mias.0);
        drop(mias);
        assert_eq!(ajenas(&tarea, 1), 0);
        assert!(aviso_en_curso.lock().tasks.is_empty());
        // El aviso que llega tarde no encuentra nada.
        drop(aviso_en_curso);
        assert!(tarea.cancel());
    }

    /// Registrar, terminar y retirarlas todas a la vez, desde varios hilos.
    #[test]
    fn terminar_y_retirar_a_la_vez() {
        for _ in 0..300 {
            let mias = OwnedTasks::default();
            let tareas: Vec<_> = (0..16).map(|_| tarea()).collect();
            let salida = Barrier::new(3);
            let quedaban = thread::scope(|hilos| {
                for mitad in tareas.chunks(8) {
                    let salida = &salida;
                    hilos.spawn(move || {
                        salida.wait();
                        mitad.iter().for_each(|t| {
                            t.cancel();
                        });
                    });
                }
                salida.wait();
                tareas.iter().for_each(|t| mias.own(t.clone()));
                mias.take()
            });
            for tarea in &quedaban {
                let _ = tarea.cancel_scope_dismounted();
            }
            drop(quedaban);
            assert!(mias.is_empty());
            for tarea in &tareas {
                assert!(tarea.outcome().is_some());
                assert_eq!((ajenas(tarea, 1), tarea.record().watchers()), (0, 0));
            }
        }
    }

    /// El motivo que se ve es el de quien llegó primero.
    #[test]
    fn una_tarea_de_dos_registros() {
        let (uno, otro) = (OwnedTasks::default(), OwnedTasks::default());
        let tarea = tarea();
        uno.own(tarea.clone());
        otro.own(tarea.clone());
        for suya in uno.take() {
            assert!(suya.cancel_scope_dismounted());
        }
        assert!(otro.is_empty());
        let motivo = tarea.record().cancel_reason();
        assert_eq!(motivo, Some(CancelReason::ScopeDismounted));
    }
}
