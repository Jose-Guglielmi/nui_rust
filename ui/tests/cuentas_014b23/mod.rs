//! App sin ventana para las pruebas de cambio de cuenta (014-B2.3). Datos sintéticos.
//!
//! Un frame sigue el orden de `engine/src/app.rs`: avisos de despertar, a lo sumo un
//! drenaje más, pintado y, recién después, el manejador que monta páginas.

#![allow(dead_code)]

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use engine::EngineConfig;
use engine::config::FrameInfo;
use engine::state::{DrainBudget, StateRuntime, drain_ui};
use engine::tree::{Paint, WidgetId, WidgetTree};
use ui::app::App;
use ui::nav::Navigator;

pub const TOPE: Duration = Duration::from_secs(10);
pub const A: &str = "QA_PRIVATE_ACCOUNT_A";
pub const B: &str = "QA_PRIVATE_ACCOUNT_B";
pub const C: &str = "QA_PRIVATE_ACCOUNT_C";

/// Cuenta inventada.
#[derive(Debug, PartialEq)]
pub struct Cuenta {
    pub marcador: &'static str,
    pub usuario: &'static str,
    pub cliente: u32,
    pub saldo: i64,
    pub pedidos: &'static [(&'static str, i64)],
}

pub const CUENTAS: [Cuenta; 3] = [
    Cuenta {
        marcador: A,
        usuario: "Ana",
        cliente: 154,
        saldo: 125_000,
        pedidos: &[("A-001", 70_000), ("A-001-bis", 30_000)],
    },
    Cuenta {
        marcador: B,
        usuario: "Bruno",
        cliente: 782,
        saldo: 8_900,
        pedidos: &[("B-002", 5_000)],
    },
    Cuenta {
        marcador: C,
        usuario: "Carla",
        cliente: 991,
        saldo: 0,
        pedidos: &[],
    },
];

/// El drenaje de señales y el ejecutor son del proceso: una prueba por vez.
static SERIE: Mutex<()> = Mutex::new(());

pub fn en_serie() -> MutexGuard<'static, ()> {
    SERIE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Qué hace el bucle entre frames.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Bucle {
    /// winit en macOS: atiende los avisos encadenados antes de redibujar.
    AtiendeAvisos,
    /// Peor caso: un drenaje por frame. Ocurre en la app cuando el drenaje agotó su
    /// presupuesto, porque lo que queda en la cola no vuelve a despertar.
    UnDrenajePorFrame,
}

pub struct Mundo {
    config: EngineConfig,
    pub tree: WidgetTree,
    pub nav: Navigator,
    pub runtime: StateRuntime,
    avisos: mpsc::Receiver<()>,
    pub bucle: Bucle,
    /// Lo que se pintó en cada frame desde la última limpieza.
    pub frames: Vec<String>,
    presupuesto: DrainBudget,
    _serie: MutexGuard<'static, ()>,
}

impl Mundo {
    /// App con las rutas que registre `rutas`, ya asentada en la inicial.
    pub fn nuevo(bucle: Bucle, rutas: impl FnOnce(&Navigator)) -> Self {
        let serie = en_serie();
        Self::con_serie(serie, bucle, rutas)
    }

    /// Como [`Self::nuevo`], si la prueba ya tomó el turno para crear su estado.
    pub fn con_serie(
        serie: MutexGuard<'static, ()>,
        bucle: Bucle,
        rutas: impl FnOnce(&Navigator),
    ) -> Self {
        let (envio, avisos) = mpsc::channel();
        let runtime = StateRuntime::new();
        let presupuesto = runtime.drain_budget();
        runtime.set_wake(Arc::new(move || {
            let _ = envio.send(());
        }));
        let nav = Navigator::new();
        rutas(&nav);
        let mut config = ui::app::config(App::new("Cuentas").navigator(nav.clone()));
        let mut tree = WidgetTree::new();
        config.build_ui.take().unwrap()(&mut tree);
        let mut mundo = Self {
            config,
            tree,
            nav,
            runtime,
            avisos,
            bucle,
            frames: Vec::new(),
            presupuesto,
            _serie: serie,
        };
        mundo.asentar();
        mundo.frames.clear();
        mundo
    }

    /// Un drenaje solo admite `n` invocaciones.
    pub fn limitar(&self, n: usize) {
        self.runtime.set_drain_budget(DrainBudget {
            max_invocations: Some(n),
            max_duration: None,
        });
    }

    pub fn drenar(&mut self) -> bool {
        drain_ui(&self.runtime, &mut self.tree)
    }

    /// Lo que pasa antes de pintar.
    pub fn antes_de_pintar(&mut self) {
        if self.bucle == Bucle::AtiendeAvisos {
            let mut vueltas = 0;
            while self.avisos.try_recv().is_ok() {
                self.drenar();
                vueltas += 1;
                assert!(vueltas < 100_000, "los avisos no terminan");
            }
        }
        if self.runtime.has_pending() {
            self.drenar();
        }
    }

    /// Un frame. Retorna si hay que pedir otro.
    pub fn frame(&mut self) -> bool {
        self.antes_de_pintar();
        self.frames.push(self.pantalla());
        let otro = self.config.on_frame.as_mut().unwrap()(&mut self.tree, FrameInfo::default());
        otro || self.runtime.has_pending()
    }

    /// Frames hasta que la app deja de pedirlos. Retorna cuántos.
    pub fn asentar(&mut self) -> usize {
        for hechos in 1..5_000 {
            if !self.frame() {
                return hechos;
            }
        }
        panic!("la app no deja de pedir frames");
    }

    /// Espera, sin dormir, a que otro hilo despierte a la app.
    pub fn esperar_aviso(&mut self) {
        self.avisos.recv_timeout(TOPE).expect("aviso de despertar");
        self.drenar();
    }

    /// Textos del árbol: lo que se pintaría ahora.
    pub fn pantalla(&self) -> String {
        fn recorrer(tree: &WidgetTree, id: WidgetId, out: &mut Vec<String>) {
            if let Paint::Text { content, .. } = tree.paint(id) {
                out.push(content.clone());
            }
            for hijo in tree.children(id) {
                recorrer(tree, *hijo, out);
            }
        }
        let mut out = Vec::new();
        recorrer(&self.tree, self.tree.root().unwrap(), &mut out);
        out.join("|")
    }

    pub fn frames_con(&self, dato: &str) -> usize {
        self.frames.iter().filter(|f| f.contains(dato)).count()
    }
}

impl Drop for Mundo {
    fn drop(&mut self) {
        self.runtime.clear_wake();
        self.runtime.set_drain_budget(self.presupuesto);
        self.tree = WidgetTree::new();
        for _ in 0..1_000 {
            if !self.runtime.has_pending() {
                break;
            }
            self.drenar();
        }
    }
}

/// Espera activa acotada a una condición que cumple otro hilo.
pub fn hasta(mensaje: &str, mut listo: impl FnMut() -> bool) {
    let limite = Instant::now() + TOPE;
    while !listo() {
        assert!(Instant::now() < limite, "{mensaje}");
        std::thread::yield_now();
    }
}
