//! Round-trips línea-JSON del protocolo viewer↔server (S1).
//!
//! Sin procesos ni ventanas: los mensajes se escriben en un buffer en
//! memoria y se releen con los mismos helpers que usan los bins reales
//! (`read_line_message` / `write_line_message`).

use std::io::Cursor;

use ui_mcp::doc::{Document, Node, NodeKind, PaintSpec, StyleSpec};
use ui_mcp::protocol::{FromViewer, ToViewer, ViewerError, read_line_message, write_line_message};

/// Documento de muestra con contenido multi-línea (los strings deben
/// escaparse, nunca romper la línea).
fn sample_doc() -> Document {
    let mut root = Node::container("root", NodeKind::Column);
    let mut label = Node::text("label", "línea uno\nlínea dos \"con comillas\"\ty tab");
    label.style = StyleSpec {
        width: Some(ui_mcp::doc::Dimension::Percent(0.5)),
        ..StyleSpec::default()
    };
    root.children.push(label);
    Document {
        title: Some("visor\ncon salto".to_string()),
        background: Some([0.1, 0.1, 0.2, 1.0]),
        root,
    }
}

/// Escribe `message` en un buffer nuevo y devuelve los bytes.
fn write_bytes<T: serde::Serialize>(message: &T) -> Vec<u8> {
    let mut buffer = Cursor::new(Vec::new());
    write_line_message(&mut buffer, message).expect("escritura en memoria");
    buffer.into_inner()
}

#[test]
fn to_viewer_sobrevive_un_ciclo_escritura_lectura() {
    let messages = [
        ToViewer::LoadDoc {
            req: 1,
            doc: Box::new(sample_doc()),
        },
        ToViewer::Snapshot { req: 2 },
        ToViewer::Ping { req: 3 },
        ToViewer::Shutdown { req: 4 },
    ];
    for message in messages {
        let bytes = write_bytes(&message);
        assert!(bytes.ends_with(b"\n"), "una línea termina en \\n");
        let mut reader = Cursor::new(bytes);
        let back: ToViewer = read_line_message(&mut reader)
            .expect("lectura")
            .expect("hay mensaje antes de EOF");
        assert_eq!(back, message);
        assert_eq!(back.req(), message.req());

        // Tras el mensaje, el stream está en EOF limpio.
        let exhausted: Option<ToViewer> = read_line_message(&mut reader).expect("EOF limpio");
        assert!(exhausted.is_none());
    }
}

#[test]
fn from_viewer_sobrevive_un_ciclo_escritura_lectura() {
    let messages = [
        FromViewer::Applied {
            req: 1,
            revision: 42,
            widgets: 7,
        },
        FromViewer::Snapshot {
            req: 2,
            revision: 43,
            tree: serde_json::json!([
                { "ordinal": 0, "parent": null, "rect": [0.0, 0.0, 800.0, 600.0] },
                { "ordinal": 1, "parent": 0, "rect": [16.0, 16.0, 100.0, 50.0] }
            ]),
            scene: serde_json::json!({
                "revision": 3,
                "rects": [
                    { "pos": [16.0, 16.0], "size": [100.0, 50.0],
                      "corner_radius": 4.0, "color": [0.2, 0.4, 0.8, 1.0],
                      "clip": null }
                ],
                "text_spans": []
            }),
        },
        FromViewer::Pong { req: 3 },
        FromViewer::Error {
            req: 4,
            error: ViewerError::KeyNotFound {
                key: "fantasma".to_string(),
            },
        },
    ];
    for message in messages {
        let bytes = write_bytes(&message);
        let mut reader = Cursor::new(bytes);
        let back: FromViewer = read_line_message(&mut reader)
            .expect("lectura")
            .expect("hay mensaje antes de EOF");
        assert_eq!(back, message);
        assert_eq!(back.req(), message.req());
    }
}

/// La serialización NUNCA contiene `\n` crudo (invariante del protocolo
/// línea-JSON, verificada sobre todo el vocabulario incluido un payload
/// con saltos y tabs dentro de los strings).
#[test]
fn ningun_mensaje_emite_saltos_de_linea_crudos() {
    let payload = "a\nb\r\nc\t\"d\"\ne";
    let values: Vec<serde_json::Value> = vec![
        serde_json::to_value(ToViewer::LoadDoc {
            req: 1,
            doc: Box::new(sample_doc()),
        })
        .expect("LoadDoc"),
        serde_json::to_value(FromViewer::Error {
            req: 2,
            error: ViewerError::InvalidDoc {
                message: payload.to_string(),
            },
        })
        .expect("Error"),
    ];
    for value in values {
        let bytes = write_bytes(&value);
        let newlines = bytes.iter().filter(|&&byte| byte == b'\n').count();
        assert_eq!(newlines, 1, "solo el salto FINAL del writeln");
        assert!(bytes.starts_with(b"{"), "un solo objeto por línea");
    }
}

/// Una línea corrupta es `InvalidData` (el receptor decide descartarla),
/// no un panic ni una pérdida silenciosa de EOF.
#[test]
fn linea_corrupta_es_invalid_data() {
    let mut reader = Cursor::new(b"esto no es json\n{\"type\":\"ping\",\"req\":9}\n".to_vec());
    let error = read_line_message::<ToViewer, _>(&mut reader).expect_err("primera línea inválida");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);

    // El stream sigue utilizable: la segunda línea parsea bien.
    let back: ToViewer = read_line_message(&mut reader)
        .expect("lectura")
        .expect("mensaje");
    assert_eq!(back, ToViewer::Ping { req: 9 });
}

/// El visor acepta `\r\n` (tolerancia a emisores CRLF) sin romper el parseo.
#[test]
fn tolera_fines_de_linea_crlf() {
    let mut reader = Cursor::new(b"{\"type\":\"snapshot\",\"req\":11}\r\n".to_vec());
    let back: ToViewer = read_line_message(&mut reader)
        .expect("lectura")
        .expect("mensaje");
    assert_eq!(back, ToViewer::Snapshot { req: 11 });
}

/// El `PaintSpec::Text` con saltos viaja bien por el protocolo (el caso
/// realista de una IA cargando párrafos multi-línea).
#[test]
fn paint_de_texto_multilinea_round_trip() {
    let message = ToViewer::LoadDoc {
        req: 7,
        doc: Box::new(Document {
            title: None,
            background: None,
            root: Node {
                key: "root".to_string(),
                kind: NodeKind::Column,
                style: StyleSpec::default(),
                paint: PaintSpec::Text {
                    text: "párrafo\ncompleto".to_string(),
                    font_size: None,
                    color: None,
                    family: None,
                    weight: None,
                },
                children: Vec::new(),
            },
        }),
    };
    let bytes = write_bytes(&message);
    assert_eq!(bytes.iter().filter(|&&b| b == b'\n').count(), 1);
    let mut reader = Cursor::new(bytes);
    let back: ToViewer = read_line_message(&mut reader)
        .expect("lectura")
        .expect("mensaje");
    assert_eq!(back, message);
}
