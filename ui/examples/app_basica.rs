//! App mínima con `ui::app`, `view!`, estado reactivo y un componente propio.
//!
//! ```text
//! cargo run -p ui --example app_basica
//! ```

use std::rc::Rc;

use engine::state::Signal;
use engine::tree::WidgetId;
use ui::UiContext;

struct Modelo {
    mensaje: Signal<String>,
}

impl Modelo {
    fn cambiar(&self) {
        self.mensaje.set("¡El estado se actualizó!".to_owned());
    }
}

#[ui::component]
fn Tarjeta(ui: &mut UiContext<'_>, titulo: String, #[default(false)] destacado: bool) -> WidgetId {
    let titulo = if destacado {
        format!("★ {titulo}")
    } else {
        titulo
    };
    ui::view!(ui => Column {
        key: "tarjeta",
        padding: 16,
        background: "#1E2638",
        radius: 12,
        Text { key: "titulo", text: { titulo }, a11y_label: "Mensaje principal", color: "#F5F7FA" }
    })
}

fn main() -> Result<(), engine::EngineError> {
    let modelo = Rc::new(Modelo {
        mensaje: Signal::new("Hola desde ui".to_owned()),
    });
    let modelo_raiz = Rc::clone(&modelo);

    ui::app::run(
        ui::app::App::new("App básica")
            .background("#10141E")
            .root(move |ui| {
                let _vista = ui::view!(ui => Column {
                    key: "raiz",
                    padding: 24,
                    gap: 12,
                    Tarjeta {
                        key: "saludo",
                        titulo: { modelo_raiz.mensaje.get() },
                        destacado: true
                    }
                    Text { key: "mensaje", text: bind(modelo_raiz.mensaje), color: "#F5F7FA" }
                    Button {
                        key: "cambiar",
                        text: "Cambiar",
                        on_click: action(modelo_raiz.cambiar)
                    }
                });
            }),
    )
}
