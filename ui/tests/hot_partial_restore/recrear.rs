//! Android recrea la Activity en el mismo proceso: otro hilo de UI, otro árbol y
//! otra configuración. La conexión con `nui dev` y las vistas ya editadas siguen.

use crate::banco::Turno;
use engine::EngineConfig;
use engine::taffy::prelude::Style;
use engine::tree::{Paint, WidgetTree};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};
use ui::{Scope, UiContext};

fn vista(ui: &mut UiContext<'_>) -> String {
    let _ = ui::view!(ui => Column { key: "rec", Text { key: "a", text: "compilado" } });
    ui::hot::last_registered_view_id().unwrap()
}

fn texto(tree: &WidgetTree, raiz: engine::tree::WidgetId) -> String {
    let columna = tree.children(raiz)[0];
    match tree.paint(tree.children(columna)[0]) {
        Paint::Text { content, .. } => content.to_string(),
        otro => panic!("no es un texto: {otro:?}"),
    }
}

/// Lo que hace la Activity en su hilo: instalar, montar y dibujar.
struct Actividad {
    config: EngineConfig,
    tree: WidgetTree,
    raiz: engine::tree::WidgetId,
    vista: String,
    _scope: Scope,
}

impl Actividad {
    fn crear(direccion: &str) -> Self {
        let mut config = EngineConfig::default();
        ui::hot::install_at(&mut config, direccion);
        let mut tree = WidgetTree::new();
        let raiz = tree.create_widget(None, Style::default(), Paint::None);
        let scope = Scope::new();
        let vista = vista(&mut UiContext::new(&mut tree, &scope, raiz).unwrap());
        Self {
            config,
            tree,
            raiz,
            vista,
            _scope: scope,
        }
    }

    fn frame(&mut self) {
        self.config.on_frame.as_mut().unwrap()(
            &mut self.tree,
            engine::config::FrameInfo::default(),
        );
    }

    fn texto(&self) -> String {
        texto(&self.tree, self.raiz)
    }
}

fn conexion(listener: &TcpListener, espera: Duration) -> Option<TcpStream> {
    listener.set_nonblocking(true).unwrap();
    let hasta = Instant::now() + espera;
    while Instant::now() < hasta {
        if let Ok((stream, _)) = listener.accept() {
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_millis(20)))
                .unwrap();
            return Some(stream);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    None
}

/// Envía una edición y dibuja con `quien` hasta tener la respuesta.
fn editar(server: &mut TcpStream, quien: &mut Actividad, texto: &str, base: u64) -> String {
    let ir = ui_view::encode(
        &ui_view::parse_view(
            format!(r#"Column {{ key: "rec", Text {{ key: "a", text: "{texto}" }} }}"#)
                .parse()
                .unwrap(),
        )
        .unwrap(),
    );
    write!(
        server,
        "NUI 2 rec 1 {base}\nVIEW {} {}\n{ir}",
        quien.vista,
        ir.len()
    )
    .unwrap();
    let mut lector = BufReader::new(server.try_clone().unwrap());
    let mut linea = String::new();
    let hasta = Instant::now() + Duration::from_secs(4);
    while Instant::now() < hasta && !linea.ends_with('\n') {
        quien.frame();
        let _ = lector.read_line(&mut linea);
    }
    linea.trim().to_string()
}

#[test]
fn r99_recrear_la_actividad_conserva_la_conexion_y_lo_editado() {
    let _turno = Turno::tomar();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let direccion = listener.local_addr().unwrap().to_string();
    let mut primera = Actividad::crear(&direccion);
    let mut server = conexion(&listener, Duration::from_secs(4)).expect("la app se conecta");
    assert_eq!(primera.texto(), "compilado");
    let respuesta = editar(&mut server, &mut primera, "editado", 0);
    assert!(respuesta.contains(" 1 OK "), "{respuesta}");
    assert_eq!(primera.texto(), "editado");

    std::thread::scope(|hilos| {
        hilos
            .spawn(|| {
                let mut segunda = Actividad::crear(&direccion);
                assert_eq!(
                    segunda.texto(),
                    "editado",
                    "la vista recreada nace con la última edición"
                );
                assert!(
                    conexion(&listener, Duration::from_millis(400)).is_none(),
                    "una sola conexión por proceso"
                );
                // La cuenta de cambios sigue y contesta la actividad nueva.
                let respuesta = editar(&mut server, &mut segunda, "después", 1);
                assert!(respuesta.contains(" 2 OK "), "{respuesta}");
                assert_eq!(segunda.texto(), "después");
            })
            .join()
            .unwrap();
    });
    // La que se está cerrando ya no atiende mensajes.
    primera.frame();
    assert_eq!(primera.texto(), "editado");
}
