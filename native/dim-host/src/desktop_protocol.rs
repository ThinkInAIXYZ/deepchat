use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{self, Read, Write};

pub const PROTOCOL_VERSION: u16 = 1;
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HandshakeRequest {
    pub protocol_version: u16,
    pub product_version: String,
    pub nonce: String,
    pub capability_scope: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HandshakeResponse {
    pub protocol_version: u16,
    pub host_version: String,
    pub capabilities: Vec<String>,
    pub nonce: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Request {
    Handshake(HandshakeRequest),
    Ping { request_id: String },
    Cancel { cancellation_id: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Response {
    Handshake(HandshakeResponse),
    Pong { request_id: String },
    Accepted { cancellation_id: String },
    Error { code: ErrorCode, message: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidFrame,
    InvalidRequest,
    UnsupportedVersion,
    Unauthorized,
}

pub fn encode<T: Serialize>(value: &T) -> io::Result<Vec<u8>> {
    let payload = serde_json::to_vec(value).map_err(io::Error::other)?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "frame too large",
        ));
    }
    let length = u32::try_from(payload.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame too large"))?;
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&length.to_be_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

pub fn decode<T: for<'de> Deserialize<'de>>(reader: &mut impl Read) -> io::Result<T> {
    let mut length = [0; 4];
    reader.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    if length > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    let mut payload = vec![0; length];
    reader.read_exact(&mut payload)?;
    serde_json::from_slice(&payload).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid frame: {error}"),
        )
    })
}

pub fn handle_handshake(request: HandshakeRequest) -> Response {
    if request.protocol_version != PROTOCOL_VERSION {
        return Response::Error {
            code: ErrorCode::UnsupportedVersion,
            message: "Unsupported desktop protocol version".into(),
        };
    }
    if request.nonce.is_empty() || request.product_version.is_empty() {
        return Response::Error {
            code: ErrorCode::InvalidRequest,
            message: "Invalid desktop handshake".into(),
        };
    }
    Response::Handshake(HandshakeResponse {
        protocol_version: PROTOCOL_VERSION,
        host_version: env!("CARGO_PKG_VERSION").into(),
        capabilities: vec!["ping".into(), "cancel".into()],
        nonce: request.nonce,
    })
}

pub fn serve_once(reader: &mut impl Read, writer: &mut impl Write) -> io::Result<()> {
    let request: Request = decode(reader)?;
    let response = match request {
        Request::Handshake(request) => handle_handshake(request),
        Request::Ping { request_id } => Response::Pong { request_id },
        Request::Cancel { cancellation_id } => Response::Accepted { cancellation_id },
    };
    writer.write_all(&encode(&response)?)
}

#[allow(dead_code)]
fn _keep_value_import(_: Value) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn round_trips_handshake() {
        let request = Request::Handshake(HandshakeRequest {
            protocol_version: PROTOCOL_VERSION,
            product_version: "1.2.0-beta.3".into(),
            nonce: "nonce".into(),
            capability_scope: vec!["ping".into()],
        });
        let mut input = Cursor::new(encode(&request).unwrap());
        let mut output = Vec::new();
        serve_once(&mut input, &mut output).unwrap();
        let response: Response = decode(&mut Cursor::new(output)).unwrap();
        assert_eq!(
            response,
            Response::Handshake(HandshakeResponse {
                protocol_version: PROTOCOL_VERSION,
                host_version: env!("CARGO_PKG_VERSION").into(),
                capabilities: vec!["ping".into(), "cancel".into()],
                nonce: "nonce".into(),
            })
        );
    }

    #[test]
    fn rejects_unsupported_version() {
        let response = handle_handshake(HandshakeRequest {
            protocol_version: PROTOCOL_VERSION + 1,
            product_version: "1".into(),
            nonce: "nonce".into(),
            capability_scope: vec![],
        });
        assert!(matches!(
            response,
            Response::Error {
                code: ErrorCode::UnsupportedVersion,
                ..
            }
        ));
    }

    #[test]
    fn rejects_oversized_frame() {
        let payload = vec![0u8; MAX_FRAME_BYTES + 1];
        let mut frame = Vec::new();
        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        frame.extend_from_slice(&payload);
        assert!(decode::<Request>(&mut Cursor::new(frame)).is_err());
    }
}
