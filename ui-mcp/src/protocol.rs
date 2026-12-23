//! Protocolo línea-JSON entre el servidor MCP y el visor.
//!
//! Cada mensaje es UNA línea JSON en stdin/stdout del visor (`ToViewer` va
//! hacia el visor, `FromViewer` viene del visor). El `req` correlaciona la
//! respuesta con la petición: el servidor NUNCA considera un cambio
//! aplicado sin el ack del visor con el mismo `req` (el coalescing de la
//! señal de versión del motor puede descartar peticiones intermedias).
//!
//! Garantía de línea: `serde_json::to_string` jamás emite `\n` crudo (los
//! strings se escapan) y
//! [`write_line_message`](crate::protocol::write_line_message) lo verifica
//! antes de
//! escribir; `tree`/`scene` viajan como `serde_json::Value` ya serializado
//! sin saltos de línea.

use std::io::{self, BufRead, Write};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// Comando del servidor hacia el visor.
///
/// Formato wire: enum internamente etiquetada —
/// `{"type":"load_doc","req":1,"doc":{...}}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToViewer {
    /// Carga el documento completo (el visor reconstruye el árbol).
    ///
    /// `Document` va en `Box` (clippy large_enum_variant: 304 B vs 8 B del
    /// resto de variantes). Serde trata `Box<T>` como `T`: el wire JSON NO
    /// cambia (`{"type":"load_doc","req":N,"doc":{...}}`), verificado por
    /// los tests de round-trip.
    LoadDoc {
        /// Id de correlación; el visor lo devuelve en el ack.
        req: u64,
        /// Documento a aplicar (ya validado por el servidor).
        doc: Box<crate::doc::Document>,
    },
    /// Pide el snapshot actual del árbol y de la escena.
    Snapshot {
        /// Id de correlación.
        req: u64,
    },
    /// Latido: verifica que el visor está vivo y procesa frames.
    Ping {
        /// Id de correlación.
        req: u64,
    },
    /// Apagado limpio: el visor responde el ack y sale con código 0.
    Shutdown {
        /// Id de correlación.
        req: u64,
    },
}

impl ToViewer {
    /// El `req` de correlación del comando.
    #[must_use]
    pub fn req(&self) -> u64 {
        match self {
            Self::LoadDoc { req, .. }
            | Self::Snapshot { req }
            | Self::Ping { req }
            | Self::Shutdown { req } => *req,
        }
    }
}

/// Respuesta del visor hacia el servidor.
///
/// Formato wire: enum internamente etiquetada —
/// `{"type":"applied","req":1,"revision":7,"widgets":3}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromViewer {
    /// Ack de `LoadDoc` (y de `Shutdown`): el árbol ya fue reconstruido.
    Applied {
        /// Id de correlación de la petición atendida.
        req: u64,
        /// Revisión del árbol tras el rebuild (`WidgetTree::revision`).
        revision: u64,
        /// Cantidad de widgets creados (incluye la raíz).
        widgets: usize,
    },
    /// Respuesta a `Snapshot`: estado del árbol y de la escena.
    Snapshot {
        /// Id de correlación.
        req: u64,
        /// Revisión del árbol al momento del snapshot.
        revision: u64,
        /// Árbol serializado (ver [`crate::snapshot`]: ordinales, estilos,
        /// rects por widget, scroll).
        tree: serde_json::Value,
        /// Escena serializada (rects con clip y tramos de texto).
        scene: serde_json::Value,
    },
    /// Respuesta a `Ping`.
    Pong {
        /// Id de correlación.
        req: u64,
    },
    /// Error del visor procesando la petición.
    Error {
        /// Id de correlación (0 si el error es anterior al parseo del req).
        req: u64,
        /// Detalle del error.
        error: ViewerError,
    },
}

impl FromViewer {
    /// El `req` de correlación de la respuesta.
    #[must_use]
    pub fn req(&self) -> u64 {
        match self {
            Self::Applied { req, .. }
            | Self::Snapshot { req, .. }
            | Self::Pong { req }
            | Self::Error { req, .. } => *req,
        }
    }
}

/// Error tipado que el visor reporta en [`FromViewer::Error`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum ViewerError {
    /// El documento recibido es inválido (el visor no valida igual que el
    /// servidor; este error no debería ocurrir con el flujo normal).
    InvalidDoc {
        /// Motivo en texto plano.
        message: String,
    },
    /// Mutación direccionando una clave que el visor no conoce (no existe
    /// en v1: las mutaciones llegan como documentos completos).
    KeyNotFound {
        /// Clave inexistente.
        key: String,
    },
    /// Fallo interno del visor (p. ej. error de IO construyendo el
    /// snapshot).
    Internal {
        /// Detalle en texto plano.
        message: String,
    },
    /// El visor está cerrándose y no acepta más comandos.
    ShuttingDown,
}

impl std::fmt::Display for ViewerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidDoc { message } => write!(f, "documento inválido: {message}"),
            Self::KeyNotFound { key } => write!(f, "clave no encontrada en el visor: {key:?}"),
            Self::Internal { message } => write!(f, "fallo interno del visor: {message}"),
            Self::ShuttingDown => write!(f, "el visor está cerrándose"),
        }
    }
}

/// Lee UN mensaje (una línea JSON) del lector.
///
/// * Devuelve `Ok(None)` en EOF limpio (el par cerró el stream).
/// * Una línea que no parsea como `T` es error `InvalidData` (el llamador
///   decide: en el visor se loguea a stderr y se descarta).
/// * Se tolera `\r\n` (se recorta antes de parsear).
pub fn read_line_message<T: DeserializeOwned, R: BufRead>(reader: &mut R) -> io::Result<Option<T>> {
    let mut line = String::new();
    let bytes = reader.read_line(&mut line)?;
    if bytes == 0 {
        return Ok(None);
    }
    let trimmed = line.trim_end_matches(['\n', '\r']);
    serde_json::from_str(trimmed)
        .map(Some)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// Escribe UN mensaje como una línea JSON y FLUSHEA siempre.
///
/// Falla con `InvalidData` si la serialización contuviera un `\n` crudo
/// (rompería la franja línea-a-línea del protocolo); con `serde_json`
/// esto no ocurre — el guard es defensa explícita del contrato.
pub fn write_line_message<T: Serialize, W: Write>(writer: &mut W, value: &T) -> io::Result<()> {
    let line = serde_json::to_string(value)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if line.contains('\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "el mensaje contiene un salto de línea crudo; rompería el protocolo línea-JSON",
        ));
    }
    writeln!(writer, "{line}")?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::{Document, Node, NodeKind};
    use std::io::Cursor;

    #[test]
    fn to_viewer_round_trips() {
        let mut doc = Document::default();
        doc.root.children.push(Node::text("t", "hola"));
        let messages = [
            ToViewer::LoadDoc {
                req: 1,
                doc: Box::new(doc),
            },
            ToViewer::Snapshot { req: 2 },
            ToViewer::Ping { req: 3 },
            ToViewer::Shutdown { req: 4 },
        ];
        for message in messages {
            let mut buffer = Cursor::new(Vec::new());
            write_line_message(&mut buffer, &message).expect("escribe");
            buffer.set_position(0);
            let back: ToViewer = read_line_message(&mut buffer)
                .expect("lee")
                .expect("no EOF");
            assert_eq!(back, message);
            assert_eq!(back.req(), message.req());
        }
    }

    #[test]
    fn from_viewer_round_trips() {
        let messages = [
            FromViewer::Applied {
                req: 1,
                revision: 7,
                widgets: 3,
            },
            FromViewer::Snapshot {
                req: 2,
                revision: 9,
                tree: serde_json::json!([{ "ordinal": 0, "parent": null }]),
                scene: serde_json::json!({ "rects": [], "text_spans": [] }),
            },
            FromViewer::Pong { req: 3 },
            FromViewer::Error {
                req: 4,
                error: ViewerError::InvalidDoc {
                    message: "boom".to_string(),
                },
            },
        ];
        for message in messages {
            let mut buffer = Cursor::new(Vec::new());
            write_line_message(&mut buffer, &message).expect("escribe");
            buffer.set_position(0);
            let back: FromViewer = read_line_message(&mut buffer)
                .expect("lee")
                .expect("no EOF");
            assert_eq!(back, message);
        }
    }

    /// La serialización de TODO el vocabulary del protocolo produce una
    /// sola línea: nunca hay `\n` crudo dentro del payload.
    #[test]
    fn serialization_is_always_single_line() {
        // Inicializador estructural (clippy field_reassign_with_default);
        // el único uso mut posterior es `children.push` (método, no
        // reasignación de campo).
        let mut doc = Document {
            title: Some("título con\nsalto \"y comillas\"".to_string()),
            ..Document::default()
        };
        doc.root.children.push(Node {
            key: "n".to_string(),
            kind: NodeKind::Text,
            style: crate::doc::StyleSpec::default(),
            paint: crate::doc::PaintSpec::Text {
                text: "línea1\nlínea2\tcon\ttab".to_string(),
                font_size: None,
                color: None,
                family: None,
                weight: None,
            },
            children: Vec::new(),
        });
        let messages: Vec<serde_json::Value> = vec![
            serde_json::to_value(ToViewer::LoadDoc {
                req: 1,
                doc: Box::new(doc),
            })
            .expect("load_doc"),
            serde_json::to_value(ToViewer::Snapshot { req: 2 }).expect("snapshot"),
            serde_json::to_value(FromViewer::Error {
                req: 3,
                error: ViewerError::Internal {
                    message: "falla\nmultilínea".to_string(),
                },
            })
            .expect("error"),
        ];
        for value in messages {
            let mut buffer = Cursor::new(Vec::new());
            write_line_message(&mut buffer, &value).expect("escribe");
            let bytes = buffer.into_inner();
            let newlines = bytes.iter().filter(|&&b| b == b'\n').count();
            assert_eq!(newlines, 1, "exactamente el salto final: {newlines}");
            assert!(bytes.ends_with(b"\n"), "termina en salto de línea");
        }
    }

    #[test]
    fn eof_and_invalid_lines() {
        let mut empty = Cursor::new(Vec::new());
        let none: Option<ToViewer> = read_line_message(&mut empty).expect("EOF limpio");
        assert!(none.is_none());

        let mut garbage = Cursor::new(b"no es json\n".to_vec());
        let error = read_line_message::<ToViewer, _>(&mut garbage).expect_err("línea inválida");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);

        // \r\n tolerado.
        let mut crlf = Cursor::new(b"{\"type\":\"ping\",\"req\":5}\r\n".to_vec());
        let back: ToViewer = read_line_message(&mut crlf).expect("lee").expect("mensaje");
        assert_eq!(back, ToViewer::Ping { req: 5 });
    }
}
