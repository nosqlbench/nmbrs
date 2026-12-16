// SPDX-License-Identifier: Apache-2.0

//! Bolt adapter: runs Cypher over the Bolt protocol.
//!
//! The adapter speaks Bolt 5.0 and 4.4 with a client of its own
//! (handshake, HELLO, RUN, PULL, RESET, GOODBYE and PackStream), kept
//! to what a benchmark needs: auto-commit queries, typed parameters,
//! whole results. See `docs/SRD/125_bolt_adapter.md`.
//!
//! ```yaml
//! params:
//!   host: localhost
//!   port: 7687
//!   database: bench
//! bindings: |
//!   input cycle: u64
//!   pk := u64_mod(cycle, 100000)
//!   payload := hashed_lorem_extract(cycle, 96, 96)
//! ops:
//!   write:
//!     cypher: "MERGE (n:Row \{pk: {pk}\}) SET n.payload = {payload}"
//!   read:
//!     cypher: "MATCH (n:Row \{pk: {pk}\}) RETURN n.payload AS payload"
//! ```

pub mod connection;
pub mod message;
pub mod packstream;
pub mod pool;
pub mod result;
pub mod statement;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use nmbrs_runtime::adapter::{
    AdapterError, DriverAdapter, ExecCtx, ExecutionError, Kernel, MapOpFuture, OpDispenser,
    OpResult,
};
use nmbrs_workload::model::ParsedOp;
use polydat::ast::Value;

use connection::{BoltError, ConnectConfig, Connection};
use packstream::PackValue;
use pool::Pool;
use result::BoltRows;
use statement::{Encoding, ParamPlan, Statement};

/// Default Bolt port.
pub const DEFAULT_PORT: u16 = 7687;

/// The op field that holds the Cypher text.
pub const CYPHER_FIELD: &str = "cypher";

/// Adapter settings, from workload params.
#[derive(Debug, Clone, PartialEq)]
pub struct BoltConfig {
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
    /// The graph database every op runs against, unless an op names
    /// its own. `None` leaves the server's default.
    pub database: Option<String>,
    /// Cap on open connections. `None`: as many as ops in flight.
    pub max_connections: Option<usize>,
    /// Deadline for one op's RUN + PULL.
    pub request_timeout: Duration,
    /// Deadline for opening a connection (TCP, handshake).
    pub connect_timeout: Duration,
}

impl BoltConfig {
    /// Read settings from params. A value that does not parse is an
    /// error naming the param, never a silent default.
    pub fn from_params(params: &HashMap<String, String>) -> Result<BoltConfig, String> {
        let port = match params.get("port") {
            Some(p) => p
                .parse::<u16>()
                .map_err(|_| format!("bolt: port '{p}' is not a TCP port number"))?,
            None => DEFAULT_PORT,
        };
        let max_connections = match params.get("max_connections") {
            Some(n) => match n.parse::<usize>() {
                Ok(0) | Err(_) => {
                    return Err(format!(
                        "bolt: max_connections '{n}' must be a positive whole number"
                    ));
                }
                Ok(n) => Some(n),
            },
            None => None,
        };
        let time = |name: &str, default_ms: u64| -> Result<Duration, String> {
            match params.get(name) {
                Some(v) => nmbrs_runtime::timeval::parse_time_ms(v)
                    .map(Duration::from_millis)
                    .map_err(|e| format!("bolt: {name} '{v}': {e}")),
                None => Ok(Duration::from_millis(default_ms)),
            }
        };
        let username = params.get("username").cloned();
        let password = nmbrs_runtime::secret_params::password_from_params("bolt", params)?;
        if password.is_some() && username.is_none() {
            return Err("bolt: a password was given without a username".into());
        }
        Ok(BoltConfig {
            host: params
                .get("host")
                .cloned()
                .unwrap_or_else(|| "localhost".into()),
            port,
            username,
            password,
            database: params.get("database").cloned(),
            max_connections,
            request_timeout: time("timeout", 30_000)?,
            connect_timeout: time("connect_timeout", 10_000)?,
        })
    }

    fn connect_config(&self) -> ConnectConfig {
        ConnectConfig {
            host: self.host.clone(),
            port: self.port,
            username: self.username.clone(),
            password: self.password.clone(),
            user_agent: format!("nmbrs/{}", env!("CARGO_PKG_VERSION")),
            connect_timeout: self.connect_timeout,
        }
    }
}

/// The Bolt adapter. One per distinct connection target; its pool
/// serves every op of every phase that shares it.
pub struct BoltAdapter {
    config: BoltConfig,
    pool: Arc<Pool>,
}

impl BoltAdapter {
    /// Open one connection to prove the server is reachable and speaks
    /// a version this client knows, then keep it as the pool's first.
    pub async fn connect(config: BoltConfig) -> Result<BoltAdapter, String> {
        let first = Connection::open(&config.connect_config())
            .await
            .map_err(|e| format!("bolt: {}:{}: {e}", config.host, config.port))?;
        nmbrs_runtime::observer::log(
            nmbrs_runtime::observer::LogLevel::Info,
            &format!(
                "bolt: connected to {}:{} (Bolt {})",
                config.host,
                config.port,
                first.version()
            ),
        );
        let pool = Pool::new(config.connect_config(), config.max_connections);
        pool.counters().opened.fetch_add(1, Ordering::Relaxed);
        pool.seed(first);
        Ok(BoltAdapter { config, pool })
    }
}

impl Drop for BoltAdapter {
    fn drop(&mut self) {
        // Say GOODBYE on idle connections when a runtime is there to
        // run it. Without one the sockets close without it, which the
        // server treats as a disconnect.
        let idle = self.pool.drain();
        if idle.is_empty() {
            return;
        }
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn(async move {
                    for connection in idle {
                        if let Err(e) = connection.close().await {
                            nmbrs_runtime::observer::log(
                                nmbrs_runtime::observer::LogLevel::Debug,
                                &format!("bolt: GOODBYE on shutdown failed: {e}"),
                            );
                        }
                    }
                });
            }
            Err(_) => nmbrs_runtime::observer::log(
                nmbrs_runtime::observer::LogLevel::Debug,
                &format!(
                    "bolt: closing {} idle connection(s) without GOODBYE (no runtime at drop)",
                    idle.len()
                ),
            ),
        }
    }
}

impl DriverAdapter for BoltAdapter {
    fn name(&self) -> &str {
        "bolt"
    }

    fn known_op_fields(&self) -> Option<&'static [&'static str]> {
        Some(&[CYPHER_FIELD, "database"])
    }

    fn map_op<'a>(&'a self, template: &'a ParsedOp, parent: Arc<dyn Kernel>) -> MapOpFuture<'a> {
        Box::pin(async move {
            let op = &template.name;
            let text = match template.op.get(CYPHER_FIELD) {
                Some(serde_json::Value::String(s)) => s.as_str(),
                Some(other) => {
                    return Err(format!(
                        "bolt op '{op}': `{CYPHER_FIELD}` must be a string, not {other}"
                    ));
                }
                None => {
                    return Err(format!(
                        "bolt op '{op}' has no `{CYPHER_FIELD}` field; write the Cypher \
                         statement there"
                    ));
                }
            };
            let database = match template.op.get("database") {
                Some(serde_json::Value::String(s)) => Some(s.clone()),
                Some(other) => {
                    return Err(format!(
                        "bolt op '{op}': `database` must be a string, not {other}"
                    ));
                }
                None => self.config.database.clone(),
            };
            let statement =
                statement::compose(text, |name| statement::structural_value(&*parent, name))
                    .map_err(|e| format!("bolt op '{op}': {e}"))?;
            let plans = statement::plan_params(&statement, CYPHER_FIELD, &*parent)
                .map_err(|e| format!("bolt op '{op}': {e}"))?;
            Ok(Box::new(BoltDispenser {
                pool: self.pool.clone(),
                statement,
                plans,
                database,
                request_timeout: self.config.request_timeout,
            }) as Box<dyn OpDispenser>)
        })
    }
}

struct BoltDispenser {
    pool: Arc<Pool>,
    statement: Statement,
    plans: Vec<ParamPlan>,
    database: Option<String>,
    request_timeout: Duration,
}

fn op_error(name: &str, message: String, retryable: bool) -> ExecutionError {
    ExecutionError::Op(AdapterError {
        error_name: name.into(),
        message,
        retryable,
    })
}

/// How a Bolt failure reaches nmbrs's error router.
///
/// - A server FAILURE is named by its status code
///   (`Neo.ClientError.Statement.SyntaxError`); a `TransientError`
///   code is retryable.
/// - A failed connect, or a connection lost mid-request, is
///   adapter-scope and retryable.
/// - A protocol violation or refused authentication is adapter-scope
///   and not retryable.
pub fn classify(error: BoltError) -> ExecutionError {
    match error {
        BoltError::Server { code, message } => {
            let retryable = code.starts_with("Neo.TransientError.");
            let text = format!("[{code}] {message}");
            ExecutionError::Op(AdapterError {
                error_name: code,
                message: text,
                retryable,
            })
        }
        BoltError::Connect(m) => ExecutionError::Adapter(AdapterError {
            error_name: "BoltConnectError".into(),
            message: m,
            retryable: true,
        }),
        BoltError::Io(e) => ExecutionError::Adapter(AdapterError {
            error_name: "BoltConnectionLost".into(),
            message: e.to_string(),
            retryable: true,
        }),
        BoltError::Auth { code, message } => ExecutionError::Adapter(AdapterError {
            error_name: code.clone(),
            message: format!("authentication refused: [{code}] {message}"),
            retryable: false,
        }),
        BoltError::Protocol(m) => ExecutionError::Adapter(AdapterError {
            error_name: "BoltProtocolError".into(),
            message: m,
            retryable: false,
        }),
    }
}

impl BoltDispenser {
    fn bind(&self, ctx: &ExecCtx<'_>) -> Result<Vec<(String, PackValue)>, ExecutionError> {
        self.plans
            .iter()
            .map(|plan| {
                let value = ctx.wires.get(&plan.name).ok_or_else(|| {
                    op_error(
                        "BindError",
                        format!("`{}` has no value this cycle", plan.name),
                        false,
                    )
                })?;
                let packed = to_pack(&value, plan.encoding)
                    .map_err(|e| op_error("BindError", format!("`{}`: {e}", plan.name), false))?;
                Ok((plan.name.clone(), packed))
            })
            .collect()
    }
}

impl OpDispenser for BoltDispenser {
    fn execute<'a>(
        &'a self,
        _cycle: u64,
        ctx: &'a ExecCtx<'a>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<OpResult, ExecutionError>> + Send + 'a>,
    > {
        let params = self.bind(ctx);
        Box::pin(async move {
            let params = params?;
            let mut pooled = self.pool.acquire().await.map_err(classify)?;
            let run =
                pooled
                    .connection()
                    .run(&self.statement.text, params, self.database.as_deref());
            let outcome = match tokio::time::timeout(self.request_timeout, run).await {
                Ok(outcome) => outcome,
                Err(_) => {
                    // The reply is still on its way; the connection is
                    // dropped (not released) so nobody reads it.
                    drop(pooled);
                    return Err(op_error(
                        "Timeout",
                        format!("no complete reply within {:?}", self.request_timeout),
                        true,
                    ));
                }
            };
            pooled.release();
            let outcome = outcome.map_err(classify)?;
            let body =
                BoltRows::from_records(outcome.fields, outcome.records, outcome.record_bytes)
                    .map_err(|e| {
                        ExecutionError::Adapter(AdapterError {
                            error_name: "BoltProtocolError".into(),
                            message: e,
                            retryable: false,
                        })
                    })?;
            Ok(OpResult {
                body: Some(Box::new(body)),
                skipped: false,
            })
        })
    }

    fn describe(&self) -> Option<String> {
        Some(self.statement.text.clone())
    }

    fn status_counters(&self) -> Vec<(&str, u64)> {
        let counters = self.pool.counters();
        vec![
            (
                "bolt_connections_opened",
                counters.opened.load(Ordering::Relaxed),
            ),
            (
                "bolt_connections_discarded",
                counters.discarded.load(Ordering::Relaxed),
            ),
        ]
    }
}

/// Convert a cycle's value to the PackStream value its plan names.
/// Every conversion is exact or an error; `None` (the absent value)
/// is sent as null, which is how Cypher spells absent.
pub fn to_pack(value: &Value, encoding: Encoding) -> Result<PackValue, String> {
    if matches!(value, Value::None) {
        return Ok(PackValue::Null);
    }
    let mismatch = || {
        format!(
            "a {} value cannot be sent as {encoding:?}",
            value.type_name()
        )
    };
    Ok(match (encoding, value) {
        (Encoding::SignedInt, Value::I64(v)) => PackValue::Int(*v),
        // Signed wires narrower than 64 bits travel bit-stuffed in U64.
        (Encoding::SignedInt, Value::U64(v)) => PackValue::Int(*v as i64),
        (Encoding::UnsignedInt, Value::U64(v)) => PackValue::Int(
            i64::try_from(*v).map_err(|_| format!("{v} does not fit a Bolt integer"))?,
        ),
        (Encoding::UnsignedInt, Value::I64(v)) => PackValue::Int(*v),
        (Encoding::U64Int, Value::U64(v)) => {
            PackValue::Int(i64::try_from(*v).map_err(|_| {
                format!("{v} is above {} and does not fit a Bolt integer", i64::MAX)
            })?)
        }
        (Encoding::Float | Encoding::F32Float, Value::F64(v)) => PackValue::Float(*v),
        (Encoding::Bool, Value::Bool(b)) => PackValue::Bool(*b),
        (Encoding::String, Value::Str(s)) => PackValue::String(s.to_string()),
        (Encoding::Bytes, Value::Bytes(b)) => PackValue::Bytes(b.to_vec()),
        (Encoding::Json, Value::Json(j)) => json_to_pack(j)?,
        (Encoding::FloatList, Value::VecF32(v)) => PackValue::List(
            v.as_slice()
                .iter()
                .map(|x| PackValue::Float(*x as f64))
                .collect(),
        ),
        (Encoding::FloatList, Value::VecF64(v)) => {
            PackValue::List(v.as_slice().iter().map(|x| PackValue::Float(*x)).collect())
        }
        (Encoding::IntList, Value::VecI64(v)) => {
            PackValue::List(v.as_slice().iter().map(|x| PackValue::Int(*x)).collect())
        }
        (Encoding::IntList, Value::VecI32(v)) => PackValue::List(
            v.as_slice()
                .iter()
                .map(|x| PackValue::Int(*x as i64))
                .collect(),
        ),
        (Encoding::IntList, Value::VecI16(v)) => PackValue::List(
            v.as_slice()
                .iter()
                .map(|x| PackValue::Int(*x as i64))
                .collect(),
        ),
        (Encoding::IntList, Value::VecI8(v)) => PackValue::List(
            v.as_slice()
                .iter()
                .map(|x| PackValue::Int(*x as i64))
                .collect(),
        ),
        (Encoding::Text, v) => PackValue::String(v.to_display_string()),
        _ => return Err(mismatch()),
    })
}

/// A JSON value as the PackStream value of the same shape. An integer
/// above `i64::MAX` is an error, not a float.
pub fn json_to_pack(json: &serde_json::Value) -> Result<PackValue, String> {
    use serde_json::Value as J;
    Ok(match json {
        J::Null => PackValue::Null,
        J::Bool(b) => PackValue::Bool(*b),
        J::Number(n) => match (n.as_i64(), n.as_u64(), n.as_f64()) {
            (Some(i), _, _) => PackValue::Int(i),
            (None, Some(u), _) => {
                return Err(format!("JSON integer {u} does not fit a Bolt integer"));
            }
            (None, None, Some(f)) => PackValue::Float(f),
            (None, None, None) => return Err(format!("JSON number {n} has no Bolt form")),
        },
        J::String(s) => PackValue::String(s.clone()),
        J::Array(items) => {
            PackValue::List(items.iter().map(json_to_pack).collect::<Result<_, _>>()?)
        }
        J::Object(map) => PackValue::Map(
            map.iter()
                .map(|(k, v)| Ok((k.clone(), json_to_pack(v)?)))
                .collect::<Result<_, String>>()?,
        ),
    })
}

// =========================================================================
// Adapter registration (inventory-based, link-time)
// =========================================================================

/// Params that shape the adapter instance (its connection target and
/// pool); together they are the key phases share one adapter under.
const KNOWN_PARAMS: &[&str] = &[
    "host",
    "port",
    "username",
    "password",
    "password_file",
    "database",
    "max_connections",
    "timeout",
    "connect_timeout",
];

inventory::submit! {
    nmbrs_runtime::adapter::AdapterRegistration {
        name: "bolt",
        known_params: || KNOWN_PARAMS,
        secret_params: || &["password"],
        display_preference: |_params| nmbrs_runtime::adapter::DisplayPreference::Auto,
        supported_controls: || &[],
        create: |params| Box::pin(async move {
            let config = BoltConfig::from_params(&params)?;
            Ok(Arc::new(BoltAdapter::connect(config).await?)
                as Arc<dyn nmbrs_runtime::adapter::DriverAdapter>)
        }),
    }
}

// One adapter, and so one pool, per connection target. The password
// is part of the key so two phases with different credentials do not
// share connections; it is hashed, not stored, in the key.
inventory::submit! {
    nmbrs_runtime::adapter::SharedDriverRegistration {
        adapter: "bolt",
        driver: nmbrs_runtime::adapter::DEFAULT_DRIVER_NAME,
        share_capability: nmbrs_runtime::resource_pool::ShareCapability::Shared,
        resource_key: |params| {
            let c = BoltConfig::from_params(params)?;
            let password_tag = c.password.as_deref().map(|p| {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                p.hash(&mut h);
                format!("{:016x}", h.finish())
            });
            Ok(nmbrs_runtime::resource_pool::ResourceKey::new("bolt")
                .with("host", c.host)
                .with("port", c.port.to_string())
                .with("username", c.username.unwrap_or_default())
                .with("password", password_tag.unwrap_or_default())
                .with("database", c.database.unwrap_or_default())
                .with("max_connections", c.max_connections.map(|n| n.to_string()).unwrap_or_default())
                .with("timeout_ms", c.request_timeout.as_millis().to_string())
                .with("connect_timeout_ms", c.connect_timeout.as_millis().to_string()))
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn config_defaults_and_refuses_bad_values() {
        let c = BoltConfig::from_params(&params(&[])).unwrap();
        assert_eq!(c.port, DEFAULT_PORT);
        assert_eq!(c.host, "localhost");
        assert_eq!(c.max_connections, None);
        assert_eq!(c.request_timeout, Duration::from_secs(30));

        for (k, v, why) in [
            ("port", "99999", "port"),
            ("max_connections", "0", "max_connections"),
            ("max_connections", "x", "max_connections"),
            ("timeout", "soon", "timeout"),
        ] {
            let err = BoltConfig::from_params(&params(&[(k, v)])).unwrap_err();
            assert!(err.contains(why), "{k}={v}: {err}");
        }
        let err = BoltConfig::from_params(&params(&[("password", "p")])).unwrap_err();
        assert!(err.contains("without a username"), "{err}");
    }

    /// A file this test owns, removed when it is dropped.
    struct TempFile(std::path::PathBuf);
    impl TempFile {
        fn with(name: &str, content: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("nmbrs-bolt-{}-{name}", std::process::id()));
            std::fs::write(&path, content).expect("write temp password file");
            TempFile(path)
        }
        fn path(&self) -> &str {
            self.0.to_str().expect("utf-8 temp path")
        }
    }
    impl Drop for TempFile {
        fn drop(&mut self) {
            if let Err(e) = std::fs::remove_file(&self.0) {
                eprintln!("could not remove {}: {e}", self.0.display());
            }
        }
    }

    /// The password can come from a file, so it never has to be on the
    /// command line (where the process table and shell history see it).
    #[test]
    fn password_file_supplies_the_password() {
        let f = TempFile::with("ok", "s3cret\n");
        let c = BoltConfig::from_params(&params(&[("username", "u"), ("password_file", f.path())]))
            .unwrap();
        assert_eq!(c.password.as_deref(), Some("s3cret"));
        assert_eq!(c.username.as_deref(), Some("u"));
    }

    #[test]
    fn password_file_refusals_are_named() {
        let f = TempFile::with("both", "x\n");
        let err = BoltConfig::from_params(&params(&[
            ("username", "u"),
            ("password", "p"),
            ("password_file", f.path()),
        ]))
        .unwrap_err();
        assert!(err.contains("both"), "{err}");

        let empty = TempFile::with("empty", "\n");
        let err = BoltConfig::from_params(&params(&[
            ("username", "u"),
            ("password_file", empty.path()),
        ]))
        .unwrap_err();
        assert!(err.contains("empty"), "{err}");

        let err = BoltConfig::from_params(&params(&[
            ("username", "u"),
            ("password_file", "/nonexistent/nmbrs-bolt-pw"),
        ]))
        .unwrap_err();
        assert!(err.contains("/nonexistent/nmbrs-bolt-pw"), "{err}");
        assert!(err.starts_with("bolt:"), "{err}");

        let f = TempFile::with("nouser", "x\n");
        let err = BoltConfig::from_params(&params(&[("password_file", f.path())])).unwrap_err();
        assert!(err.contains("without a username"), "{err}");
    }

    #[test]
    fn integers_convert_exactly_or_fail() {
        assert_eq!(
            to_pack(&Value::U64(7), Encoding::U64Int),
            Ok(PackValue::Int(7))
        );
        assert!(
            to_pack(&Value::U64(u64::MAX), Encoding::U64Int)
                .unwrap_err()
                .contains("does not fit")
        );
        assert_eq!(
            to_pack(&Value::U64(u64::MAX), Encoding::SignedInt),
            Ok(PackValue::Int(-1))
        );
        assert!(to_pack(&Value::Str("1".into()), Encoding::SignedInt).is_err());
    }

    #[test]
    fn text_sends_any_value_as_its_display_string() {
        assert_eq!(
            to_pack(&Value::U64(42), Encoding::Text),
            Ok(PackValue::String("42".into()))
        );
        assert_eq!(to_pack(&Value::None, Encoding::Text), Ok(PackValue::Null));
    }

    #[test]
    fn json_converts_by_shape() {
        let j = serde_json::json!({"a": [1, 2.5, "x", null, true]});
        assert_eq!(
            json_to_pack(&j),
            Ok(PackValue::Map(vec![(
                "a".into(),
                PackValue::List(vec![
                    PackValue::Int(1),
                    PackValue::Float(2.5),
                    PackValue::String("x".into()),
                    PackValue::Null,
                    PackValue::Bool(true),
                ])
            )]))
        );
        assert!(json_to_pack(&serde_json::json!(u64::MAX)).is_err());
    }

    #[test]
    fn server_failures_are_named_by_code_and_transient_ones_retry() {
        let ExecutionError::Op(e) = classify(BoltError::Server {
            code: "Neo.TransientError.Transaction.DeadlockDetected".into(),
            message: "x".into(),
        }) else {
            panic!("a server failure is op-scope");
        };
        assert_eq!(
            e.error_name,
            "Neo.TransientError.Transaction.DeadlockDetected"
        );
        assert!(e.retryable);

        let ExecutionError::Op(e) = classify(BoltError::Server {
            code: "Neo.ClientError.Statement.SyntaxError".into(),
            message: "x".into(),
        }) else {
            panic!("a server failure is op-scope");
        };
        assert!(!e.retryable);

        assert!(matches!(
            classify(BoltError::Protocol("x".into())),
            ExecutionError::Adapter(AdapterError {
                retryable: false,
                ..
            })
        ));
        assert!(matches!(
            classify(BoltError::Connect("x".into())),
            ExecutionError::Adapter(AdapterError {
                retryable: true,
                ..
            })
        ));
    }
}
