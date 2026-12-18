//! JSON-RPC 2.0 messages and LSP's `Content-Length` framing.

use std::io::{self, BufRead, Write};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// A body larger than this ends the connection.
pub const MAX_BODY: usize = 64 << 20;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Id {
    Num(i64),
    Str(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

/// JSON-RPC "method not found".
pub const METHOD_NOT_FOUND: i64 = -32601;

/// LSP "request cancelled".
pub const REQUEST_CANCELLED: i64 = -32800;

#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    Request {
        id: Id,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
    Response {
        id: Id,
        result: Result<Value, RpcError>,
    },
}

impl Message {
    pub fn request(id: i64, method: &str, params: Value) -> Message {
        Message::Request {
            id: Id::Num(id),
            method: method.to_string(),
            params,
        }
    }

    pub fn notification(method: &str, params: Value) -> Message {
        Message::Notification {
            method: method.to_string(),
            params,
        }
    }

    pub fn reply(id: Id, result: Value) -> Message {
        Message::Response {
            id,
            result: Ok(result),
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            Message::Request { id, method, params } => {
                json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
            }
            Message::Notification { method, params } => {
                json!({"jsonrpc": "2.0", "method": method, "params": params})
            }
            Message::Response { id, result } => match result {
                Ok(v) => json!({"jsonrpc": "2.0", "id": id, "result": v}),
                Err(e) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {"code": e.code, "message": e.message},
                }),
            },
        }
    }

    pub fn from_json(v: Value) -> Result<Message, String> {
        let Value::Object(mut o) = v else {
            return Err("message is not an object".to_string());
        };
        let id = match o.remove("id") {
            None | Some(Value::Null) => None,
            Some(v) => Some(serde_json::from_value::<Id>(v).map_err(|e| format!("bad id: {e}"))?),
        };
        let params = o.remove("params").unwrap_or(Value::Null);
        match (o.remove("method"), id) {
            (Some(Value::String(method)), Some(id)) => Ok(Message::Request { id, method, params }),
            (Some(Value::String(method)), None) => Ok(Message::Notification { method, params }),
            (Some(_), _) => Err("method is not a string".to_string()),
            (None, Some(id)) => {
                let result = match o.remove("error") {
                    Some(e) => Err(RpcError {
                        code: e.get("code").and_then(Value::as_i64).unwrap_or(0),
                        message: e
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    }),
                    None => Ok(o.remove("result").unwrap_or(Value::Null)),
                };
                Ok(Message::Response { id, result })
            }
            (None, None) => Err("message has neither method nor id".to_string()),
        }
    }
}

fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

/// Reads one framed message. `Ok(None)` on EOF before any header byte.
pub fn read_message(r: &mut impl BufRead) -> io::Result<Option<Message>> {
    let mut len: Option<usize> = None;
    let mut first = true;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line)? == 0 {
            return if first {
                Ok(None)
            } else {
                Err(invalid("EOF inside headers"))
            };
        }
        first = false;
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| invalid(format!("bad header: {line}")))?;
        if name.trim().eq_ignore_ascii_case("content-length") {
            let n: usize = value
                .trim()
                .parse()
                .map_err(|_| invalid(format!("bad Content-Length: {value}")))?;
            len = Some(n);
        }
    }
    let len = len.ok_or_else(|| invalid("missing Content-Length"))?;
    if len > MAX_BODY {
        return Err(invalid(format!("message of {len} bytes is too large")));
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body)?;
    let v: Value = serde_json::from_slice(&body).map_err(|e| invalid(e.to_string()))?;
    Message::from_json(v).map(Some).map_err(invalid)
}

pub fn write_message(w: &mut impl Write, m: &Message) -> io::Result<()> {
    let body = serde_json::to_vec(&m.to_json()).map_err(io::Error::other)?;
    write!(w, "Content-Length: {}\r\n\r\n", body.len())?;
    w.write_all(&body)?;
    w.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(m: &Message) -> Vec<u8> {
        let mut out = Vec::new();
        write_message(&mut out, m).unwrap();
        out
    }

    #[test]
    fn round_trip_every_kind() {
        let msgs = [
            Message::request(1, "initialize", json!({"a": 1})),
            Message::notification("initialized", json!({})),
            Message::reply(Id::Str("x".into()), json!([1, 2])),
            Message::Response {
                id: Id::Num(3),
                result: Err(RpcError {
                    code: METHOD_NOT_FOUND,
                    message: "nope".into(),
                }),
            },
        ];
        let mut bytes = Vec::new();
        for m in &msgs {
            bytes.extend(frame(m));
        }
        let mut r = io::Cursor::new(bytes);
        for m in &msgs {
            assert_eq!(read_message(&mut r).unwrap().as_ref(), Some(m));
        }
        assert_eq!(read_message(&mut r).unwrap(), None);
    }

    #[test]
    fn headers_are_case_insensitive_and_extra_ignored() {
        let body = br#"{"jsonrpc":"2.0","method":"x"}"#;
        let mut bytes = format!(
            "content-type: application/vscode-jsonrpc\r\ncontent-length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        bytes.extend_from_slice(body);
        let m = read_message(&mut io::Cursor::new(bytes)).unwrap().unwrap();
        assert_eq!(m, Message::notification("x", Value::Null));
    }

    #[test]
    fn missing_length_is_an_error() {
        let bytes = b"X-Foo: 1\r\n\r\n{}".to_vec();
        assert!(read_message(&mut io::Cursor::new(bytes)).is_err());
    }

    #[test]
    fn oversized_body_is_an_error() {
        let bytes = format!("Content-Length: {}\r\n\r\n", MAX_BODY + 1).into_bytes();
        assert!(read_message(&mut io::Cursor::new(bytes)).is_err());
    }

    #[test]
    fn truncated_headers_are_an_error() {
        let bytes = b"Content-Length: 4\r\n".to_vec();
        assert!(read_message(&mut io::Cursor::new(bytes)).is_err());
    }

    #[test]
    fn error_response_parses() {
        let v = json!({"jsonrpc":"2.0","id":7,"error":{"code":-32600,"message":"bad"}});
        assert_eq!(
            Message::from_json(v).unwrap(),
            Message::Response {
                id: Id::Num(7),
                result: Err(RpcError {
                    code: -32600,
                    message: "bad".into()
                })
            }
        );
    }
}
