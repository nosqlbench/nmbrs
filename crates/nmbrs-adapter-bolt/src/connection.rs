// SPDX-License-Identifier: Apache-2.0

//! One Bolt connection: handshake, HELLO, and RUN + PULL.
//!
//! The client proposes Bolt 5.0 and then 4.4. Both carry the
//! authentication token in HELLO (LOGON arrived in 5.1), and both
//! stream a result with `PULL {n: -1}`, so one code path serves
//! either. What differs between them is the shape of graph values in
//! a result, which [`crate::result`] decodes by the negotiated
//! version.
//!
//! RUN and PULL are written together (pipelined) and their replies
//! read in order. A FAILURE leaves the server in a failed state that
//! ignores every request until RESET, so a failed query is followed by
//! RESET before the connection is used again. A connection whose
//! stream broke, or whose replies did not follow the protocol, is not
//! reused: [`Connection::is_reusable`] says so and the pool drops it.

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt, BufStream};
use tokio::net::TcpStream;

use crate::message::{Request, Response, frame};
use crate::packstream::PackValue;

/// The handshake's magic preamble.
const MAGIC: [u8; 4] = [0x60, 0x60, 0xB0, 0x17];

/// Version proposals, most preferred first: Bolt 5.0, then 4.4. Each
/// is `[0, range, minor, major]`; a zero range proposes exactly that
/// version.
const PROPOSALS: [[u8; 4]; 4] = [[0, 0, 0, 5], [0, 0, 4, 4], [0; 4], [0; 4]];

/// Largest server message this client accepts, in bytes. A larger one
/// is refused rather than buffered.
const MAX_MESSAGE: usize = 256 * 1024 * 1024;

/// A negotiated protocol version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct BoltVersion {
    pub major: u8,
    pub minor: u8,
}

impl std::fmt::Display for BoltVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

/// What a connection is opened with.
#[derive(Debug, Clone)]
pub struct ConnectConfig {
    pub host: String,
    pub port: u16,
    /// `None` sends the `none` auth scheme.
    pub username: Option<String>,
    pub password: Option<String>,
    pub user_agent: String,
    pub connect_timeout: Duration,
}

/// Why a Bolt exchange failed. The variant decides how the adapter
/// classifies the error (see `crate::adapter::classify`).
#[derive(Debug)]
pub enum BoltError {
    /// The TCP connection or the handshake could not be made.
    Connect(String),
    /// The server refused the authentication token.
    Auth { code: String, message: String },
    /// The stream broke while a request was in flight.
    Io(std::io::Error),
    /// The server sent something the protocol does not allow here.
    Protocol(String),
    /// The server answered a request with FAILURE.
    Server { code: String, message: String },
}

impl std::fmt::Display for BoltError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BoltError::Connect(m) => write!(f, "connect: {m}"),
            BoltError::Auth { code, message } => write!(f, "authentication: [{code}] {message}"),
            BoltError::Io(e) => write!(f, "connection lost: {e}"),
            BoltError::Protocol(m) => write!(f, "protocol: {m}"),
            BoltError::Server { code, message } => write!(f, "[{code}] {message}"),
        }
    }
}

impl std::error::Error for BoltError {}

/// What a completed RUN + PULL returned.
#[derive(Debug, Default)]
pub struct QueryOutcome {
    /// The column names RUN's SUCCESS announced.
    pub fields: Vec<String>,
    /// One entry per RECORD, values in `fields` order.
    pub records: Vec<Vec<PackValue>>,
    /// Bytes of RECORD messages received.
    pub record_bytes: u64,
}

/// One open, authenticated Bolt connection.
pub struct Connection {
    stream: BufStream<TcpStream>,
    version: BoltVersion,
    /// False once the stream broke or the server broke protocol. Such a
    /// connection is closed, never returned to a pool.
    reusable: bool,
    /// Reused for every outgoing message.
    write_buf: Vec<u8>,
}

impl Connection {
    /// Open a connection, negotiate a version and authenticate.
    pub async fn open(config: &ConnectConfig) -> Result<Connection, BoltError> {
        let address = format!("{}:{}", config.host, config.port);
        let tcp = tokio::time::timeout(config.connect_timeout, TcpStream::connect(&address))
            .await
            .map_err(|_| {
                BoltError::Connect(format!(
                    "{address}: no connection within {:?}",
                    config.connect_timeout
                ))
            })?
            .map_err(|e| BoltError::Connect(format!("{address}: {e}")))?;
        tcp.set_nodelay(true)
            .map_err(|e| BoltError::Connect(format!("{address}: set TCP_NODELAY: {e}")))?;
        let mut stream = BufStream::new(tcp);
        let version = tokio::time::timeout(config.connect_timeout, handshake(&mut stream))
            .await
            .map_err(|_| {
                BoltError::Connect(format!(
                    "{address}: no handshake reply within {:?}",
                    config.connect_timeout
                ))
            })?
            .map_err(|e| BoltError::Connect(format!("{address}: {e}")))?;
        let mut connection = Connection {
            stream,
            version,
            reusable: true,
            write_buf: Vec::with_capacity(256),
        };
        connection.hello(config).await?;
        Ok(connection)
    }

    /// The version the server agreed to.
    pub fn version(&self) -> BoltVersion {
        self.version
    }

    /// Whether the connection can serve another request.
    pub fn is_reusable(&self) -> bool {
        self.reusable
    }

    async fn hello(&mut self, config: &ConnectConfig) -> Result<(), BoltError> {
        let mut extra = vec![(
            "user_agent".to_string(),
            PackValue::String(config.user_agent.clone()),
        )];
        match &config.username {
            Some(user) => {
                extra.push(("scheme".into(), PackValue::String("basic".into())));
                extra.push(("principal".into(), PackValue::String(user.clone())));
                extra.push((
                    "credentials".into(),
                    PackValue::String(config.password.clone().unwrap_or_default()),
                ));
            }
            None => extra.push(("scheme".into(), PackValue::String("none".into()))),
        }
        self.send(&[Request::Hello(extra)]).await?;
        match self.receive().await? {
            Response::Success(_) => Ok(()),
            Response::Failure { code, message } => {
                self.reusable = false;
                Err(BoltError::Auth { code, message })
            }
            other => Err(self.broken(format!("HELLO answered with {other:?}"))),
        }
    }

    /// Run `query` with `params` in an auto-commit transaction and pull
    /// every record. `database` selects the graph database; `None`
    /// leaves the server's default.
    pub async fn run(
        &mut self,
        query: &str,
        params: Vec<(String, PackValue)>,
        database: Option<&str>,
    ) -> Result<QueryOutcome, BoltError> {
        let mut extra = Vec::new();
        if let Some(db) = database {
            extra.push(("db".to_string(), PackValue::String(db.to_string())));
        }
        self.send(&[
            Request::Run {
                query: query.to_string(),
                params,
                extra,
            },
            Request::Pull { n: -1 },
        ])
        .await?;

        let fields = match self.receive().await? {
            Response::Success(meta) => fields_of(&meta).map_err(|m| self.broken(m))?,
            Response::Failure { code, message } => {
                // PULL was sent behind the failed RUN; the server
                // ignores it. Read that, then clear the failed state.
                match self.receive().await? {
                    Response::Ignored => {}
                    other => {
                        return Err(
                            self.broken(format!("PULL after a failed RUN answered with {other:?}"))
                        );
                    }
                }
                self.reset().await?;
                return Err(BoltError::Server { code, message });
            }
            other => return Err(self.broken(format!("RUN answered with {other:?}"))),
        };

        let mut outcome = QueryOutcome {
            fields,
            ..QueryOutcome::default()
        };
        loop {
            match self.receive_sized().await? {
                (Response::Record(values), size) => {
                    if values.len() != outcome.fields.len() {
                        return Err(self.broken(format!(
                            "RECORD of {} value(s) for {} field(s)",
                            values.len(),
                            outcome.fields.len()
                        )));
                    }
                    outcome.record_bytes += size as u64;
                    outcome.records.push(values);
                }
                (Response::Success(meta), _) => {
                    if matches!(meta.get("has_more"), Some(PackValue::Bool(true))) {
                        return Err(self.broken(
                            "PULL {n: -1} ended with has_more: true; the server did not \
                             stream the whole result"
                                .into(),
                        ));
                    }
                    return Ok(outcome);
                }
                (Response::Failure { code, message }, _) => {
                    self.reset().await?;
                    return Err(BoltError::Server { code, message });
                }
                (other, _) => return Err(self.broken(format!("PULL answered with {other:?}"))),
            }
        }
    }

    /// Clear a failed state. A RESET that does not succeed leaves the
    /// connection unusable.
    async fn reset(&mut self) -> Result<(), BoltError> {
        self.send(&[Request::Reset]).await?;
        match self.receive().await? {
            Response::Success(_) => Ok(()),
            other => Err(self.broken(format!("RESET answered with {other:?}"))),
        }
    }

    /// Say GOODBYE and close. Errors are returned for the caller to
    /// report; the connection is gone either way.
    pub async fn close(mut self) -> Result<(), BoltError> {
        self.send(&[Request::Goodbye]).await?;
        self.stream.shutdown().await.map_err(BoltError::Io)
    }

    /// Mark the connection unusable and describe why.
    fn broken(&mut self, what: String) -> BoltError {
        self.reusable = false;
        BoltError::Protocol(what)
    }

    async fn send(&mut self, requests: &[Request]) -> Result<(), BoltError> {
        self.write_buf.clear();
        for request in requests {
            let bytes = request.encode().map_err(|e| {
                // Nothing was written: the connection is still clean.
                BoltError::Protocol(format!("cannot encode {}: {e}", request.name()))
            })?;
            frame(&bytes, &mut self.write_buf);
        }
        let written = async {
            self.stream.write_all(&self.write_buf).await?;
            self.stream.flush().await
        }
        .await;
        written.map_err(|e| {
            self.reusable = false;
            BoltError::Io(e)
        })
    }

    async fn receive(&mut self) -> Result<Response, BoltError> {
        Ok(self.receive_sized().await?.0)
    }

    /// Read one message, returning it with its size in bytes.
    async fn receive_sized(&mut self) -> Result<(Response, usize), BoltError> {
        let bytes = match read_message(&mut self.stream).await {
            Ok(bytes) => bytes,
            Err(ReadError::Io(e)) => {
                self.reusable = false;
                return Err(BoltError::Io(e));
            }
            Err(ReadError::TooLarge(n)) => {
                return Err(self.broken(format!(
                    "server message of more than {n} bytes exceeds the {MAX_MESSAGE}-byte limit"
                )));
            }
        };
        let size = bytes.len();
        match Response::decode(&bytes) {
            Ok(response) => Ok((response, size)),
            Err(e) => Err(self.broken(e.to_string())),
        }
    }
}

/// The `fields` list of RUN's SUCCESS metadata.
fn fields_of(meta: &PackValue) -> Result<Vec<String>, String> {
    match meta.get("fields") {
        Some(PackValue::List(items)) => items
            .iter()
            .map(|item| match item {
                PackValue::String(s) => Ok(s.clone()),
                other => Err(format!("RUN SUCCESS field name is a {}", other.type_name())),
            })
            .collect(),
        Some(other) => Err(format!("RUN SUCCESS `fields` is a {}", other.type_name())),
        None => Err("RUN SUCCESS has no `fields`".into()),
    }
}

/// Send the preamble and proposals; read the server's choice.
async fn handshake(stream: &mut BufStream<TcpStream>) -> Result<BoltVersion, String> {
    let mut hello = Vec::with_capacity(20);
    hello.extend_from_slice(&MAGIC);
    for proposal in PROPOSALS {
        hello.extend_from_slice(&proposal);
    }
    stream
        .write_all(&hello)
        .await
        .map_err(|e| format!("handshake write: {e}"))?;
    stream
        .flush()
        .await
        .map_err(|e| format!("handshake write: {e}"))?;
    let mut reply = [0u8; 4];
    stream
        .read_exact(&mut reply)
        .await
        .map_err(|e| format!("handshake read: {e}"))?;
    agreed_version(reply)
}

/// The version a handshake reply names, if it is one this client
/// proposed. The reply is `[0, 0, minor, major]`; all zeros is a
/// refusal.
fn agreed_version(reply: [u8; 4]) -> Result<BoltVersion, String> {
    if reply == [0; 4] {
        return Err("the server supports none of the proposed Bolt versions (5.0, 4.4)".into());
    }
    let version = BoltVersion {
        major: reply[3],
        minor: reply[2],
    };
    let proposed = PROPOSALS
        .iter()
        .any(|p| p != &[0; 4] && p[3] == version.major && p[2] == version.minor);
    if !proposed {
        return Err(format!(
            "the server chose Bolt {version} (reply {reply:02X?}), which was not proposed"
        ));
    }
    Ok(version)
}

enum ReadError {
    Io(std::io::Error),
    TooLarge(usize),
}

/// Read one chunked message. Empty chunks before a message's first
/// chunk are NOOPs (keep-alives) and are skipped.
async fn read_message(stream: &mut BufStream<TcpStream>) -> Result<Vec<u8>, ReadError> {
    let mut message = Vec::new();
    loop {
        let size = stream.read_u16().await.map_err(ReadError::Io)? as usize;
        if size == 0 {
            if message.is_empty() {
                continue;
            }
            return Ok(message);
        }
        if message.len() + size > MAX_MESSAGE {
            return Err(ReadError::TooLarge(message.len() + size));
        }
        let start = message.len();
        message.resize(start + size, 0);
        stream
            .read_exact(&mut message[start..])
            .await
            .map_err(ReadError::Io)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_names_a_proposed_version_or_is_refused() {
        assert_eq!(
            agreed_version([0, 0, 0, 5]),
            Ok(BoltVersion { major: 5, minor: 0 })
        );
        assert_eq!(
            agreed_version([0, 0, 4, 4]),
            Ok(BoltVersion { major: 4, minor: 4 })
        );
        assert!(agreed_version([0, 0, 0, 0]).unwrap_err().contains("none"));
        assert!(
            agreed_version([0, 0, 2, 5])
                .unwrap_err()
                .contains("not proposed")
        );
    }

    #[test]
    fn run_success_must_name_its_fields() {
        let meta = PackValue::Map(vec![(
            "fields".into(),
            PackValue::List(vec![PackValue::String("a".into())]),
        )]);
        assert_eq!(fields_of(&meta), Ok(vec!["a".to_string()]));
        assert!(fields_of(&PackValue::Map(vec![])).is_err());
        let bad = PackValue::Map(vec![(
            "fields".into(),
            PackValue::List(vec![PackValue::Int(1)]),
        )]);
        assert!(fields_of(&bad).is_err());
    }
}
