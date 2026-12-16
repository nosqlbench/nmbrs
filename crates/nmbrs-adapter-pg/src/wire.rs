// SPDX-License-Identifier: Apache-2.0

//! `COPY … FROM STDIN` through the simple-query protocol.
//!
//! `tokio-postgres` sends `COPY` through the extended protocol: it
//! prepares the statement first. Some servers that speak the protocol
//! prepare only queries and DML, and refuse that. `psql` sends `COPY` as
//! a simple `Query`, which every server takes, so this module does the
//! same over a connection of its own, built on `postgres-protocol` (the
//! message codec `tokio-postgres` uses):
//!
//! 1. startup, and authentication: trust, cleartext, MD5 or
//!    SCRAM-SHA-256 (without channel binding: the adapter connects
//!    without TLS);
//! 2. `Query("COPY …")`, then `CopyInResponse` from the server;
//! 3. the rows as `CopyData`, then `CopyDone`;
//! 4. `CommandComplete("COPY n")` and `ReadyForQuery`.
//!
//! A server error at any step is read to its `ReadyForQuery` and
//! returned with its fields; the connection stays usable. An I/O or
//! protocol error leaves the connection in an unknown state, so it is
//! closed, and so is a connection whose COPY was abandoned part way
//! (a timeout).

use std::sync::Mutex;

use bytes::BytesMut;
use fallible_iterator::FallibleIterator as _;
use postgres_protocol::authentication::sasl::{ChannelBinding, SCRAM_SHA_256, ScramSha256};
use postgres_protocol::message::backend::Message;
use postgres_protocol::message::frontend;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;

use crate::config::PgConfig;

/// The most `CopyData` carries in one message.
const COPY_CHUNK: usize = 1 << 20;

/// An error the server reported, with its fields.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServerError {
    pub severity: String,
    pub code: String,
    pub message: String,
    pub detail: Option<String>,
    pub hint: Option<String>,
}

impl std::fmt::Display for ServerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {} [{}]", self.severity, self.message, self.code)?;
        if let Some(detail) = &self.detail {
            write!(f, "; detail: {detail}")?;
        }
        if let Some(hint) = &self.hint {
            write!(f, "; hint: {hint}")?;
        }
        Ok(())
    }
}

/// Why a step failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireError {
    /// The server refused it; the connection is usable.
    Server(ServerError),
    /// The connection failed or the server sent something unexpected;
    /// the connection is not usable.
    Broken(String),
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WireError::Server(e) => e.fmt(f),
            WireError::Broken(m) => f.write_str(m),
        }
    }
}

fn broken(what: &str, e: impl std::fmt::Display) -> WireError {
    WireError::Broken(format!("{what}: {e}"))
}

/// One connection used for COPY.
pub struct WireConn {
    stream: TcpStream,
    inbound: BytesMut,
    outbound: BytesMut,
    /// The server's key for cancelling this connection's statement.
    pub process_id: i32,
    pub secret_key: i32,
}

impl WireConn {
    /// Open a connection and authenticate.
    pub async fn connect(config: &PgConfig) -> Result<Self, WireError> {
        let address = (config.host.as_str(), config.port);
        let stream = tokio::time::timeout(
            std::time::Duration::from_millis(config.connect_timeout_ms),
            TcpStream::connect(address),
        )
        .await
        .map_err(|_| {
            WireError::Broken(format!(
                "connecting to {}:{} took longer than connect_timeout",
                config.host, config.port
            ))
        })?
        .map_err(|e| broken(&format!("connecting to {}:{}", config.host, config.port), e))?;
        stream
            .set_nodelay(true)
            .map_err(|e| broken("TCP_NODELAY", e))?;
        let mut conn = Self {
            stream,
            inbound: BytesMut::with_capacity(8192),
            outbound: BytesMut::with_capacity(8192),
            process_id: 0,
            secret_key: 0,
        };
        conn.start(config).await?;
        Ok(conn)
    }

    async fn send(&mut self) -> Result<(), WireError> {
        self.stream
            .write_all(&self.outbound)
            .await
            .map_err(|e| broken("writing to the server", e))?;
        self.outbound.clear();
        Ok(())
    }

    async fn next(&mut self) -> Result<Message, WireError> {
        loop {
            if let Some(message) =
                Message::parse(&mut self.inbound).map_err(|e| broken("reading a message", e))?
            {
                return Ok(message);
            }
            let read = self
                .stream
                .read_buf(&mut self.inbound)
                .await
                .map_err(|e| broken("reading from the server", e))?;
            if read == 0 {
                return Err(WireError::Broken("the server closed the connection".into()));
            }
        }
    }

    /// Read messages to `ReadyForQuery`, keeping the first server error.
    async fn until_ready(&mut self, mut error: Option<ServerError>) -> Result<(), WireError> {
        loop {
            match self.next().await? {
                Message::ReadyForQuery(_) => {
                    return error.map_or(Ok(()), |e| Err(WireError::Server(e)));
                }
                Message::ErrorResponse(body) if error.is_none() => {
                    error = Some(server_error(&body)?);
                }
                _ => {}
            }
        }
    }

    async fn start(&mut self, config: &PgConfig) -> Result<(), WireError> {
        let port = config.port.to_string();
        let parameters = [
            ("user", config.username.as_str()),
            ("database", config.dbname.as_str()),
            ("application_name", config.application_name.as_str()),
            ("client_encoding", "UTF8"),
        ];
        frontend::startup_message(parameters, &mut self.outbound)
            .map_err(|e| broken("startup message", e))?;
        self.send().await?;
        let password = || {
            config.password.as_deref().ok_or_else(|| {
                WireError::Broken(format!(
                    "{}:{port} asks for a password and none was given (password or password_file)",
                    config.host
                ))
            })
        };
        let mut scram: Option<ScramSha256> = None;
        loop {
            match self.next().await? {
                Message::AuthenticationOk => break,
                Message::AuthenticationCleartextPassword => {
                    frontend::password_message(password()?.as_bytes(), &mut self.outbound)
                        .map_err(|e| broken("password message", e))?;
                    self.send().await?;
                }
                Message::AuthenticationMd5Password(body) => {
                    let hash = postgres_protocol::authentication::md5_hash(
                        config.username.as_bytes(),
                        password()?.as_bytes(),
                        body.salt(),
                    );
                    frontend::password_message(hash.as_bytes(), &mut self.outbound)
                        .map_err(|e| broken("password message", e))?;
                    self.send().await?;
                }
                Message::AuthenticationSasl(body) => {
                    let mechanisms: Vec<String> = body
                        .mechanisms()
                        .map(|m| Ok(m.to_string()))
                        .collect()
                        .map_err(|e| broken("SASL mechanisms", e))?;
                    if !mechanisms.iter().any(|m| m == SCRAM_SHA_256) {
                        return Err(WireError::Broken(format!(
                            "the server offers SASL mechanisms {mechanisms:?}; COPY supports {SCRAM_SHA_256}"
                        )));
                    }
                    let exchange =
                        ScramSha256::new(password()?.as_bytes(), ChannelBinding::unsupported());
                    frontend::sasl_initial_response(
                        SCRAM_SHA_256,
                        exchange.message(),
                        &mut self.outbound,
                    )
                    .map_err(|e| broken("SASL initial response", e))?;
                    self.send().await?;
                    scram = Some(exchange);
                }
                Message::AuthenticationSaslContinue(body) => {
                    let exchange = scram.as_mut().ok_or_else(|| {
                        WireError::Broken("SASL continue before SASL start".into())
                    })?;
                    exchange
                        .update(body.data())
                        .map_err(|e| broken("SCRAM", e))?;
                    frontend::sasl_response(exchange.message(), &mut self.outbound)
                        .map_err(|e| broken("SASL response", e))?;
                    self.send().await?;
                }
                Message::AuthenticationSaslFinal(body) => {
                    let mut exchange = scram
                        .take()
                        .ok_or_else(|| WireError::Broken("SASL final before SASL start".into()))?;
                    exchange
                        .finish(body.data())
                        .map_err(|e| broken("SCRAM server proof", e))?;
                }
                Message::ErrorResponse(body) => {
                    return Err(WireError::Server(server_error(&body)?));
                }
                Message::NoticeResponse(_) => {}
                _ => {
                    return Err(WireError::Broken(
                        "the server asked for an authentication method COPY does not support \
                         (trust, password, md5 and SCRAM-SHA-256 are supported)"
                            .into(),
                    ));
                }
            }
        }
        loop {
            match self.next().await? {
                Message::BackendKeyData(body) => {
                    self.process_id = body.process_id();
                    self.secret_key = body.secret_key();
                }
                Message::ReadyForQuery(_) => return Ok(()),
                Message::ErrorResponse(body) => {
                    return Err(WireError::Server(server_error(&body)?));
                }
                _ => {}
            }
        }
    }

    /// Run `statement` (a `COPY … FROM STDIN`) and send `data` to it.
    /// Returns the rows the server reports copied.
    pub async fn copy_in(&mut self, statement: &str, data: &[u8]) -> Result<u64, WireError> {
        frontend::query(statement, &mut self.outbound).map_err(|e| broken("query message", e))?;
        self.send().await?;
        loop {
            match self.next().await? {
                Message::CopyInResponse(_) => break,
                Message::ErrorResponse(body) => {
                    let error = server_error(&body)?;
                    return self.until_ready(Some(error)).await.map(|()| 0);
                }
                Message::NoticeResponse(_) | Message::ParameterStatus(_) => {}
                _ => {
                    return Err(WireError::Broken(
                        "the server did not answer the COPY with CopyInResponse".into(),
                    ));
                }
            }
        }
        for chunk in data.chunks(COPY_CHUNK) {
            frontend::CopyData::new(chunk)
                .map_err(|e| broken("CopyData", e))?
                .write(&mut self.outbound);
            self.send().await?;
        }
        frontend::copy_done(&mut self.outbound);
        self.send().await?;
        let mut copied: Option<u64> = None;
        let mut error: Option<ServerError> = None;
        loop {
            match self.next().await? {
                Message::CommandComplete(body) => {
                    let tag = body.tag().map_err(|e| broken("CommandComplete", e))?;
                    copied = copy_count(tag);
                    if copied.is_none() {
                        return Err(WireError::Broken(format!(
                            "the server completed the COPY as '{tag}', not 'COPY <rows>'"
                        )));
                    }
                }
                Message::ErrorResponse(body) if error.is_none() => {
                    error = Some(server_error(&body)?);
                }
                Message::ReadyForQuery(_) => {
                    return match (error, copied) {
                        (Some(e), _) => Err(WireError::Server(e)),
                        (None, Some(n)) => Ok(n),
                        (None, None) => Err(WireError::Broken(
                            "the server ended the COPY without a row count".into(),
                        )),
                    };
                }
                _ => {}
            }
        }
    }
}

/// Ask the server to cancel the statement running on the connection
/// with `process_id` / `secret_key` (a CancelRequest on a connection of
/// its own).
pub async fn cancel(config: &PgConfig, process_id: i32, secret_key: i32) -> Result<(), String> {
    let mut stream = TcpStream::connect((config.host.as_str(), config.port))
        .await
        .map_err(|e| e.to_string())?;
    let mut out = BytesMut::new();
    frontend::cancel_request(process_id, secret_key, &mut out);
    stream.write_all(&out).await.map_err(|e| e.to_string())?;
    stream.shutdown().await.map_err(|e| e.to_string())
}

/// The row count of a `COPY <rows>` command tag.
fn copy_count(tag: &str) -> Option<u64> {
    tag.strip_prefix("COPY ")?.trim().parse().ok()
}

fn server_error(
    body: &postgres_protocol::message::backend::ErrorResponseBody,
) -> Result<ServerError, WireError> {
    let mut error = ServerError::default();
    let mut fields = body.fields();
    while let Some(field) = fields.next().map_err(|e| broken("ErrorResponse", e))? {
        // The connection asks for UTF8; a byte that is not is shown as U+FFFD.
        let value = String::from_utf8_lossy(field.value_bytes()).into_owned();
        match field.type_() {
            b'V' => error.severity = value,
            b'S' if error.severity.is_empty() => error.severity = value,
            b'C' => error.code = value,
            b'M' => error.message = value,
            b'D' => error.detail = Some(value),
            b'H' => error.hint = Some(value),
            _ => {}
        }
    }
    Ok(error)
}

/// COPY connections: opened when first needed, at most `size` at once.
pub struct WirePool {
    config: PgConfig,
    idle: Mutex<Vec<WireConn>>,
    permits: Semaphore,
}

impl WirePool {
    pub fn new(config: PgConfig) -> Self {
        let size = config.connections;
        Self {
            config,
            idle: Mutex::new(Vec::new()),
            permits: Semaphore::new(size),
        }
    }

    pub fn config(&self) -> &PgConfig {
        &self.config
    }

    /// Borrow a connection, opening one when none is idle.
    pub async fn get(self: &std::sync::Arc<Self>) -> Result<WireLease, WireError> {
        let permit = self
            .permits
            .acquire()
            .await
            .expect("the pool never closes its semaphore");
        permit.forget();
        let idle = self.idle.lock().expect("pool lock poisoned").pop();
        let conn = match idle {
            Some(conn) => conn,
            None => match WireConn::connect(&self.config).await {
                Ok(conn) => conn,
                Err(e) => {
                    self.permits.add_permits(1);
                    return Err(e);
                }
            },
        };
        Ok(WireLease {
            pool: std::sync::Arc::clone(self),
            conn: Some(conn),
            reusable: false,
        })
    }
}

/// A borrowed COPY connection. It goes back to the pool only when the
/// last exchange on it ended at `ReadyForQuery`; otherwise it is closed.
pub struct WireLease {
    pool: std::sync::Arc<WirePool>,
    conn: Option<WireConn>,
    reusable: bool,
}

impl WireLease {
    pub fn conn(&mut self) -> &mut WireConn {
        self.conn.as_mut().expect("present until drop")
    }

    /// Run one COPY, marking the connection reusable when the exchange
    /// completed (with or without a server error).
    pub async fn copy_in(&mut self, statement: &str, data: &[u8]) -> Result<u64, WireError> {
        self.reusable = false;
        let outcome = self.conn().copy_in(statement, data).await;
        self.reusable = !matches!(outcome, Err(WireError::Broken(_)));
        outcome
    }
}

impl Drop for WireLease {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take()
            && self.reusable
        {
            self.pool
                .idle
                .lock()
                .expect("pool lock poisoned")
                .push(conn);
        }
        self.pool.permits.add_permits(1);
    }
}

#[cfg(test)]
mod tests {
    use super::copy_count;

    #[test]
    fn a_copy_tag_carries_the_row_count() {
        assert_eq!(copy_count("COPY 1000"), Some(1000));
        assert_eq!(copy_count("INSERT 0 1"), None);
        assert_eq!(copy_count("COPY"), None);
    }
}
