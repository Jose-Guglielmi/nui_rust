//! Navegación retenida, imagen embebida y persistencia fallible de un Store.
//!
//! ```text
//! cargo run -p ui --example navegacion_persistencia
//! ```

use std::{rc::Rc, sync::Arc};

use engine::error::PersistError;
use engine::state::persistence::{ErrorHook, PersistHandle, file_codec, persist_fallible};
use engine::state::{Signal, Store};
use ui::{UiContext, nav::Navigator};

const PIXEL_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0,
    0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

struct Estado {
    borrador: Signal<String>,
    guardado: Store<String>,
    texto_guardado: Signal<String>,
    _persistencia: Option<PersistHandle>,
}

impl Estado {
    fn guardar(&self) {
        let valor = self.borrador.get();
        self.guardado.dispatch(|actual| *actual = valor.clone());
        self.texto_guardado.set(valor);
    }
}

struct AccionesNav {
    nav: Navigator,
}

impl AccionesNav {
    fn mostrar_guardado(&self) {
        self.nav.push("guardado");
    }

    fn volver(&self) {
        self.nav.pop();
    }
}

fn conectar_persistencia(store: &Store<String>) -> Result<PersistHandle, PersistError> {
    let directory = engine::storage_dir("ui-guia-apps")?;
    let codec = file_codec(
        directory.join("favorito.txt"),
        |value: &String| Ok(value.as_bytes().to_vec()),
        |bytes: &[u8]| {
            String::from_utf8(bytes.to_vec())
                .map_err(|error| PersistError::corrupt(error.to_string()))
        },
    );
    let on_error: ErrorHook = Arc::new(|error| {
        eprintln!("Error de persistencia: {error:?}");
    });
    Ok(persist_fallible(store, codec, Some(on_error)))
}

fn inicio(ui: &mut UiContext<'_>, estado: &Rc<Estado>, acciones: &Rc<AccionesNav>) {
    let _vista = ui::view!(ui => Column {
        key: "inicio",
        padding: 20,
        gap: 12,
        Image {
            key: "marca",
            src: { ui::ImageSource::Asset(PIXEL_PNG) },
            width: 48,
            height: 48,
            fit: "contain",
            alt: "Imagen de muestra"
        }
        TextField {
            key: "favorito",
            text: bind(estado.borrador),
            placeholder: "Escribí un favorito y presioná Enter",
            on_submit: action(estado.guardar),
            a11y_label: "Favorito"
        }
        Button {
            key: "abrir",
            text: "Ver guardado",
            on_click: action(acciones.mostrar_guardado)
        }
        Text { key: "actual", text: bind(estado.texto_guardado), color: "#F5F7FA" }
    });
}

fn pagina_guardado(ui: &mut UiContext<'_>, estado: &Rc<Estado>, acciones: &Rc<AccionesNav>) {
    let _vista = ui::view!(ui => Column {
        key: "guardado",
        padding: 20,
        gap: 12,
        Text { key: "titulo", text: "Valor guardado", color: "#F5F7FA" }
        Text { key: "valor", text: bind(estado.texto_guardado), color: "#F5F7FA" }
        Button {
            key: "volver",
            text: "Volver",
            on_click: action(acciones.volver)
        }
    });
}

fn main() -> Result<(), engine::EngineError> {
    ui::app::run(ui::app::App::new("Navegación y persistencia").lazy(|app| {
        // La fábrica corre al entrar en build_ui, cuando Android ya inyectó
        // su directorio de almacenamiento.
        let guardado = Store::new(String::new());
        let persistencia = match conectar_persistencia(&guardado) {
            Ok(handle) => Some(handle),
            Err(error) => {
                eprintln!("No se pudo conectar la persistencia: {error:?}");
                None
            }
        };
        let estado = Rc::new(Estado {
            borrador: Signal::new(String::new()),
            texto_guardado: Signal::new(guardado.get()),
            guardado,
            _persistencia: persistencia,
        });

        let nav = Navigator::new();
        let acciones = Rc::new(AccionesNav { nav: nav.clone() });
        {
            let estado = Rc::clone(&estado);
            let acciones = Rc::clone(&acciones);
            nav.route("inicio", move |ui, _| inicio(ui, &estado, &acciones));
        }
        {
            let estado = Rc::clone(&estado);
            let acciones = Rc::clone(&acciones);
            nav.route("guardado", move |ui, _| {
                pagina_guardado(ui, &estado, &acciones)
            });
        }
        nav.start("inicio");
        app.navigator(nav)
    }))
}
