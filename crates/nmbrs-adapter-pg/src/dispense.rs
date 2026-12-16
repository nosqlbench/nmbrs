// SPDX-License-Identifier: Apache-2.0

//! The op dispensers: `simple:`, `prepared:` and `copy:`.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use nmbrs_runtime::adapter::{AdapterError, ExecCtx, ExecutionError, OpDispenser, OpResult};
use polydat::ast::Value;
use tokio_postgres::SimpleQueryMessage;
use tokio_postgres::types::{ToSql, Type};

use crate::bind::BoundValue;
use crate::decode::Cell;
use crate::pool::{Lease, Pool};
use crate::result::{Outcome, PgResultBody, Recorder};
use crate::wire::{WireError, WireLease, WirePool};

/// What every dispenser of one op shares.
pub struct OpCommon {
    pub op: String,
    /// The statement's client-side budget; `None` waits on the server.
    pub timeout: Option<Duration>,
    pub recorder: Option<Arc<Recorder>>,
    /// Record the result's rows, not only their count.
    pub record_rows: bool,
}

type ExecFuture<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<OpResult, ExecutionError>> + Send + 'a>,
>;

fn op_error(
    error_name: impl Into<String>,
    message: impl Into<String>,
    retryable: bool,
) -> ExecutionError {
    ExecutionError::Op(AdapterError {
        error_name: error_name.into(),
        message: message.into(),
        retryable,
    })
}

fn connection_closed(message: String) -> ExecutionError {
    ExecutionError::Adapter(AdapterError {
        error_name: "ConnectionClosed".into(),
        message,
        retryable: false,
    })
}

/// The whole of a driver error. Its `Display` alone says only `db
/// error` for an error the server reported, so the server's severity,
/// message, SQLSTATE, detail and hint are spelled out, and any other
/// error's causes are appended.
pub(crate) fn describe(e: &tokio_postgres::Error) -> String {
    if let Some(db) = e.as_db_error() {
        let mut text = format!("{}: {} [{}]", db.severity(), db.message(), db.code().code());
        if let Some(detail) = db.detail() {
            text.push_str(&format!("; detail: {detail}"));
        }
        if let Some(hint) = db.hint() {
            text.push_str(&format!("; hint: {hint}"));
        }
        return text;
    }
    let mut text = e.to_string();
    let mut cause = std::error::Error::source(e);
    // A cause chain is short; the bound keeps a cyclic one finite.
    for _ in 0..8 {
        let Some(inner) = cause else { break };
        text.push_str(&format!(": {inner}"));
        cause = inner.source();
    }
    text
}

/// A server error's name for routing: `SqlState<code>`
/// (`SqlState42P01`). Serialization failure, deadlock (class 40) and
/// insufficient resources (class 53) can succeed when tried again.
fn sqlstate_error(code: &str, message: String) -> ExecutionError {
    let retryable = code.starts_with("40") || code.starts_with("53");
    op_error(format!("SqlState{code}"), message, retryable)
}

/// An error from the server or the connection, named for routing:
/// `SqlState<code>` for an error the server reported, an adapter-level
/// `ConnectionClosed` when the connection is gone, `ClientError` for
/// anything else the client raised.
fn pg_error(e: &tokio_postgres::Error, statement: &str) -> ExecutionError {
    if e.is_closed() {
        return connection_closed(describe(e));
    }
    let message = format!("{}\n  statement: {statement}", describe(e));
    match e.as_db_error() {
        Some(db) => sqlstate_error(db.code().code(), message),
        None => op_error("ClientError", message, false),
    }
}

fn wire_error(e: &WireError, statement: &str) -> ExecutionError {
    match e {
        WireError::Server(server) => {
            sqlstate_error(&server.code, format!("{server}\n  statement: {statement}"))
        }
        WireError::Broken(message) => connection_closed(format!(
            "{message}; the COPY connection was closed\n  statement: {statement}"
        )),
    }
}

/// How to stop a statement that ran past its timeout.
pub enum Canceller {
    Client(tokio_postgres::CancelToken),
    Wire {
        pool: Arc<WirePool>,
        process_id: i32,
        secret_key: i32,
    },
}

impl Canceller {
    async fn cancel(self) -> Result<(), String> {
        match self {
            Canceller::Client(token) => token
                .cancel_query(tokio_postgres::NoTls)
                .await
                .map_err(|e| describe(&e)),
            Canceller::Wire {
                pool,
                process_id,
                secret_key,
            } => crate::wire::cancel(pool.config(), process_id, secret_key).await,
        }
    }
}

/// Borrow a pooled connection, refusing one the server has closed.
async fn lease(pool: &Arc<Pool>) -> Result<(Lease, Canceller), ExecutionError> {
    let lease = pool.get().await.map_err(connection_closed)?;
    let cancel = Canceller::Client(lease.client.cancel_token());
    Ok((lease, cancel))
}

impl OpCommon {
    /// Run `work` on what `acquire` lends, under the op's timeout, and
    /// record the outcome.
    ///
    /// The time recorded and the timeout both start once the connection
    /// is in hand. A statement past the timeout is cancelled on the
    /// server, so it stops using the server's resources, and fails as
    /// `Timeout`.
    async fn run<L, A, AF, W, WF>(
        &self,
        cycle: u64,
        acquire: A,
        work: W,
    ) -> Result<OpResult, ExecutionError>
    where
        A: FnOnce() -> AF,
        AF: std::future::Future<Output = Result<(L, Canceller), ExecutionError>>,
        W: FnOnce(L) -> WF,
        WF: std::future::Future<Output = Result<PgResultBody, ExecutionError>>,
    {
        let (held, canceller) = acquire().await?;
        let start_unix_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let started = Instant::now();
        let outcome = match self.timeout {
            None => work(held).await,
            Some(limit) => match tokio::time::timeout(limit, work(held)).await {
                Ok(outcome) => outcome,
                Err(_) => {
                    let note = match canceller.cancel().await {
                        Ok(()) => "the server was asked to cancel it".to_string(),
                        Err(e) => format!("cancelling it on the server failed: {e}"),
                    };
                    Err(op_error(
                        "Timeout",
                        format!(
                            "op '{}' ran past request_timeout ({} ms); {note}",
                            self.op,
                            limit.as_millis()
                        ),
                        false,
                    ))
                }
            },
        };
        let elapsed_ns = started.elapsed().as_nanos();
        self.record(cycle, start_unix_ns, elapsed_ns, &outcome)?;
        outcome.map(|body| OpResult {
            body: Some(Box::new(body)),
            skipped: false,
        })
    }

    fn record(
        &self,
        cycle: u64,
        start_unix_ns: u128,
        elapsed_ns: u128,
        outcome: &Result<PgResultBody, ExecutionError>,
    ) -> Result<(), ExecutionError> {
        let Some(recorder) = &self.recorder else {
            return Ok(());
        };
        let result = match outcome {
            Ok(body) => Ok(body),
            Err(e) => Err((e.error().error_name.as_str(), e.error().message.as_str())),
        };
        recorder
            .record(&Outcome {
                op: &self.op,
                cycle,
                start_unix_ns,
                elapsed_ns,
                result,
                with_rows: self.record_rows,
            })
            .map_err(|e| {
                ExecutionError::Adapter(AdapterError {
                    error_name: "ResultsFile".into(),
                    message: e,
                    retryable: false,
                })
            })
    }
}

// ---------------------------------------------------------------------
// simple:
// ---------------------------------------------------------------------

/// `simple:` (and `raw:`): the statement's text, every placeholder
/// rendered from its wire, sent through the simple-query protocol.
/// Cells are the server's text.
pub struct SimpleDispenser {
    pub common: OpCommon,
    pub pool: Arc<Pool>,
    pub template: String,
}

impl OpDispenser for SimpleDispenser {
    fn execute<'a>(&'a self, cycle: u64, ctx: &'a ExecCtx<'a>) -> ExecFuture<'a> {
        Box::pin(async move {
            let text = nmbrs_runtime::wires::substitute_via_wires(&self.template, ctx.wires)
                .map_err(|e| {
                    op_error("bind_error", format!("op '{}': {e}", self.common.op), false)
                })?;
            let text = &text;
            self.common
                .run(
                    cycle,
                    || lease(&self.pool),
                    |mut lease| async move {
                        let messages = lease.client.simple_query(text).await;
                        lease.completed();
                        Ok(simple_body(messages.map_err(|e| pg_error(&e, text))?))
                    },
                )
                .await
        })
    }

    fn describe(&self) -> Option<String> {
        Some(self.template.clone())
    }

    fn describe_resolved(&self, wires: &dyn nmbrs_runtime::wires::WireSource) -> Option<String> {
        nmbrs_runtime::wires::substitute_via_wires(&self.template, wires).ok()
    }
}

/// The rows of every statement in a simple query, and the rows its
/// writes affected. Columns come from the first row description.
fn simple_body(messages: Vec<SimpleQueryMessage>) -> PgResultBody {
    let mut body = PgResultBody::default();
    for message in messages {
        match message {
            SimpleQueryMessage::RowDescription(columns) if body.columns.is_empty() => {
                body.columns = columns.iter().map(|c| c.name().to_string()).collect();
            }
            SimpleQueryMessage::Row(row) => {
                body.rows.push(
                    (0..row.len())
                        .map(|i| {
                            row.get(i)
                                .map_or(serde_json::Value::Null, |s| s.to_string().into())
                        })
                        .collect(),
                );
            }
            SimpleQueryMessage::CommandComplete(n) => body.affected += n,
            _ => {}
        }
    }
    // A query's CommandComplete counts the rows it returned; only a
    // write's count is an affected-row count.
    if !body.rows.is_empty() {
        body.affected = 0;
    }
    body
}

// ---------------------------------------------------------------------
// prepared:
// ---------------------------------------------------------------------

/// `prepared:` (and `stmt:`): prepared once per connection, each `$n`
/// bound from its wire by the type the server reported.
pub struct PreparedDispenser {
    pub common: OpCommon,
    pub pool: Arc<Pool>,
    /// Identity of this statement in each connection's statement cache.
    pub id: usize,
    pub text: String,
    pub types: Vec<Type>,
    pub bind_names: Vec<String>,
}

impl OpDispenser for PreparedDispenser {
    fn execute<'a>(&'a self, cycle: u64, ctx: &'a ExecCtx<'a>) -> ExecFuture<'a> {
        Box::pin(async move {
            let values = gather(&self.common.op, &self.bind_names, ctx.wires)?;
            self.common
                .run(
                    cycle,
                    || lease(&self.pool),
                    |mut lease| async move {
                        let statement = lease.statement(self.id, &self.text, &self.types).await;
                        let statement = match statement {
                            Ok(statement) => statement,
                            Err(e) => {
                                lease.completed();
                                return Err(pg_error(&e, &self.text));
                            }
                        };
                        let bound: Vec<BoundValue<'_>> = values.iter().map(BoundValue).collect();
                        let params: Vec<&(dyn ToSql + Sync)> =
                            bound.iter().map(|b| b as &(dyn ToSql + Sync)).collect();
                        let rows = lease.client.query(&statement, &params).await;
                        lease.completed();
                        prepared_body(
                            &statement,
                            &rows.map_err(|e| pg_error(&e, &self.text))?,
                            &self.text,
                        )
                    },
                )
                .await
        })
    }

    fn describe(&self) -> Option<String> {
        Some(self.text.clone())
    }
}

/// Read each bind point's value from its wire. A name the op's scope
/// does not hold is an error, never an empty value.
fn gather(
    op: &str,
    bind_names: &[String],
    wires: &dyn nmbrs_runtime::wires::WireSource,
) -> Result<Vec<Value>, ExecutionError> {
    bind_names
        .iter()
        .map(|name| {
            wires.get(name).ok_or_else(|| {
                op_error(
                    "bind_error",
                    format!("op '{op}': no value for `{name}` in this op's scope"),
                    false,
                )
            })
        })
        .collect()
}

fn prepared_body(
    statement: &tokio_postgres::Statement,
    rows: &[tokio_postgres::Row],
    text: &str,
) -> Result<PgResultBody, ExecutionError> {
    let columns: Vec<String> = statement
        .columns()
        .iter()
        .map(|c| c.name().to_string())
        .collect();
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let mut cells = Vec::with_capacity(columns.len());
        for index in 0..columns.len() {
            let cell: Cell = row.try_get(index).map_err(|e| {
                op_error(
                    "decode_error",
                    format!("{}\n  statement: {text}", describe(&e)),
                    false,
                )
            })?;
            cells.push(cell.0);
        }
        out.push(cells);
    }
    Ok(PgResultBody {
        columns,
        rows: out,
        affected: 0,
    })
}

// ---------------------------------------------------------------------
// copy:
// ---------------------------------------------------------------------

/// `copy:`: `COPY … FROM STDIN`, one invocation sending `batch` rows,
/// each read by moving the op's cursor and pulling the column wires.
pub struct CopyDispenser {
    pub common: OpCommon,
    pub route: CopyRoute,
    pub statement: String,
    pub columns: Vec<String>,
    pub batch: usize,
    pub rows_total: AtomicU64,
}

/// Where a `copy:` op sends its `COPY` (the `copy_protocol` param).
pub enum CopyRoute {
    /// A simple `Query` on connections of its own, as `psql` sends it.
    Simple(Arc<WirePool>),
    /// The extended protocol on the pool's connections.
    Extended(Arc<Pool>),
}

/// Send `data` to `statement` through the extended protocol
/// (`tokio-postgres` prepares the `COPY`, then streams `CopyData`).
async fn copy_extended(
    lease: &mut Lease,
    statement: &str,
    data: &[u8],
) -> Result<u64, ExecutionError> {
    use futures_util::SinkExt as _;
    let sink = lease
        .client
        .copy_in::<_, bytes::Bytes>(statement)
        .await
        .map_err(|e| pg_error(&e, statement))?;
    futures_util::pin_mut!(sink);
    sink.send(bytes::Bytes::copy_from_slice(data))
        .await
        .map_err(|e| pg_error(&e, statement))?;
    sink.as_mut()
        .finish()
        .await
        .map_err(|e| pg_error(&e, statement))
}

async fn wire_lease(
    pool: &Arc<WirePool>,
    statement: &str,
) -> Result<(WireLease, Canceller), ExecutionError> {
    let mut lease = pool.get().await.map_err(|e| wire_error(&e, statement))?;
    let conn = lease.conn();
    let cancel = Canceller::Wire {
        pool: Arc::clone(pool),
        process_id: conn.process_id,
        secret_key: conn.secret_key,
    };
    Ok((lease, cancel))
}

impl OpDispenser for CopyDispenser {
    fn rows_per_op(&self) -> usize {
        self.batch
    }

    fn status_counters(&self) -> Vec<(&str, u64)> {
        match self.rows_total.load(Ordering::Relaxed) {
            0 => Vec::new(),
            n => vec![("rows_inserted", n)],
        }
    }

    fn execute<'a>(&'a self, cycle: u64, ctx: &'a ExecCtx<'a>) -> ExecFuture<'a> {
        let total = ctx.run_len.max(1);
        Box::pin(async move {
            let mut data: Vec<u8> = Vec::with_capacity(total * 32 * self.columns.len().max(1));
            for row in 0..total {
                ctx.wires.advance(cycle + row as u64);
                let values = gather(&self.common.op, &self.columns, ctx.wires)?;
                crate::copy::write_row(&mut data, &values);
            }
            let data = &data;
            let statement = self.statement.as_str();
            let check = |written: u64| -> Result<PgResultBody, ExecutionError> {
                if written != total as u64 {
                    return Err(op_error(
                        "CopyCount",
                        format!(
                            "op '{}': sent {total} rows, the server reports {written} \
                             copied\n  statement: {statement}",
                            self.common.op
                        ),
                        false,
                    ));
                }
                Ok(PgResultBody {
                    affected: written,
                    ..PgResultBody::default()
                })
            };
            let outcome = match &self.route {
                CopyRoute::Simple(pool) => {
                    self.common
                        .run(
                            cycle,
                            || wire_lease(pool, statement),
                            |mut lease| async move {
                                let written = lease
                                    .copy_in(statement, data)
                                    .await
                                    .map_err(|e| wire_error(&e, statement))?;
                                check(written)
                            },
                        )
                        .await?
                }
                CopyRoute::Extended(pool) => {
                    self.common
                        .run(
                            cycle,
                            || lease(pool),
                            |mut lease| async move {
                                let written = copy_extended(&mut lease, statement, data).await;
                                // A server error ends the COPY; the
                                // connection is at ReadyForQuery again.
                                if !matches!(&written, Err(ExecutionError::Adapter(_))) {
                                    lease.completed();
                                }
                                check(written?)
                            },
                        )
                        .await?
                }
            };
            self.rows_total.fetch_add(total as u64, Ordering::Relaxed);
            Ok(outcome)
        })
    }

    fn describe(&self) -> Option<String> {
        Some(self.statement.clone())
    }
}
