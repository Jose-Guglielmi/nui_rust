//! Contador: una señal, dos acciones y una vista.
//!
//! Con `nui dev` abierto, cambiá un color o un texto dentro de `view!` y
//! guardá: se ve al instante y el contador conserva su valor.

use std::rc::Rc;

use engine::EngineConfig;
use engine::state::Signal;
use ui::UiContext;
use ui::app::App;

struct Contador {
    valor: Signal<i32>,
}

impl Contador {
    fn incrementar(&self) {
        self.valor.update(|valor| *valor += 1);
    }

    fn reiniciar(&self) {
        self.valor.set(0);
    }
}

pub fn demo_config() -> EngineConfig {
    ui::app::config(App::new("Contador").background("#0F1420").root(pantalla))
}

fn pantalla(ui: &mut UiContext<'_>) {
    let contador = Rc::new(Contador {
        valor: Signal::new(0),
    });
    // Conserva el valor también cuando `nui dev` tiene que recompilar.
    ui::hot::keep("contador", &contador.valor);

    let _ = ui::view!(ui => Column {
        key: "pantalla",
        width: "100%",
        height: "100%",
        padding: 24,
        gap: 16,
        align: "center",
        justify: "center",
        Text { key: "valor", text: bind(contador.valor), font_size: 64, color: "#F5F7FA" }
        Button {
            key: "incrementar",
            text: "Incrementar",
            width: 240,
            height: 48,
            background: "#3D7BFF",
            color: "#FFFFFF",
            on_click: action(contador.incrementar)
        }
        Button {
            key: "reiniciar",
            text: "Reiniciar",
            width: 240,
            height: 48,
            background: "#2A3550",
            color: "#F5F7FA",
            on_click: action(contador.reiniciar)
        }
    });
}

#[cfg(test)]
#[path = "banco.rs"]
mod banco;

#[cfg(test)]
mod pruebas {
    use super::{banco::Banco, demo_config};

    #[test]
    fn cuenta_y_reinicia() {
        let mut app = Banco::abrir(demo_config);
        assert!(app.hay("0"));
        app.tocar("Incrementar");
        app.tocar("Incrementar");
        assert!(app.hay("2"));
        app.tocar("Reiniciar");
        assert!(app.hay("0"));
    }
}
