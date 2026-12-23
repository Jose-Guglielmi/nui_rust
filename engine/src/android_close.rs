//! Cierre seguro de la Activity Android.
//!
//! `android-activity` exige que `android_main` siga atendiendo eventos hasta
//! `MainEvent::Destroy`: retornar antes deja al hilo Java usando una ventana
//! nativa ya liberada (SIGABRT/FORTIFY). Por eso, en Android, ni BACK ni un
//! error fatal llaman a `event_loop.exit()`: piden `Activity.finish()` y el
//! event loop sigue vivo, sin pintar ni atender input, hasta que winit termina
//! por `Destroy` y corre `ApplicationHandler::exiting`.
//!
//! ```text
//! Running ── BACK / error fatal ─► finish() ─ok─► FinishRequested ─┐
//!    │                               └─falla─► BACK: Running       │
//!    │                                        fatal: FinishFailed ─┤ (BACK o Resumed
//!    │                                                             │  reintentan)
//!    └──────────────── Destroy (recreate, sistema) ────────────────┴─► DestroyReceived
//! ```
//!
//! No hay plazos ni sondeo: cada transición responde a un evento. La máquina
//! de estados es pura y se prueba en el host; la espera de eventos sin
//! `EventLoop` ([`close_without_loop`], [`begin`]) solo existe en
//! Android.

use std::sync::{Mutex, PoisonError};

/// Motivo de una petición de cierre.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloseReason {
    /// BACK que nadie consumió.
    Back,
    /// Error del que el motor no puede recuperarse.
    Fatal,
}

/// Fase del cierre de una generación (un `android_main`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ClosePhase {
    /// Funcionamiento normal.
    #[default]
    Running,
    /// `finish()` aceptado: se espera `Destroy`.
    FinishRequested,
    /// Error fatal con `finish()` rechazado: detenido, a la espera de que un
    /// BACK o un `Resumed` permitan reintentar.
    FinishFailed,
    /// Llegó `Destroy`: `android_main` ya puede retornar.
    DestroyReceived,
}

/// Resultado de una petición de cierre.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloseOutcome {
    /// `finish()` aceptado.
    Requested,
    /// `finish()` falló.
    Failed,
    /// Ya había un cierre en marcha: no se volvió a llamar a `finish()`.
    AlreadyClosing,
}

/// Máquina de estados del cierre de una generación.
#[derive(Debug, Default)]
pub(crate) struct CloseState {
    phase: ClosePhase,
}

impl CloseState {
    /// Pide el cierre. Llama a `finish` como mucho una vez, y ninguna si ya
    /// hay un cierre aceptado o llegó `Destroy`.
    ///
    /// Si `finish` falla por BACK, la app sigue funcionando y otra pulsación
    /// puede intentarlo de nuevo. Si falla tras un error fatal, queda detenida
    /// en [`ClosePhase::FinishFailed`].
    pub(crate) fn request(
        &mut self,
        reason: CloseReason,
        finish: impl FnOnce() -> bool,
    ) -> CloseOutcome {
        match self.phase {
            ClosePhase::FinishRequested | ClosePhase::DestroyReceived => {
                return CloseOutcome::AlreadyClosing;
            }
            ClosePhase::Running | ClosePhase::FinishFailed => {}
        }
        if finish() {
            self.phase = ClosePhase::FinishRequested;
            return CloseOutcome::Requested;
        }
        if reason == CloseReason::Fatal {
            self.phase = ClosePhase::FinishFailed;
        }
        CloseOutcome::Failed
    }

    /// Registra `Destroy`. Es válido sin petición previa (`recreate()`, cierre
    /// del sistema). Devuelve `false` si ya estaba registrado.
    pub(crate) fn destroy_received(&mut self) -> bool {
        let first = self.phase != ClosePhase::DestroyReceived;
        self.phase = ClosePhase::DestroyReceived;
        first
    }

    /// ¿Hay que dejar de pintar, animar y atender input?
    pub(crate) fn halted(&self) -> bool {
        self.phase != ClosePhase::Running
    }

    /// ¿Conviene reintentar `finish()` ante el próximo evento del usuario o
    /// del sistema?
    pub(crate) fn wants_retry(&self) -> bool {
        self.phase == ClosePhase::FinishFailed
    }

    /// Fase actual (diagnóstico y tests).
    pub(crate) fn phase(&self) -> ClosePhase {
        self.phase
    }
}

/// Intentos seguidos de una [`ActivityRequest`] antes de esperar a un evento.
const IMMEDIATE_ATTEMPTS: u32 = 3;

/// Petición a la Activity (`finish`/`recreate`) hecha sin event loop.
///
/// Tras un fallo se reintenta pocas veces seguidas; después, solo cuando
/// Android entrega un evento de ciclo de vida o el usuario pulsa BACK. Nunca
/// hay temporizadores ni más de una petición en vuelo.
#[derive(Debug, Default)]
pub(crate) struct ActivityRequest {
    state: RequestState,
    failures: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum RequestState {
    #[default]
    Idle,
    InFlight,
    Accepted,
}

impl ActivityRequest {
    /// ¿Hay que enviarla ahora? Si devuelve `true` queda en vuelo.
    pub(crate) fn should_send(&mut self, lifecycle_event: bool) -> bool {
        let send = self.state == RequestState::Idle
            && (self.failures < IMMEDIATE_ATTEMPTS || lifecycle_event);
        if send {
            self.state = RequestState::InFlight;
        }
        send
    }

    /// Resultado de la petición en vuelo.
    pub(crate) fn completed(&mut self, accepted: bool) {
        if accepted {
            self.state = RequestState::Accepted;
        } else {
            self.state = RequestState::Idle;
            self.failures += 1;
        }
    }

    /// Agotó los intentos seguidos sin éxito.
    pub(crate) fn exhausted(&self) -> bool {
        self.state == RequestState::Idle && self.failures >= IMMEDIATE_ATTEMPTS
    }
}

/// Generaciones del motor en este proceso. Solo una puede tener `EventLoop`.
///
/// `W` es el despertador de quien espera (`AndroidAppWaker` en Android).
#[derive(Debug)]
pub(crate) struct Generations<W> {
    inner: Mutex<GenerationsInner<W>>,
}

#[derive(Debug)]
struct GenerationsInner<W> {
    last_id: u64,
    active: Option<ActiveGeneration>,
    /// Despertadores con su identificador (ver [`Generations::unwatch`]).
    waiters: Vec<(u64, W)>,
    last_waiter: u64,
}

impl<W> GenerationsInner<W> {
    fn add_waiter(&mut self, waker: W) -> u64 {
        self.last_waiter += 1;
        self.waiters.push((self.last_waiter, waker));
        self.last_waiter
    }
}

#[derive(Clone, Copy, Debug)]
struct ActiveGeneration {
    id: u64,
    closing: bool,
    /// Falló: no puede recibir nada, aunque su cierre no haya prosperado.
    unusable: bool,
}

/// Qué puede hacer una generación que empieza.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Admission {
    /// No hay otra viva: arranca con este identificador.
    Start(u64),
    /// La anterior se está cerrando: hay que esperarla (el despertador quedó
    /// registrado).
    WaitForPrevious(u64),
    /// La anterior sigue en uso: solo una Activity tiene el motor. Qué pasa
    /// con la nueva lo decide [`BusyOutcome`].
    Busy(u64),
}

/// Qué hizo Java con una Activity nueva cuyo motor está en uso
/// (`EngineIntentBridge.resolveBusy`). Los códigos deben coincidir con sus
/// constantes `BUSY_*`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BusyOutcome {
    /// Sus intents van a la Activity que tiene el motor, que pasa al frente.
    Forwarded,
    /// La otra se está cerrando y esta toma el motor.
    TakeOver,
    /// La otra es de otra clase: esta se cierra sin transferir nada.
    Incompatible,
    /// La otra no sirve y no se cierra.
    OwnerStuck,
    /// Java está reuniendo los intents de otras Activities: repetir la
    /// llamada tras [`ASK_AGAIN_AFTER`].
    AskAgain,
    /// La Activity no implementa `resolveEngineBusy` o la llamada falló.
    Unsupported,
}

impl BusyOutcome {
    pub(crate) fn from_java(code: i32) -> Self {
        match code {
            1 => Self::Forwarded,
            2 => Self::TakeOver,
            3 => Self::Incompatible,
            4 => Self::OwnerStuck,
            5 => Self::AskAgain,
            _ => Self::Unsupported,
        }
    }

    /// ¿Es un cierre correcto, sin nada que informar como error?
    pub(crate) fn resolved(self) -> bool {
        matches!(self, Self::Forwarded | Self::TakeOver)
    }
}

/// Margen para que Android cree la Activity tapada que Java pidió ver
/// (`EngineIntentBridge.collectCovered`). No hay ningún aviso de que no existe
/// ninguna. Si se agota antes de tiempo, su intent se entrega más tarde, cuando
/// Android la cree.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) const ASK_AGAIN_AFTER: std::time::Duration = std::time::Duration::from_millis(32);

/// Siguiente paso de una Activity sin motor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SecondaryStep {
    /// Falta un evento (la respuesta de Java o el fin de la otra).
    Wait,
    /// Volver a preguntar a Java tras [`ASK_AGAIN_AFTER`].
    AskAgain,
    /// Recrearla: arrancará como generación nueva.
    Recreate,
    /// Cerrarla.
    Finish,
}

/// Decide el paso. `outcome` es `None` mientras Java no responde.
pub(crate) fn secondary_step(outcome: Option<BusyOutcome>, previous_active: bool) -> SecondaryStep {
    match outcome {
        None => SecondaryStep::Wait,
        Some(BusyOutcome::AskAgain) => SecondaryStep::AskAgain,
        Some(BusyOutcome::TakeOver) if previous_active => SecondaryStep::Wait,
        Some(BusyOutcome::TakeOver) => SecondaryStep::Recreate,
        Some(_) => SecondaryStep::Finish,
    }
}

impl<W> Generations<W> {
    pub(crate) const fn new() -> Self {
        Self {
            inner: Mutex::new(GenerationsInner {
                last_id: 0,
                active: None,
                waiters: Vec::new(),
                last_waiter: 0,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, GenerationsInner<W>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Decide la admisión y, si hay que esperar, registra `waker` bajo el
    /// mismo lock: el fin de la anterior no puede perderse.
    ///
    /// `finishing` indica si la Activity anterior ya está terminando aunque el
    /// motor no lo pidiera (`finish()` de la app, cierre del sistema). Solo se
    /// consulta si la anterior no está marcada como cerrándose.
    pub(crate) fn admit(
        &self,
        finishing: impl FnOnce() -> bool,
        waker: impl FnOnce() -> W,
    ) -> Admission {
        let mut inner = self.lock();
        match inner.active {
            None => {
                inner.last_id += 1;
                let id = inner.last_id;
                inner.active = Some(ActiveGeneration {
                    id,
                    closing: false,
                    unusable: false,
                });
                Admission::Start(id)
            }
            Some(previous) if previous.closing || finishing() => {
                let waker = waker();
                inner.add_waiter(waker);
                Admission::WaitForPrevious(previous.id)
            }
            Some(previous) => Admission::Busy(previous.id),
        }
    }

    /// La generación `id` pidió su cierre y va a recibir `Destroy`.
    pub(crate) fn mark_closing(&self, id: u64) {
        if let Some(active) = self.lock().active.as_mut()
            && active.id == id
        {
            active.closing = true;
        }
    }

    /// La generación `id` falló: nada se le puede entregar.
    pub(crate) fn mark_unusable(&self, id: u64) {
        if let Some(active) = self.lock().active.as_mut()
            && active.id == id
        {
            active.unusable = true;
        }
    }

    /// ¿Falló la generación `id`?
    pub(crate) fn is_unusable(&self, id: u64) -> bool {
        self.lock()
            .active
            .is_some_and(|active| active.id == id && active.unusable)
    }

    /// Registra `waker` para el fin de `id`. `None` si ya terminó.
    ///
    /// Quien deja de esperar debe llamar a [`Self::unwatch`]: un despertador
    /// retiene el `ALooper` de su hilo (dos descriptores) y `id` puede vivir
    /// mucho más que las Activities que pasan por aquí.
    pub(crate) fn watch(&self, id: u64, waker: W) -> Option<u64> {
        let mut inner = self.lock();
        inner
            .active
            .is_some_and(|active| active.id == id)
            .then(|| inner.add_waiter(waker))
    }

    /// Suelta un despertador de [`Self::watch`]. Sin efecto si ya se invocó.
    pub(crate) fn unwatch(&self, waiter: u64) {
        self.lock().waiters.retain(|(id, _)| *id != waiter);
    }

    /// La generación `id` terminó y soltó su `EventLoop`. Devuelve los
    /// despertadores que hay que invocar (fuera del lock).
    pub(crate) fn end(&self, id: u64) -> Vec<W> {
        let mut inner = self.lock();
        if inner.active.is_some_and(|active| active.id == id) {
            inner.active = None;
            return std::mem::take(&mut inner.waiters)
                .into_iter()
                .map(|(_, waker)| waker)
                .collect();
        }
        Vec::new()
    }

    /// ¿Sigue viva la generación `id`?
    pub(crate) fn is_active(&self, id: u64) -> bool {
        self.lock().active.is_some_and(|active| active.id == id)
    }
}

#[cfg(target_os = "android")]
pub(crate) use platform::{
    Begin, begin, close_without_loop, finish_from_java, mark_closing, mark_unusable,
};

#[cfg(target_os = "android")]
mod platform {
    use super::{
        ASK_AGAIN_AFTER, ActivityRequest, Admission, BusyOutcome, Generations, SecondaryStep,
        secondary_step,
    };
    use crate::android_back::{
        ActivityCall, BackKey, BackPresses, call_activity, resolve_engine_busy,
    };
    use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
    use std::time::{Duration, Instant};
    use winit::platform::android::activity::input::{InputEvent, KeyAction, Keycode};
    use winit::platform::android::activity::{
        AndroidApp, AndroidAppWaker, InputStatus, MainEvent, PollEvent,
    };

    static GENERATIONS: Generations<AndroidAppWaker> = Generations::new();

    /// `AndroidApp` de la generación en curso.
    ///
    /// Mientras el valor está puesto, `android_main` de esa generación no ha
    /// retornado y la referencia JNI a su Activity es válida. Por eso se
    /// consulta con el lock tomado y [`GenerationTurn`] lo vacía al soltarse.
    static CURRENT: Mutex<Option<AndroidApp>> = Mutex::new(None);

    fn current() -> MutexGuard<'static, Option<AndroidApp>> {
        CURRENT.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Turno de la generación en curso. Al soltarse despierta a la siguiente.
    ///
    /// Debe soltarse después del `EventLoop`.
    pub(crate) struct GenerationTurn {
        id: u64,
    }

    impl GenerationTurn {
        pub(crate) fn id(&self) -> u64 {
            self.id
        }
    }

    impl Drop for GenerationTurn {
        fn drop(&mut self) {
            *current() = None;
            for waker in GENERATIONS.end(self.id) {
                waker.wake();
            }
        }
    }

    /// Resultado de [`begin`].
    pub(crate) enum Begin {
        /// Arranca una generación nueva.
        Start(GenerationTurn),
        /// Esta Activity no llegó a tener motor y ya recibió `Destroy`: esperó
        /// a la anterior y se recreó, o transfirió sus intents.
        Finished,
        /// Como `Finished`, pero sin resolver: la generación indicada tiene el
        /// motor y no se le pudo transferir nada.
        Rejected(u64),
    }

    /// Pide turno para una generación nueva.
    ///
    /// Con la anterior cerrándose (cierre y reapertura inmediata), espera a que
    /// termine y recrea esta Activity: la generación que cree Android arrancará
    /// desde cero. Con la anterior en uso, ver [`leave_to`].
    pub(crate) fn begin(app: &AndroidApp) -> Begin {
        let mut current = current();
        // Sin `AndroidApp`, la anterior está soltando su turno.
        let finishing = || {
            current.as_ref().is_none_or(|previous| {
                call_activity(
                    previous.vm_as_ptr(),
                    previous.activity_as_ptr(),
                    ActivityCall::IsFinishing,
                )
            })
        };
        let admission = GENERATIONS.admit(finishing, || app.create_waker());
        if matches!(admission, Admission::Start(_)) {
            *current = Some(app.clone());
        }
        drop(current);
        match admission {
            Admission::Start(id) => {
                eprintln!("[android-close] gen={id} start");
                Begin::Start(GenerationTurn { id })
            }
            Admission::WaitForPrevious(previous) => {
                wait_for_previous(app, previous);
                Begin::Finished
            }
            Admission::Busy(previous) => {
                if leave_to(app, previous).is_none_or(BusyOutcome::resolved) {
                    Begin::Finished
                } else {
                    Begin::Rejected(previous)
                }
            }
        }
    }

    /// Ver [`Generations::mark_closing`].
    pub(crate) fn mark_closing(id: u64) {
        GENERATIONS.mark_closing(id);
    }

    /// Ver [`Generations::mark_unusable`].
    pub(crate) fn mark_unusable(id: u64) {
        GENERATIONS.mark_unusable(id);
    }

    /// El motor lo usa `previous`: transfiere los intents de esta Activity a
    /// la otra y la cierra o, si la otra no se puede mostrar, la releva.
    /// Retorna tras `Destroy`, sin haber creado un `EventLoop`; `None` si llegó
    /// antes que la decisión.
    ///
    /// Decide Java (`EngineIntentBridge.resolveBusy`) en el hilo principal. El
    /// job no puede correr a mitad de `onCreate`, así que el intent de esta
    /// Activity ya está registrado aunque este hilo vaya por delante. Corre con
    /// el lock de [`CURRENT`]: la referencia JNI a la otra Activity es válida.
    fn leave_to(app: &AndroidApp, previous: u64) -> Option<BusyOutcome> {
        let decided: Arc<Mutex<Option<BusyOutcome>>> = Arc::default();
        let decision = || decided.lock().unwrap_or_else(PoisonError::into_inner);
        ask_java(app, previous, &decided);
        // Sin esto, el fin de `previous` no despertaría a este hilo.
        let watching = GENERATIONS.watch(previous, app.create_waker());
        let mut ask_at: Option<Instant> = None;
        let mut recreate = Pending::new(ActivityCall::Recreate);
        let mut finish = Pending::new(ActivityCall::Finish);
        pump(app, |lifecycle_event| {
            let outcome = *decision();
            match secondary_step(outcome, GENERATIONS.is_active(previous)) {
                SecondaryStep::Wait => {}
                SecondaryStep::AskAgain => {
                    let now = Instant::now();
                    let at = *ask_at.get_or_insert(now + ASK_AGAIN_AFTER);
                    if now < at {
                        return Some(at - now);
                    }
                    ask_at = None;
                    *decision() = None;
                    ask_java(app, previous, &decided);
                }
                SecondaryStep::Recreate => {
                    if !recreate.advance(app, lifecycle_event) {
                        finish.advance(app, lifecycle_event);
                    }
                }
                SecondaryStep::Finish => {
                    finish.advance(app, lifecycle_event);
                }
            }
            None
        });
        if let Some(waiter) = watching {
            GENERATIONS.unwatch(waiter);
        }
        *decision()
    }

    /// Job de [`leave_to`]: pregunta a Java y despierta a quien espera.
    fn ask_java(app: &AndroidApp, previous: u64, decided: &Arc<Mutex<Option<BusyOutcome>>>) {
        let target = app.clone();
        let decided = Arc::clone(decided);
        let waker = app.create_waker();
        app.run_on_java_main_thread(Box::new(move || {
            let outcome = {
                let current = current();
                match current.as_ref() {
                    Some(owner) if GENERATIONS.is_active(previous) => {
                        BusyOutcome::from_java(resolve_engine_busy(
                            target.vm_as_ptr(),
                            target.activity_as_ptr(),
                            owner.activity_as_ptr(),
                            GENERATIONS.is_unusable(previous),
                        ))
                    }
                    // Terminó entretanto: el motor está libre.
                    _ => BusyOutcome::TakeOver,
                }
            };
            if outcome != BusyOutcome::AskAgain {
                eprintln!("[android-close] gen={previous} in use; new Activity {outcome:?}");
            }
            *decided.lock().unwrap_or_else(PoisonError::into_inner) = Some(outcome);
            waker.wake();
        }));
    }

    /// Espera el fin de `previous`, recrea la Activity y espera su `Destroy`.
    ///
    /// Los eventos consumidos aquí (`Start`, `Resume`, `InitWindow`) ya no
    /// llegarían a un `EventLoop` creado después; por eso se recrea la Activity
    /// en vez de arrancar el motor sobre esta. No se puede esperar sin atender
    /// eventos: el hilo Java, bloqueado, nunca destruiría la anterior.
    ///
    /// Si `recreate()` falla de forma repetida, la cierra: una Activity sin
    /// motor no le sirve al usuario.
    fn wait_for_previous(app: &AndroidApp, previous: u64) {
        eprintln!("[android-close] gen={previous} closing; new Activity waits");
        let mut recreate = Pending::new(ActivityCall::Recreate);
        let mut finish = Pending::new(ActivityCall::Finish);
        pump(app, |lifecycle_event| {
            if !GENERATIONS.is_active(previous) && !recreate.advance(app, lifecycle_event) {
                finish.advance(app, lifecycle_event);
            }
            None
        });
    }

    /// Cierra la Activity y atiende eventos SIN `EventLoop` hasta `Destroy`.
    ///
    /// Solo puede llamarse cuando no existe un `EventLoop` sobre esta `app`
    /// (nunca se creó o ya se soltó) y `Destroy` todavía no llegó.
    pub(crate) fn close_without_loop(app: &AndroidApp) {
        let mut finish = Pending::new(ActivityCall::Finish);
        pump(app, |lifecycle_event| {
            finish.advance(app, lifecycle_event);
            None
        });
    }

    /// Repite `finish()` desde el hilo Java, una vez.
    ///
    /// Cubre el fallo típico de una subclase que toca vistas en `finish()`,
    /// prohibido fuera de ese hilo. No hace falta el resultado: si funciona,
    /// llega `Destroy`.
    pub(crate) fn finish_from_java(app: &AndroidApp) {
        let target = app.clone();
        app.run_on_java_main_thread(Box::new(move || {
            let ok = call(&target, ActivityCall::Finish);
            eprintln!("[android-close] Finish from java ok={ok}");
        }));
    }

    fn call(app: &AndroidApp, call: ActivityCall) -> bool {
        call_activity(app.vm_as_ptr(), app.activity_as_ptr(), call)
    }

    const UNKNOWN: u8 = 0;
    const FAILED: u8 = 1;
    const ACCEPTED: u8 = 2;

    /// [`ActivityRequest`] ejecutada en el hilo Java.
    struct Pending {
        call: ActivityCall,
        request: ActivityRequest,
        result: Arc<AtomicU8>,
    }

    impl Pending {
        fn new(call: ActivityCall) -> Self {
            Self {
                call,
                request: ActivityRequest::default(),
                result: Arc::new(AtomicU8::new(UNKNOWN)),
            }
        }

        /// Recoge el resultado pendiente y envía otro intento si toca.
        /// `false` = agotó los intentos seguidos.
        fn advance(&mut self, app: &AndroidApp, lifecycle_event: bool) -> bool {
            match self.result.swap(UNKNOWN, Ordering::AcqRel) {
                UNKNOWN => {}
                result => self.request.completed(result == ACCEPTED),
            }
            if self.request.exhausted() && self.call == ActivityCall::Recreate {
                return false;
            }
            if self.request.should_send(lifecycle_event) {
                let target = app.clone();
                let result = Arc::clone(&self.result);
                let waker = app.create_waker();
                let request = self.call;
                app.run_on_java_main_thread(Box::new(move || {
                    let ok = call(&target, request);
                    eprintln!("[android-close] {request:?} without loop ok={ok}");
                    result.store(if ok { ACCEPTED } else { FAILED }, Ordering::Release);
                    waker.wake();
                }));
            }
            !self.request.exhausted()
        }
    }

    /// Atiende eventos hasta `Destroy`. `on_event` corre al entrar y tras cada
    /// despertar; recibe `true` si fue por el ciclo de vida o por BACK y
    /// devuelve cuánto esperar como máximo (`None`: hasta el próximo evento).
    fn pump(app: &AndroidApp, mut on_event: impl FnMut(bool) -> Option<Duration>) {
        let mut destroyed = false;
        let mut lifecycle_event = true;
        let mut presses = BackPresses::default();
        let requested = Arc::new(AtomicBool::new(false));
        let _receiver = {
            let (requested, waker) = (Arc::clone(&requested), app.create_waker());
            crate::android_platform_back::install(app, move || {
                requested.store(true, Ordering::Release);
                waker.wake();
                true
            })
        };
        while !destroyed {
            let timeout = on_event(lifecycle_event);
            lifecycle_event = false;
            app.poll_events(timeout, |event| {
                if let PollEvent::Main(event) = event {
                    match event {
                        MainEvent::Destroy => destroyed = true,
                        MainEvent::Start
                        | MainEvent::Resume { .. }
                        | MainEvent::InitWindow { .. }
                        | MainEvent::GainedFocus => lifecycle_event = true,
                        _ => {}
                    }
                }
            });
            if !destroyed {
                lifecycle_event |= drain_input(app, &mut presses);
                if requested.swap(false, Ordering::AcqRel) {
                    finish_on_back(app);
                    lifecycle_event = true;
                }
            }
        }
        eprintln!("[android-close] destroy received without event loop");
    }

    fn finish_on_back(app: &AndroidApp) {
        let ok = call(app, ActivityCall::Finish);
        eprintln!("[android-close] back without loop: finish ok={ok}");
    }

    /// Vacía la cola de entrada: sin lector, Android declara un ANR. BACK
    /// pide el cierre y se informa (`true`); el resto se descarta.
    fn drain_input(app: &AndroidApp, presses: &mut BackPresses<i32>) -> bool {
        let mut back = false;
        let Ok(mut events) = app.input_events_iter() else {
            return false;
        };
        while events.next(|event| {
            if let InputEvent::KeyEvent(key) = event
                && key.key_code() == Keycode::Back
                && let Some(press) = match key.action() {
                    KeyAction::Down => Some(BackKey::Down {
                        repeat: key.repeat_count() > 0,
                    }),
                    // Aquí no se conocen los flags; repetir `finish()` es
                    // inocuo y un UP suelto (de otra Activity) ya no cuenta.
                    KeyAction::Up => Some(BackKey::Up { cancelled: false }),
                    _ => None,
                }
                && presses.key(key.device_id(), press)
            {
                back = true;
                finish_on_back(app);
            }
            InputStatus::Handled
        }) {}
        back
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// `finish()` simulado que cuenta llamadas.
    fn finish(calls: &Cell<u32>, ok: bool) -> impl FnOnce() -> bool + '_ {
        move || {
            calls.set(calls.get() + 1);
            ok
        }
    }

    #[test]
    fn back_pide_finish_y_espera_destroy() {
        let calls = Cell::new(0);
        let mut close = CloseState::default();
        assert!(!close.halted());
        assert_eq!(
            close.request(CloseReason::Back, finish(&calls, true)),
            CloseOutcome::Requested
        );
        assert_eq!(close.phase(), ClosePhase::FinishRequested);
        assert!(close.halted());
        assert!(close.destroy_received());
        assert_eq!(close.phase(), ClosePhase::DestroyReceived);
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn peticiones_repetidas_llaman_a_finish_una_sola_vez() {
        let calls = Cell::new(0);
        let mut close = CloseState::default();
        let _ = close.request(CloseReason::Back, finish(&calls, true));
        for reason in [CloseReason::Back, CloseReason::Fatal, CloseReason::Back] {
            assert_eq!(
                close.request(reason, finish(&calls, true)),
                CloseOutcome::AlreadyClosing
            );
        }
        assert_eq!(calls.get(), 1);
        assert_eq!(close.phase(), ClosePhase::FinishRequested);
    }

    #[test]
    fn back_con_finish_fallido_sigue_funcionando_y_admite_otro_intento() {
        let calls = Cell::new(0);
        let mut close = CloseState::default();
        assert_eq!(
            close.request(CloseReason::Back, finish(&calls, false)),
            CloseOutcome::Failed
        );
        assert!(!close.halted());
        assert!(!close.wants_retry());
        assert_eq!(
            close.request(CloseReason::Back, finish(&calls, true)),
            CloseOutcome::Requested
        );
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn fatal_con_finish_fallido_se_detiene_y_reintenta_solo_por_evento() {
        let calls = Cell::new(0);
        let mut close = CloseState::default();
        let _ = close.request(CloseReason::Fatal, finish(&calls, false));
        assert_eq!(close.phase(), ClosePhase::FinishFailed);
        assert!(close.halted() && close.wants_retry());
        // Consultar el estado no reintenta: hace falta otra petición.
        assert_eq!(calls.get(), 1);
        assert_eq!(
            close.request(CloseReason::Back, finish(&calls, true)),
            CloseOutcome::Requested
        );
        assert!(!close.wants_retry());
    }

    #[test]
    fn back_fallido_no_reactiva_una_app_detenida_por_error() {
        let calls = Cell::new(0);
        let mut close = CloseState::default();
        let _ = close.request(CloseReason::Fatal, finish(&calls, false));
        let _ = close.request(CloseReason::Back, finish(&calls, false));
        assert_eq!(close.phase(), ClosePhase::FinishFailed);
        assert!(close.halted());
    }

    #[test]
    fn destroy_sin_peticion_previa_es_valido_e_idempotente() {
        let calls = Cell::new(0);
        let mut close = CloseState::default();
        assert!(close.destroy_received());
        assert!(!close.destroy_received());
        // BACK o error tardíos: no tocan una Activity destruida.
        for reason in [CloseReason::Back, CloseReason::Fatal] {
            assert_eq!(
                close.request(reason, finish(&calls, true)),
                CloseOutcome::AlreadyClosing
            );
        }
        assert_eq!(calls.get(), 0);
        assert_eq!(close.phase(), ClosePhase::DestroyReceived);
    }

    #[test]
    fn error_fatal_seguido_de_destroy_termina_sin_reintentos() {
        let calls = Cell::new(0);
        let mut close = CloseState::default();
        let _ = close.request(CloseReason::Fatal, finish(&calls, false));
        assert!(close.destroy_received());
        assert!(!close.wants_retry());
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn peticion_fallida_se_reintenta_pocas_veces_y_luego_por_eventos() {
        let mut request = ActivityRequest::default();
        for _ in 0..IMMEDIATE_ATTEMPTS {
            assert!(!request.exhausted());
            assert!(request.should_send(false));
            assert!(!request.should_send(true), "solo una en vuelo");
            request.completed(false);
        }
        assert!(request.exhausted());
        assert!(!request.should_send(false), "sin evento no insiste");
        assert!(request.should_send(true));
        request.completed(true);
        assert!(!request.should_send(true), "aceptada: no se repite");
        assert!(!request.exhausted());
    }

    #[test]
    fn reaperturas_sucesivas_obtienen_generaciones_distintas() {
        let generations = Generations::<u8>::new();
        for expected in 1..=20 {
            assert_eq!(
                generations.admit(|| false, || 0),
                Admission::Start(expected)
            );
            generations.mark_closing(expected);
            assert!(generations.end(expected).is_empty());
        }
    }

    #[test]
    fn reapertura_inmediata_espera_a_la_generacion_que_se_cierra() {
        let generations = Generations::<u8>::new();
        assert_eq!(generations.admit(|| false, || 0), Admission::Start(1));
        generations.mark_closing(1);
        assert_eq!(
            generations.admit(|| false, || 7),
            Admission::WaitForPrevious(1)
        );
        assert!(generations.is_active(1));
        assert_eq!(generations.end(1), [7]);
        assert!(!generations.is_active(1));
        assert_eq!(generations.admit(|| false, || 0), Admission::Start(2));
    }

    #[test]
    fn activity_terminada_por_la_app_tambien_hace_esperar() {
        let generations = Generations::<u8>::new();
        assert_eq!(generations.admit(|| false, || 0), Admission::Start(1));
        assert_eq!(
            generations.admit(|| true, || 7),
            Admission::WaitForPrevious(1)
        );
        assert_eq!(generations.end(1), [7]);
    }

    #[test]
    fn generacion_en_uso_rechaza_otra_sin_registrar_espera() {
        let generations = Generations::<u8>::new();
        assert_eq!(generations.admit(|| false, || 0), Admission::Start(1));
        assert_eq!(generations.admit(|| false, || 7), Admission::Busy(1));
        assert!(generations.end(1).is_empty());
    }

    #[test]
    fn eventos_tardios_de_una_generacion_cerrada_no_afectan_a_la_siguiente() {
        let generations = Generations::<u8>::new();
        let _ = generations.admit(|| false, || 0);
        let _ = generations.end(1);
        assert_eq!(generations.admit(|| false, || 0), Admission::Start(2));
        generations.mark_closing(1);
        assert!(generations.end(1).is_empty());
        assert!(generations.is_active(2));
        assert_eq!(generations.admit(|| false, || 7), Admission::Busy(2));
    }

    /// TAREA 012-D: sin respuesta de Java no se hace nada; con relevo se
    /// espera el fin de la otra; el resto se cierra.
    #[test]
    fn pasos_de_la_activity_secundaria() {
        use BusyOutcome::*;
        for active in [true, false] {
            assert_eq!(secondary_step(None, active), SecondaryStep::Wait);
            assert_eq!(
                secondary_step(Some(AskAgain), active),
                SecondaryStep::AskAgain
            );
            for outcome in [Forwarded, Incompatible, OwnerStuck, Unsupported] {
                assert_eq!(secondary_step(Some(outcome), active), SecondaryStep::Finish);
            }
        }
        assert_eq!(secondary_step(Some(TakeOver), true), SecondaryStep::Wait);
        assert_eq!(
            secondary_step(Some(TakeOver), false),
            SecondaryStep::Recreate
        );
        assert!(Forwarded.resolved() && TakeOver.resolved());
        assert!(
            !Incompatible.resolved()
                && !AskAgain.resolved()
                && !OwnerStuck.resolved()
                && !Unsupported.resolved()
        );
        assert_eq!(BusyOutcome::from_java(0), Unsupported);
        assert_eq!(BusyOutcome::from_java(99), Unsupported);
    }

    /// Nunca hay dos generaciones activas, aunque la segunda insista.
    #[test]
    fn la_secundaria_no_obtiene_turno_mientras_la_otra_viva() {
        let generations: Generations<u32> = Generations::new();
        assert_eq!(generations.admit(|| false, || 0), Admission::Start(1));
        for waker in 1..5 {
            assert_eq!(generations.admit(|| false, || waker), Admission::Busy(1));
        }
        assert!(
            generations.watch(1, 9).is_some(),
            "sigue viva: queda registrado"
        );
        assert_eq!(generations.end(1), vec![9]);
        assert_eq!(generations.watch(1, 10), None, "ya terminó");
        assert_eq!(generations.admit(|| false, || 0), Admission::Start(2));
        assert_eq!(generations.end(2), Vec::<u32>::new());
    }

    /// Cada Activity secundaria suelta su despertador al irse: no se acumulan
    /// mientras viva la generación que tiene el motor.
    #[test]
    fn las_secundarias_no_dejan_despertadores() {
        let generations: Generations<std::rc::Rc<()>> = Generations::new();
        let waker = std::rc::Rc::new(());
        generations.admit(|| false, || waker.clone());
        let other = generations.watch(1, waker.clone()).expect("viva");
        for _ in 0..50 {
            let waiter = generations.watch(1, waker.clone()).expect("viva");
            generations.unwatch(waiter);
            generations.unwatch(waiter);
        }
        assert_eq!(std::rc::Rc::strong_count(&waker), 2, "solo queda `other`");
        assert_eq!(generations.end(1).len(), 1);
        generations.unwatch(other);
    }

    /// Una generación que falló queda marcada hasta que termina; la siguiente
    /// no hereda la marca.
    #[test]
    fn generacion_inutilizable() {
        let generations: Generations<u32> = Generations::new();
        generations.admit(|| false, || 0);
        generations.mark_unusable(7);
        assert!(!generations.is_unusable(1));
        generations.mark_unusable(1);
        assert!(generations.is_unusable(1));
        generations.end(1);
        generations.admit(|| false, || 0);
        assert!(!generations.is_unusable(1) && !generations.is_unusable(2));
    }
}
