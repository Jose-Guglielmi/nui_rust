//! P053: SAVE con la lista de campos sensibles, por el socket real.
#![cfg(debug_assertions)]

use engine::EngineConfig;
use engine::state::Signal;
use engine::taffy::Style;
use engine::tree::{Paint, WidgetTree};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;
use ui::{Scope, UiContext};

const SECRET: &str = "QA_SECRET_013B2_7F92_XYZ";

struct Modelo {
    clave: Signal<String>,
    notas: Signal<String>,
}

fn hex(value: &str) -> String {
    value.bytes().map(|byte| format!("{byte:02x}")).collect()
}

fn save(stream: &mut TcpStream, frame: &str) -> String {
    write!(stream, "NUI 2 guardado 1 0\n{frame}").unwrap();
    stream.flush().unwrap();
    let mut reply = String::new();
    BufReader::new(stream.try_clone().unwrap())
        .read_line(&mut reply)
        .unwrap();
    reply
}

/// El proceso todavía ejecuta la vista sin marcar; los fuentes ya la marcan.
#[test]
fn save_protege_lo_que_los_fuentes_vigentes_declaran_sensible() {
    let file = std::env::temp_dir().join(format!("p053-save-{}", std::process::id()));
    unsafe {
        std::env::set_var("NUI_HOT_STATE_FILE", &file);
        std::env::set_var("NUI_DEV_SESSION", "guardado");
        std::env::set_var("NUI_DEV_GENERATION", "1");
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut config = EngineConfig::default();
    ui::hot::install_at(&mut config, listener.local_addr().unwrap().to_string());
    let (mut server, _) = listener.accept().unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();

    let m = Modelo {
        clave: Signal::new(SECRET.into()),
        notas: Signal::new("nota normal".into()),
    };
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let scope = Scope::new();
    let mut ui = UiContext::new(&mut tree, &scope, root).unwrap();
    let _ = ui::view!(ui => Column {
        key: "raiz",
        TextField { key: "clave", text: bind(m.clave) }
        TextField { key: "notas", text: bind(m.notas) }
    });
    let view = ui::hot::last_registered_view_id().unwrap();

    // Un `nui` anterior envía SAVE sin lista: se sigue aceptando.
    assert!(save(&mut server, "SAVE\n").contains("SAVED 2"));
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .contains(&hex(SECRET))
    );

    let payload = format!("{view}:m.clave\notra:vista#view0:x");
    let reply = save(&mut server, &format!("SAVE {}\n{payload}", payload.len()));
    assert!(reply.contains("SAVED 1"), "{reply}");
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(!saved.contains(&hex(SECRET)));
    assert!(saved.contains(&hex("nota normal")));
    assert_eq!(m.clave.get(), SECRET);

    // Una lista ilegible no puede degradar a "guardar todo".
    let before = std::fs::metadata(&file).unwrap().modified().unwrap();
    write!(server, "NUI 2 guardado 1 0\nSAVE no-es-un-largo\n").unwrap();
    let mut rest = Vec::new();
    let _ = server.read_to_end(&mut rest);
    assert!(!String::from_utf8_lossy(&rest).contains("SAVED"));
    assert_eq!(
        std::fs::metadata(&file).unwrap().modified().unwrap(),
        before
    );
    let _ = std::fs::remove_file(&file);
}
