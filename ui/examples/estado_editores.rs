//! `Signal` enlazado a TextField/TextArea y una lista que se adapta al teclado.
//!
//! ```text
//! cargo run -p ui --example estado_editores
//! ```

use std::rc::Rc;

use engine::state::Signal;

struct Formulario {
    nombre: Signal<String>,
    notas: Signal<String>,
    enviado: Signal<String>,
}

impl Formulario {
    fn enviar(&self) {
        self.enviado.set(format!("Enviado: {}", self.nombre.get()));
    }
}

fn main() -> Result<(), engine::EngineError> {
    let formulario = Rc::new(Formulario {
        nombre: Signal::new(String::new()),
        notas: Signal::new(String::new()),
        enviado: Signal::new("Completá el formulario".to_owned()),
    });
    let modelo = Rc::clone(&formulario);

    ui::app::run(ui::app::App::new("Formulario").root(move |ui| {
        let _vista = ui::view!(ui => Column {
            key: "formulario",
            height: "100%",
            padding: 20,
            gap: 12,
            Text { key: "estado", text: bind(modelo.enviado), color: "#F5F7FA" }
            TextField {
                key: "nombre",
                text: bind(modelo.nombre),
                placeholder: "Nombre y Enter",
                on_submit: action(modelo.enviar),
                a11y_label: "Nombre"
            }
            TextArea {
                key: "notas",
                text: bind(modelo.notas),
                placeholder: "Notas (multilínea)",
                height: 96,
                a11y_label: "Notas"
            }
            Scroll {
                key: "lista",
                direction: "vertical",
                grow: 1,
                shrink: 1,
                Text { key: "fila-1", text: "Contenido desplazable 1", color: "#F5F7FA" }
                Text { key: "fila-2", text: "Contenido desplazable 2", color: "#F5F7FA" }
                Text { key: "fila-3", text: "Contenido desplazable 3", color: "#F5F7FA" }
                Text { key: "fila-4", text: "Contenido desplazable 4", color: "#F5F7FA" }
            }
        });
    }))
}
