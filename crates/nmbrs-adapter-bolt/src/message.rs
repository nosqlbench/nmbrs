// SPDX-License-Identifier: Apache-2.0

//! Bolt messages and their chunked framing.
//!
//! A message is one PackStream structure. On the wire it is split
//! into chunks, each a two-byte big-endian length and that many bytes,
//! and ended by an empty chunk (`00 00`).
//!
//! Only the messages this client sends and the four summary and
//! detail messages a server answers with are modelled.

use crate::packstream::{DecodeError, EncodeError, PackValue};

/// Largest chunk body the framing allows.
pub const MAX_CHUNK: usize = u16::MAX as usize;

/// A request this client sends.
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    /// `HELLO {extra}`: the first message of a connection. For Bolt
    /// 4.4 and 5.0 it carries the authentication token too.
    Hello(Vec<(String, PackValue)>),
    /// `RUN query params extra`.
    Run {
        query: String,
        params: Vec<(String, PackValue)>,
        extra: Vec<(String, PackValue)>,
    },
    /// `PULL {n}`: stream `n` records of the last result, `-1` for all.
    Pull { n: i64 },
    /// `RESET`: clear a failed state.
    Reset,
    /// `GOODBYE`: close the connection.
    Goodbye,
}

impl Request {
    fn tag(&self) -> u8 {
        match self {
            Request::Hello(_) => 0x01,
            Request::Goodbye => 0x02,
            Request::Reset => 0x0F,
            Request::Run { .. } => 0x10,
            Request::Pull { .. } => 0x3F,
        }
    }

    fn fields(&self) -> Vec<PackValue> {
        match self {
            Request::Hello(extra) => vec![PackValue::Map(extra.clone())],
            Request::Run {
                query,
                params,
                extra,
            } => vec![
                PackValue::String(query.clone()),
                PackValue::Map(params.clone()),
                PackValue::Map(extra.clone()),
            ],
            Request::Pull { n } => vec![PackValue::Map(vec![("n".into(), PackValue::Int(*n))])],
            Request::Reset | Request::Goodbye => Vec::new(),
        }
    }

    /// The message's PackStream encoding (unframed).
    pub fn encode(&self) -> Result<Vec<u8>, EncodeError> {
        let mut out = Vec::with_capacity(64);
        PackValue::Struct {
            tag: self.tag(),
            fields: self.fields(),
        }
        .encode(&mut out)?;
        Ok(out)
    }

    /// A name for the message, for diagnostics.
    pub fn name(&self) -> &'static str {
        match self {
            Request::Hello(_) => "HELLO",
            Request::Goodbye => "GOODBYE",
            Request::Reset => "RESET",
            Request::Run { .. } => "RUN",
            Request::Pull { .. } => "PULL",
        }
    }
}

/// A message a server sends.
#[derive(Debug, Clone, PartialEq)]
pub enum Response {
    /// `SUCCESS {metadata}`: the request completed.
    Success(PackValue),
    /// `RECORD [values]`: one row of a result.
    Record(Vec<PackValue>),
    /// `IGNORED`: the request was skipped because an earlier one
    /// failed.
    Ignored,
    /// `FAILURE {code, message}`: the request failed.
    Failure { code: String, message: String },
}

/// Why a server message could not be read.
#[derive(Debug, Clone, PartialEq)]
pub enum ResponseError {
    /// The bytes are not one PackStream value.
    Decode(DecodeError),
    /// A value that is not one of the four response structures.
    Unexpected(String),
}

impl std::fmt::Display for ResponseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ResponseError::Decode(e) => write!(f, "undecodable server message: {e}"),
            ResponseError::Unexpected(what) => write!(f, "unexpected server message: {what}"),
        }
    }
}

impl Response {
    /// Decode one server message from its (unframed) bytes.
    pub fn decode(bytes: &[u8]) -> Result<Response, ResponseError> {
        let value = PackValue::decode_exact(bytes).map_err(ResponseError::Decode)?;
        let PackValue::Struct { tag, mut fields } = value else {
            return Err(ResponseError::Unexpected(format!(
                "a {} where a message structure belongs",
                value.type_name()
            )));
        };
        match (tag, fields.len()) {
            (0x70, 1) => Ok(Response::Success(fields.remove(0))),
            (0x71, 1) => match fields.remove(0) {
                PackValue::List(values) => Ok(Response::Record(values)),
                other => Err(ResponseError::Unexpected(format!(
                    "RECORD holding a {} instead of a list",
                    other.type_name()
                ))),
            },
            (0x7E, 0) => Ok(Response::Ignored),
            (0x7F, 1) => {
                let meta = fields.remove(0);
                let text = |key: &str| match meta.get(key) {
                    Some(PackValue::String(s)) => Some(s.clone()),
                    _ => None,
                };
                // Bolt 5.7 renamed `code` to `neo4j_code`; servers that
                // speak older versions send `code`. Either is the code.
                let code = text("code").or_else(|| text("neo4j_code")).ok_or_else(|| {
                    ResponseError::Unexpected(format!("FAILURE without a code: {meta:?}"))
                })?;
                let message = text("message").unwrap_or_default();
                Ok(Response::Failure { code, message })
            }
            (tag, n) => Err(ResponseError::Unexpected(format!(
                "structure 0x{tag:02X} with {n} field(s)"
            ))),
        }
    }
}

/// Append `message` to `out` as chunks followed by the end marker.
pub fn frame(message: &[u8], out: &mut Vec<u8>) {
    for chunk in message.chunks(MAX_CHUNK) {
        out.extend_from_slice(&(chunk.len() as u16).to_be_bytes());
        out.extend_from_slice(chunk);
    }
    out.extend_from_slice(&[0, 0]);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RUN, as the Bolt specification's example writes it.
    #[test]
    fn run_encodes_as_a_three_field_structure() {
        let bytes = Request::Run {
            query: "RETURN 1".into(),
            params: vec![],
            extra: vec![],
        }
        .encode()
        .unwrap();
        assert_eq!(
            bytes,
            vec![
                0xB3, 0x10, 0x88, b'R', b'E', b'T', b'U', b'R', b'N', b' ', b'1', 0xA0, 0xA0
            ]
        );
    }

    #[test]
    fn pull_all_is_n_minus_one() {
        let bytes = Request::Pull { n: -1 }.encode().unwrap();
        assert_eq!(bytes, vec![0xB1, 0x3F, 0xA1, 0x81, b'n', 0xFF]);
    }

    #[test]
    fn framing_splits_long_messages_and_ends_with_an_empty_chunk() {
        let mut out = Vec::new();
        frame(&[1, 2, 3], &mut out);
        assert_eq!(out, vec![0, 3, 1, 2, 3, 0, 0]);

        let long = vec![7u8; MAX_CHUNK + 1];
        let mut out = Vec::new();
        frame(&long, &mut out);
        assert_eq!(&out[..2], &[0xFF, 0xFF]);
        assert_eq!(&out[2 + MAX_CHUNK..2 + MAX_CHUNK + 3], &[0, 1, 7]);
        assert_eq!(&out[out.len() - 2..], &[0, 0]);
    }

    fn encode(v: PackValue) -> Vec<u8> {
        let mut out = Vec::new();
        v.encode(&mut out).unwrap();
        out
    }

    #[test]
    fn responses_decode() {
        let success = encode(PackValue::Struct {
            tag: 0x70,
            fields: vec![PackValue::Map(vec![(
                "fields".into(),
                PackValue::List(vec![PackValue::String("n".into())]),
            )])],
        });
        assert!(matches!(
            Response::decode(&success),
            Ok(Response::Success(PackValue::Map(_)))
        ));

        let record = encode(PackValue::Struct {
            tag: 0x71,
            fields: vec![PackValue::List(vec![PackValue::Int(1)])],
        });
        assert_eq!(
            Response::decode(&record),
            Ok(Response::Record(vec![PackValue::Int(1)]))
        );

        let ignored = encode(PackValue::Struct {
            tag: 0x7E,
            fields: vec![],
        });
        assert_eq!(Response::decode(&ignored), Ok(Response::Ignored));

        let failure = encode(PackValue::Struct {
            tag: 0x7F,
            fields: vec![PackValue::Map(vec![
                (
                    "code".into(),
                    PackValue::String("Neo.ClientError.Statement.SyntaxError".into()),
                ),
                ("message".into(), PackValue::String("bad".into())),
            ])],
        });
        assert_eq!(
            Response::decode(&failure),
            Ok(Response::Failure {
                code: "Neo.ClientError.Statement.SyntaxError".into(),
                message: "bad".into()
            })
        );
    }

    #[test]
    fn a_failure_without_a_code_is_refused() {
        let failure = encode(PackValue::Struct {
            tag: 0x7F,
            fields: vec![PackValue::Map(vec![(
                "message".into(),
                PackValue::String("x".into()),
            )])],
        });
        assert!(matches!(
            Response::decode(&failure),
            Err(ResponseError::Unexpected(_))
        ));
    }

    #[test]
    fn an_unknown_structure_is_refused() {
        let bogus = encode(PackValue::Struct {
            tag: 0x55,
            fields: vec![],
        });
        assert!(matches!(
            Response::decode(&bogus),
            Err(ResponseError::Unexpected(_))
        ));
        assert!(matches!(
            Response::decode(&encode(PackValue::Int(1))),
            Err(ResponseError::Unexpected(_))
        ));
    }
}
