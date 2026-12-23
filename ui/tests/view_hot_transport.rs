//! Pruebas de extremo a extremo del transporte TCP sin ventana ni GPU.

#![cfg(debug_assertions)]

use engine::{
    EngineConfig,
    taffy::Style,
    tree::{Paint, WidgetTree},
};
use std::{
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};
use ui::{Scope, UiContext};

const IR_OK: &str = r##"Column { key="transport_root" padding=4 Text { key="transport_text" text="Actualizado" } Text { key="transport_extra" text="Nuevo" } }"##;
const IR_REBUILD: &str = r##"Column { key="transport_root" padding=4 Button { key="transport_button" text="Acción" on_click=action(modelo.no_registrada) } }"##;

#[test]
fn parsea_direccion_getprop_y_rechaza_vacia() {
    assert_eq!(
        ui::hot::parse_getprop_hot_addr("127.0.0.1:43123\n"),
        Some("127.0.0.1:43123".to_string())
    );
    assert_eq!(ui::hot::parse_getprop_hot_addr(" \n"), None);
    use ui::hot::HotAddrDecision::{Keep, Stop, Update};
    assert_eq!(
        ui::hot::decide_hot_addr("127.0.0.1:43123", "127.0.0.1:43123\n"),
        Keep
    );
    assert_eq!(
        ui::hot::decide_hot_addr("127.0.0.1:43123", "127.0.0.1:43124\n"),
        Update("127.0.0.1:43124".into())
    );
    assert_eq!(ui::hot::decide_hot_addr("127.0.0.1:43123", " \n"), Stop);
}

#[test]
fn backoff_y_logs_de_fallo_no_inundan() {
    let waits: Vec<_> = (1..=12)
        .map(|attempt| ui::hot::retry_delay(attempt).as_millis())
        .collect();
    assert_eq!(
        waits,
        [
            100, 200, 400, 800, 1600, 3200, 6400, 12800, 25600, 30000, 30000, 30000
        ]
    );
    let logged: Vec<_> = (1..=21)
        .filter(|attempt| ui::hot::should_log_connection_failure(*attempt))
        .collect();
    assert_eq!(logged, [1, 10, 20]);
}

fn accept_until(listener: &TcpListener) -> TcpStream {
    listener.set_nonblocking(true).unwrap();
    let until = Instant::now() + Duration::from_secs(4);
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                // En macOS el socket aceptado hereda el modo no bloqueante del
                // listener: se restaura el modo bloqueante con timeout.
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                return stream;
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < until => {
                thread::sleep(Duration::from_millis(10))
            }
            Err(e) => panic!("accept agotado/error: {e}"),
        }
    }
}

fn send(stream: &mut TcpStream, view: &str, ir: &str, baseline: u64) {
    write!(
        stream,
        "NUI 2 transporte 1 {baseline}\nVIEW {view} {}\n{ir}",
        ir.len()
    )
    .unwrap();
    stream.flush().unwrap();
}

fn send_status(stream: &mut TcpStream, command: &str, body: &str, baseline: u64) {
    write!(
        stream,
        "NUI 2 transporte 1 {baseline}\n{command} {}\n{body}",
        body.len()
    )
    .unwrap();
    stream.flush().unwrap();
}

fn send_control(stream: &mut TcpStream, command: &str, baseline: u64) {
    write!(stream, "NUI 2 transporte 1 {baseline}\n{command}\n").unwrap();
    stream.flush().unwrap();
}

fn pump_until(tree: &mut WidgetTree) {
    let until = Instant::now() + Duration::from_secs(2);
    while Instant::now() < until {
        if ui::hot::pump(tree) != 0 {
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("el bombeo no recibió la solicitud");
}

#[test]
fn tcp_aplica_rebuild_ignora_malformado_y_reconecta() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mut config = EngineConfig::default();
    ui::hot::install_at(&mut config, addr.to_string());
    let mut server = accept_until(&listener);

    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);
    let mut scope = Scope::new();
    let mut context = UiContext::new(&mut tree, &scope, root).unwrap();
    let _view = ui::view!(context => Column {
        key: "transport_root", padding: 4,
        Text { key: "transport_text", text: "Inicial" }
    });
    let view_id = ui::hot::last_registered_view_id().unwrap();
    drop(context);

    // Una extensión desconocida se ignora sin cerrar la conexión.
    send_control(&mut server, "FUTURE", 0);
    send(&mut server, &view_id, IR_OK, 0);
    pump_until(&mut tree);
    let mut response = String::new();
    BufReader::new(server.try_clone().unwrap())
        .read_line(&mut response)
        .unwrap();
    assert_eq!(
        response.trim(),
        format!("NUI_REPLY 2 transporte 1 1 OK {view_id} 1 1 0 0")
    );
    let text_id = *tree
        .children(*tree.children(root).first().unwrap())
        .first()
        .unwrap();
    assert!(matches!(tree.paint(text_id), Paint::Text { content, .. } if content == "Actualizado"));

    let before = format!("{:?}", tree.children(root));
    send(&mut server, &view_id, IR_REBUILD, 1);
    pump_until(&mut tree);
    response.clear();
    BufReader::new(server.try_clone().unwrap())
        .read_line(&mut response)
        .unwrap();
    assert!(
        response.starts_with(&format!("NUI_REPLY 2 transporte 1 1 REBUILD {view_id} ")),
        "{response:?}"
    );
    assert_eq!(
        format!("{:?}", tree.children(root)),
        before,
        "REBUILD debe no mutar"
    );

    drop(server);
    drop(listener);
    let restarted = TcpListener::bind(addr).unwrap();
    let mut server2 = accept_until(&restarted);
    send(&mut server2, &view_id, IR_OK, 1);
    pump_until(&mut tree);
    response.clear();
    BufReader::new(server2.try_clone().unwrap())
        .read_line(&mut response)
        .unwrap();
    assert_eq!(
        response.trim(),
        format!("NUI_REPLY 2 transporte 1 2 OK {view_id} 0 0 0 0")
    );
    scope.dismount(&mut tree);
}

fn text_contents(tree: &WidgetTree, root: engine::tree::WidgetId, out: &mut Vec<String>) {
    if let Paint::Text { content, .. } = tree.paint(root) {
        out.push(content.clone());
    }
    for child in tree.children(root) {
        text_contents(tree, *child, out);
    }
}

#[test]
fn tcp_error_monta_reemplaza_y_clear_desmonta_overlay_sin_cerrar_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut config = EngineConfig::default();
    ui::hot::install_at(&mut config, listener.local_addr().unwrap().to_string());
    let mut server = accept_until(&listener);
    let mut tree = WidgetTree::new();
    let root = tree.create_widget(None, Style::default(), Paint::None);

    // Una extensión futura/desconocida debe ignorarse y no cerrar TCP.
    send_control(&mut server, "FUTURE", 0);
    let first = "error de parseo: prop no permitida";
    send_status(&mut server, "ERROR", first, 0);
    pump_until(&mut tree);
    let mut texts = Vec::new();
    text_contents(&tree, root, &mut texts);
    assert!(texts.contains(&"Error de hot reload".to_string()));
    assert!(texts.contains(&first.to_string()));

    let second = "cargo build: src/main.rs:12: error[E0001]";
    send_status(&mut server, "ERROR", second, 0);
    pump_until(&mut tree);
    let mut texts = Vec::new();
    text_contents(&tree, root, &mut texts);
    assert!(texts.contains(&second.to_string()));
    assert!(
        !texts.contains(&first.to_string()),
        "ERROR reemplaza al anterior"
    );

    send_control(&mut server, "CLEAR", 0);
    pump_until(&mut tree);
    let mut texts = Vec::new();
    text_contents(&tree, root, &mut texts);
    assert!(!texts.contains(&"Error de hot reload".to_string()));
}
