//! Banco de pruebas sin ventana para una app NUI.
//!
//! Monta la app completa (`EngineConfig`), avanza cuadros y simula toques y
//! escritura. No abre ventana, no usa GPU y sirve igual en CI. Copialo a
//! `src/banco.rs` y declaralo solo para pruebas, en el módulo de la interfaz:
//!
//! ```rust,ignore
//! #[cfg(test)]
//! #[path = "banco.rs"]
//! mod banco;
//! ```
//!
//! No reemplaza a una prueba en un dispositivo: no comprueba colores, teclado
//! virtual ni rendimiento.
#![allow(dead_code)]

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use engine::EngineConfig;
use engine::config::{FrameInfo, ImeEvent};
use engine::state::{StateRuntime, drain_ui};
use engine::taffy::{Display, Size};
use engine::tree::{Paint, WidgetId, WidgetTree};

/// Las señales comparten una cola por proceso: una prueba a la vez.
static SERIE: Mutex<()> = Mutex::new(());

pub struct Banco {
    config: EngineConfig,
    pub tree: WidgetTree,
    _serie: MutexGuard<'static, ()>,
}

impl Banco {
    /// Monta la app en una ventana imaginaria de 400 × 800.
    pub fn abrir(crear: impl FnOnce() -> EngineConfig) -> Self {
        let serie = SERIE.lock().unwrap_or_else(PoisonError::into_inner);
        let mut banco = Self {
            config: crear(),
            tree: WidgetTree::new(),
            _serie: serie,
        };
        let montar = banco
            .config
            .build_ui
            .take()
            .expect("la app define su vista");
        montar(&mut banco.tree);
        banco.cuadro();
        banco
    }

    /// Un cuadro: navegación, señales, foco y geometría.
    pub fn cuadro(&mut self) {
        // Un `Computed` que depende de otro avanza un nivel por pasada.
        for _ in 0..3 {
            if let Some(al_cuadro) = self.config.on_frame.as_mut() {
                let _ = al_cuadro(&mut self.tree, FrameInfo::default());
            }
            let _ = drain_ui(&StateRuntime::new(), &mut self.tree);
            ui::focus::apply_pending(&mut self.tree);
            if let Some(raiz) = self.tree.root() {
                let ventana = Size {
                    width: 400.0,
                    height: 800.0,
                };
                if self.tree.compute_layout(raiz, ventana) {
                    let _ = self.tree.run_post_layout_hooks();
                }
            }
        }
    }

    /// Avanza cuadros hasta que `condicion` se cumpla. Falla a los 3 segundos.
    pub fn hasta(&mut self, que: &str, mut condicion: impl FnMut(&Self) -> bool) {
        let limite = Instant::now() + Duration::from_secs(3);
        loop {
            self.cuadro();
            if condicion(self) {
                return;
            }
            assert!(
                Instant::now() < limite,
                "no ocurrió: {que}. En pantalla: {:?}",
                self.textos()
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Textos a la vista, de arriba abajo. No incluye páginas tapadas.
    pub fn textos(&self) -> Vec<String> {
        self.nodos_de_texto()
            .into_iter()
            .map(|(_, texto)| texto)
            .collect()
    }

    pub fn hay(&self, texto: &str) -> bool {
        self.textos().iter().any(|t| t == texto)
    }

    /// Toca el control que muestra `texto` (un botón o una fila con `on_click`).
    pub fn tocar(&mut self, texto: &str) {
        let candidatos: Vec<WidgetId> = self
            .nodos_de_texto()
            .into_iter()
            .filter(|(_, t)| t == texto)
            .map(|(id, _)| id)
            .collect();
        for id in candidatos {
            let mut actual = Some(id);
            while let Some(nodo) = actual {
                if self.tree.try_invoke_on_click(nodo) {
                    self.cuadro();
                    return;
                }
                actual = self.tree.parent(nodo);
            }
        }
        panic!(
            "nada para tocar con {texto:?}. En pantalla: {:?}",
            self.textos()
        );
    }

    /// Enfoca el editor que muestra `visible` (su contenido o su indicación) y
    /// escribe `texto` donde está el cursor, sin quitar lo que había.
    pub fn escribir(&mut self, visible: &str, texto: &str) {
        let inicio = self
            .nodos_de_texto()
            .into_iter()
            .find(|(_, t)| t == visible)
            .map(|(id, _)| id);
        let mut actual = inicio;
        while let Some(nodo) = actual {
            self.tree.set_focus(Some(nodo));
            if self.tree.focused() == Some(nodo)
                && self.tree.dispatch_ime(&ImeEvent::Commit(texto.to_owned()))
            {
                self.cuadro();
                return;
            }
            actual = self.tree.parent(nodo);
        }
        panic!(
            "ningún editor muestra {visible:?}. En pantalla: {:?}",
            self.textos()
        );
    }

    /// Reemplaza todo el contenido del editor que muestra `visible`. Con `""`
    /// queda vacío.
    pub fn reemplazar(&mut self, visible: &str, texto: &str) {
        let mut actual = self
            .nodos_de_texto()
            .into_iter()
            .find(|(_, t)| t == visible)
            .map(|(id, _)| id);
        while let Some(nodo) = actual {
            if self.tree.dispatch_accessibility_value(nodo, texto) {
                self.cuadro();
                return;
            }
            actual = self.tree.parent(nodo);
        }
        panic!(
            "ningún editor muestra {visible:?}. En pantalla: {:?}",
            self.textos()
        );
    }

    /// BACK de Android o Escape en escritorio. `false`: nadie lo atendió y la
    /// app se cerraría.
    pub fn atras(&mut self) -> bool {
        let atendido = self.tree.handle_back_for_test(false, false);
        self.cuadro();
        atendido
    }

    fn nodos_de_texto(&self) -> Vec<(WidgetId, String)> {
        let mut salida = Vec::new();
        if let Some(raiz) = self.tree.root() {
            self.juntar(raiz, &mut salida);
        }
        salida
    }

    fn juntar(&self, id: WidgetId, salida: &mut Vec<(WidgetId, String)>) {
        if self.tree.style(id).display == Display::None {
            return;
        }
        if let Paint::Text { content, .. } = self.tree.paint(id) {
            salida.push((id, content.to_string()));
        }
        for hijo in self.tree.children(id) {
            self.juntar(*hijo, salida);
        }
    }
}
