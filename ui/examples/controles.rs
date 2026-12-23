//! Ejemplo de Switch y Slider controlados desde señales en `view!`.
//!
//! ```text
//! cargo run -p ui --example controles
//! ```

use std::rc::Rc;

use engine::state::Signal;

struct Modelo {
    wifi: Signal<bool>,
    brillo: Signal<f32>,
    cambios: Signal<u32>,
}

impl Modelo {
    fn al_cambiar_control(&self) {
        self.cambios.set(self.cambios.get() + 1);
    }
}

fn main() -> Result<(), engine::EngineError> {
    let modelo = Rc::new(Modelo {
        wifi: Signal::new(true),
        brillo: Signal::new(35.0),
        cambios: Signal::new(0),
    });
    let modelo_raiz = Rc::clone(&modelo);

    ui::app::run(
        ui::app::App::new("Controles")
            .background("#10141E")
            .root(move |ui| {
                let _vista = ui::view!(ui => Column {
                    key: "controles",
                    padding: 28,
                    gap: 20,
                    background: "#10141E",
                    Text {
                        key: "titulo",
                        text: "Controles básicos",
                        font_size: 24,
                        color: "#F5F7FA"
                    }
                    Switch {
                        key: "wifi",
                        label: "Wi-Fi",
                        checked: bind(modelo_raiz.wifi),
                        on_change: action(modelo_raiz.al_cambiar_control),
                        color: "#F5F7FA"
                    }
                    Text {
                        key: "brillo-label",
                        text: "Brillo de pantalla",
                        color: "#F5F7FA"
                    }
                    Slider {
                        key: "brillo",
                        label: "Brillo de pantalla",
                        value: bind(modelo_raiz.brillo),
                        min: 0,
                        max: 100,
                        step: 5,
                        width: 260,
                        on_change: action(modelo_raiz.al_cambiar_control)
                    }
                    Text {
                        key: "ayuda",
                        text: "Usá las flechas o arrastrá el control.",
                        color: "#F5F7FA"
                    }
                });
            }),
    )
}
