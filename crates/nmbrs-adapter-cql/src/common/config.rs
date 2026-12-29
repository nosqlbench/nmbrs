// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Engine-agnostic CQL configuration.
//!
//! [`CqlConfig`] is the parsed view of the workload params every
//! CQL engine accepts. [`CqlConsistency`] is an engine-agnostic
//! enum each driver bridges to its own consistency type via
//! `From<CqlConsistency>`.

use std::collections::HashMap;

/// Configuration for any CQL engine adapter.
///
/// Built from workload params via [`CqlConfig::from_params`]. The
/// shape and parameter names are the same across every engine —
/// `cassandra-cpp`, `scylla`, and any future addition — so a
/// workload that says `hosts=...` / `port=...` / `consistency=...`
/// drives every engine identically.
#[derive(Debug, Clone)]
pub struct CqlConfig {
    /// Where the session connects.
    pub endpoint: CqlEndpoint,
    /// A `host` param given beside a secure connect bundle. The
    /// session does not use it; the announcement says so.
    pub host_not_used: Option<String>,
    /// Keyspace to connect to. Empty means connect without a
    /// keyspace (required for the initial CREATE KEYSPACE DDL).
    /// The `{keyspace}` bind point in op templates resolves from
    /// the workload param, not this field.
    pub keyspace: String,
    pub consistency: CqlConsistency,
    pub username: Option<String>,
    pub password: Option<String>,
    pub request_timeout_ms: u64,
    /// Timeout for ESTABLISHING a connection to a node — the control
    /// connection plus each per-host connect — distinct from the
    /// per-request timeout above. Driver default 5000ms; raise it for
    /// distant / slow-to-accept clusters (the `Connection timeout` class
    /// of control-connection failure). Set via `connect_timeout`.
    pub connect_timeout_ms: u64,
    /// Exponential-reconnection policy knobs. `reconnect_base_delay_ms` is
    /// the delay before the first reconnect attempt; the backoff grows
    /// exponentially (with jitter) up to `reconnect_max_delay_ms`, then
    /// holds. Driver defaults 2000ms / 600000ms. Set via
    /// `reconnect_base_delay` / `reconnect_max_delay`. Honored by the
    /// cassandra-cpp engine; the scylla engine manages reconnection
    /// internally and leaves these declared-but-inert (see `known_params`).
    pub reconnect_base_delay_ms: u64,
    pub reconnect_max_delay_ms: u64,
    /// True when the operator explicitly set either `reconnect_*`
    /// param. The scylla engine manages reconnection internally and
    /// cannot honor them — it warns visibly instead of accepting
    /// silently (catchup D2, "never ignore silently").
    pub reconnect_params_explicit: bool,
    /// Connection-survival knobs (SRD-103 §"session tuning"). During a
    /// server stall (GC pause, compaction storm) heartbeats go
    /// unanswered; once a connection passes `connection_idle_timeout`
    /// without a successful heartbeat response the driver terminates it,
    /// and with no live connections the host is ejected from the policy —
    /// every request then fails instantly with `LIB_NO_HOSTS_AVAILABLE`
    /// until reconnect. Raising the idle timeout well past the longest
    /// expected stall keeps the host in the policy (in-flight requests
    /// still honour their own request timeouts — these knobs govern the
    /// CONNECTION's survival, not the requests'). Driver defaults:
    /// heartbeat 30s, idle timeout 60s. Set via `heartbeat_interval` /
    /// `connection_idle_timeout` (duration strings). cassandra-cpp maps
    /// them to its heartbeat/idle machinery; scylla maps them to the
    /// driver's CQL-layer `keepalive_interval` / `keepalive_timeout`
    /// (nearest equivalents: same survive-the-stall intent).
    pub heartbeat_interval_ms: u64,
    pub connection_idle_timeout_ms: u64,
    /// Initial value of the per-execute tracing probability
    /// (0.0–1.0). Engine-specific dispenser code seeds the
    /// `cql_trace_rate` dynamic control with this value, then
    /// reads the live atomic per cycle. `None` means "leave the
    /// control at its default 0.0" — tracing off until the
    /// operator turns it on. Only the cassandra-cpp engine
    /// honors this today; the scylla engine leaves the surface
    /// declared but does not yet wire the per-statement
    /// tracing flag.
    pub trace_rate: Option<f64>,
    /// Another name for the trace-log file. `None` is
    /// `cql_traces.jsonl`. Either way the file is in the session's
    /// own directory: the name is relative to it, and one that is
    /// absolute or holds `..` is refused, since a workload file can
    /// set it.
    pub trace_log_path: Option<String>,
}

impl Default for CqlConfig {
    fn default() -> Self {
        Self {
            endpoint: CqlEndpoint::Contact {
                hosts: DEFAULT_HOSTS.into(),
                port: DEFAULT_PORT,
            },
            host_not_used: None,
            keyspace: String::new(),
            consistency: CqlConsistency::LocalOne,
            username: None,
            password: None,
            request_timeout_ms: 12_000,
            connect_timeout_ms: 5_000,
            reconnect_base_delay_ms: 2_000,
            reconnect_max_delay_ms: 600_000,
            reconnect_params_explicit: false,
            // Driver defaults — see the field doc.
            heartbeat_interval_ms: 30_000,
            connection_idle_timeout_ms: 60_000,
            trace_rate: None,
            trace_log_path: None,
        }
    }
}

impl CqlConfig {
    /// Say where a session is about to be opened, before it is. Every
    /// run that reaches a target names it in the log, including a
    /// `dryrun=` level that opens sessions without executing ops, so
    /// which target was touched is never a matter of inference.
    ///
    /// `host_not_used` is a `host` param given beside a secure connect
    /// bundle: the session does not use it, and says so here.
    pub fn announce_connect(&self, engine: &str) {
        if let Some(host) = &self.host_not_used {
            nmbrs_runtime::diag!(
                nmbrs_runtime::observer::LogLevel::Warn,
                "cql: `host={host}` is not used for the session, which connects \
                 through a secure connect bundle"
            );
        }
        nmbrs_runtime::diag!(
            nmbrs_runtime::observer::LogLevel::Info,
            "cql: opening a session {} keyspace={} ({engine} engine)",
            self.endpoint.announced(),
            self.keyspace
        );
    }

    /// SRD-35 Push B — derive the pool resource key from
    /// the *instance-shaping* params (cluster contact
    /// info, keyspace, auth). Timeout / reconnection tuning
    /// (`request_timeout_ms`, `connect_timeout_ms`,
    /// `reconnect_base_delay_ms`, `reconnect_max_delay_ms`) and
    /// per-phase values (`trace_rate`, `trace_log_path`) are
    /// deliberately excluded — they tune a session, they don't
    /// identify one, so phases that differ only in these knobs
    /// still share one instance (the first to connect shapes it).
    /// `consistency` is likewise excluded (SRD-103 §7): it is a
    /// per-statement concern applied per op via the modifier chain,
    /// not a session identity, so a read-at-`LOCAL_ONE` phase and a
    /// write-at-`LOCAL_QUORUM` phase against the same cluster share
    /// one session.
    ///
    /// Two phases whose `CqlConfig` produces equal keys
    /// share a single live cassandra-cpp / scylla session
    /// across the entire workload; differing values
    /// produce distinct sessions. The `driver_name`
    /// argument distinguishes engines so a workload that
    /// runs both `cassandra-cpp` and `scylla` against the
    /// same cluster gets two independent sessions (one per
    /// driver library).
    pub fn to_resource_key(&self, driver_name: &str) -> nmbrs_runtime::resource_pool::ResourceKey {
        let key = nmbrs_runtime::resource_pool::ResourceKey::new("cql").with("driver", driver_name);
        let key = match &self.endpoint {
            CqlEndpoint::Contact { hosts, port } => {
                key.with("hosts", hosts).with("port", port.to_string())
            }
            CqlEndpoint::Bundle(path) => {
                key.with(SECURE_CONNECT_BUNDLE_PARAM, path.to_string_lossy())
            }
        };
        key.with("keyspace", &self.keyspace)
            // Auth identity is part of the instance —
            // changing the username produces a different
            // logical session. The password is a secret
            // field: part of identity, never printed.
            .with("username", self.username.as_deref().unwrap_or(""))
            .with_secret("password", self.password.as_deref().unwrap_or(""))
    }

    /// Parse from workload params. Errors are returned as user-
    /// readable strings; callers prepend their own context.
    ///
    /// Recognized params (a superset is fine; unknown keys are
    /// ignored here and validated by the runner against the
    /// adapter's `known_params` list):
    ///
    /// | Param | Default | Notes |
    /// |-------|---------|-------|
    /// | `hosts` / `host` | `127.0.0.1` | comma-separated contact points |
    /// | `port` | `9042` | |
    /// | `secure_connect_bundle` | none | a secure connect bundle zip, in place of `hosts` and `port` |
    /// | `keyspace` | `""` | use `connect_keyspace=""` to force no keyspace |
    /// | `connect_keyspace` | (overrides `keyspace`) | escape hatch for DDL phases |
    /// | `consistency` | `LOCAL_ONE` | see [`CqlConsistency::parse`] for valid values |
    /// | `username`, `password` | none | both required for auth |
    /// | `password_file` | none | a file holding the password, in place of `password` |
    /// | `request_timeout_ms` | `12000` | per-request timeout (ms escape hatch) |
    /// | `request_timeout` / `timeout` | `12000ms` | per-request timeout (timeval) |
    /// | `connect_timeout` | `5000ms` | connection-establishment timeout (timeval) |
    /// | `reconnect_base_delay` | `2000ms` | exponential-reconnect base delay (timeval) |
    /// | `reconnect_max_delay` | `600000ms` | exponential-reconnect max delay (timeval) |
    pub fn from_params(params: &HashMap<String, String>) -> Result<Self, String> {
        let endpoint = CqlEndpoint::from_params(params)?;
        let host_not_used = match &endpoint {
            CqlEndpoint::Bundle(_) => params.get("host").filter(|v| !v.is_empty()).cloned(),
            CqlEndpoint::Contact { .. } => None,
        };
        let mut config = Self {
            endpoint,
            host_not_used,
            ..Self::default()
        };
        // connect_keyspace overrides keyspace for the driver
        // connection, leaving {keyspace} in op templates to
        // resolve from workload params.
        if let Some(v) = params.get("connect_keyspace") {
            config.keyspace = v.clone();
        } else if let Some(v) = params.get("keyspace") {
            config.keyspace = v.clone();
        }
        if let Some(v) = params.get("consistency") {
            config.consistency = CqlConsistency::parse(v).ok_or_else(|| {
                format!(
                    "unrecognized consistency level '{v}'. \
                     Valid: {}",
                    CqlConsistency::valid_names().join(", "),
                )
            })?;
        }
        // An empty value is how a workload declares the param without
        // giving it; it is the same as leaving the param out.
        let given = |name: &str| params.get(name).filter(|v| !v.is_empty());
        config.password = match (given("password"), given("password_file")) {
            (Some(_), Some(_)) => {
                return Err("`password` and `password_file` were both given; give one".into());
            }
            (Some(v), None) => Some(v.clone()),
            (None, Some(path)) => Some(read_password_file(path)?),
            (None, None) => None,
        };
        config.username = given("username").cloned();
        // Credentials are a pair. One without the other would open an
        // unauthenticated session and say nothing.
        match (&config.username, &config.password) {
            (Some(_), None) => {
                return Err("`username` was given without `password` or `password_file`".into());
            }
            (None, Some(_)) => return Err("a password was given without `username`".into()),
            _ => {}
        }
        if let Some(v) = params.get("request_timeout_ms") {
            config.request_timeout_ms = v.parse().map_err(|_| {
                format!("invalid request_timeout_ms value '{v}' — expected an integer")
            })?;
        }
        // `timeout` is the canonical root request-timeout default: a duration
        // spec-string (`60s`, `500ms`) or a bare number = fractional seconds
        // (`60`, `60.5`). WINS over `request_timeout_ms` (the ms escape hatch),
        // matching the per-op `timeout` precedence; per-op `timeout` still
        // overrides this connection default.
        if let Some(v) = params.get("timeout") {
            config.request_timeout_ms = nmbrs_runtime::timeval::parse_time_ms(v)
                .map_err(|e| format!("invalid timeout value '{v}': {e}"))?;
        }
        // `request_timeout` is the explicit peer of `connect_timeout` and the
        // canonical name for the connection request timeout (`timeout` is the
        // legacy shorthand for the same knob). Placed after `timeout` so the
        // explicit name wins when both are set. timeval or bare frac-seconds.
        if let Some(v) = params.get("request_timeout") {
            config.request_timeout_ms = nmbrs_runtime::timeval::parse_time_ms(v)
                .map_err(|e| format!("invalid request_timeout value '{v}': {e}"))?;
        }
        // `connect_timeout` bounds connection ESTABLISHMENT (control + per-host
        // connect), distinct from the per-request timeout. This is the knob for
        // the `Connection timeout` control-connection failure class. timeval or
        // bare frac-seconds; driver default 5000ms.
        if let Some(v) = params.get("connect_timeout") {
            config.connect_timeout_ms = nmbrs_runtime::timeval::parse_time_ms(v)
                .map_err(|e| format!("invalid connect_timeout value '{v}': {e}"))?;
        }
        // Exponential-reconnection policy knobs (cassandra-cpp engine; see the
        // field docs). timeval or bare frac-seconds each.
        if let Some(v) = params.get("reconnect_base_delay") {
            config.reconnect_base_delay_ms = nmbrs_runtime::timeval::parse_time_ms(v)
                .map_err(|e| format!("invalid reconnect_base_delay value '{v}': {e}"))?;
            config.reconnect_params_explicit = true;
        }
        if let Some(v) = params.get("reconnect_max_delay") {
            config.reconnect_max_delay_ms = nmbrs_runtime::timeval::parse_time_ms(v)
                .map_err(|e| format!("invalid reconnect_max_delay value '{v}': {e}"))?;
            config.reconnect_params_explicit = true;
        }
        if let Some(v) = params.get("heartbeat_interval") {
            config.heartbeat_interval_ms = nmbrs_runtime::timeval::parse_time_ms(v)
                .map_err(|e| format!("invalid heartbeat_interval value '{v}': {e}"))?;
        }
        if let Some(v) = params.get("connection_idle_timeout") {
            config.connection_idle_timeout_ms = nmbrs_runtime::timeval::parse_time_ms(v)
                .map_err(|e| format!("invalid connection_idle_timeout value '{v}': {e}"))?;
        }
        if let Some(v) = params.get("trace_rate") {
            let parsed: f64 = v.parse().map_err(|_| {
                format!("invalid trace_rate value '{v}' — expected a probability in [0.0, 1.0]")
            })?;
            if !(0.0..=1.0).contains(&parsed) || !parsed.is_finite() {
                return Err(format!(
                    "trace_rate '{v}' out of range — must be a finite probability in [0.0, 1.0]"
                ));
            }
            config.trace_rate = Some(parsed);
        }
        if let Some(v) = params.get("trace_log")
            && !v.is_empty()
        {
            config.trace_log_path = Some(v.clone());
        }
        Ok(config)
    }
}

/// Engine-agnostic CQL consistency level.
///
/// Each engine adapter implements `From<CqlConsistency>` for its
/// driver's native consistency type. Names match the CQL spec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CqlConsistency {
    Any,
    One,
    Two,
    Three,
    Quorum,
    All,
    LocalQuorum,
    EachQuorum,
    LocalOne,
}

/// The param naming a secure connect bundle (SRD-123).
pub const SECURE_CONNECT_BUNDLE_PARAM: &str = "secure_connect_bundle";

/// The contact point a session uses when none is given.
const DEFAULT_HOSTS: &str = "127.0.0.1";

/// The port a session uses when none is given.
const DEFAULT_PORT: u16 = 9042;

/// Where a CQL session connects (SRD-123). A config holds one of
/// these, so it cannot name contact points and a bundle at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CqlEndpoint {
    /// Contact points and a port.
    Contact {
        /// Comma-separated contact points.
        hosts: String,
        /// The port of a contact point that names none.
        port: u16,
    },
    /// A secure connect bundle, which supplies its own endpoints and
    /// TLS material.
    Bundle(std::path::PathBuf),
}

impl CqlEndpoint {
    /// The endpoint the params name. A bundle given beside `hosts` or
    /// `port` is refused: the bundle supplies the endpoints, and a
    /// contact point the run would not use is not accepted. `host` is
    /// not refused, because workloads declare it for their own use as
    /// well (a metrics URI, say) and it then reaches every run; a
    /// session opened through a bundle says it did not use it
    /// ([`CqlConfig::announce_connect`]). A bundle path that is not a
    /// readable file is refused here, before any phase runs.
    fn from_params(params: &HashMap<String, String>) -> Result<Self, String> {
        // An empty value is how a workload declares a param without
        // giving it.
        let given = |name: &str| params.get(name).filter(|v| !v.is_empty());
        if let Some(path) = given(SECURE_CONNECT_BUNDLE_PARAM) {
            if let Some(other) = ["hosts", "port"]
                .into_iter()
                .find(|name| given(name).is_some())
            {
                return Err(format!(
                    "`{SECURE_CONNECT_BUNDLE_PARAM}` and `{other}` were both given; \
                     a secure connect bundle supplies its own endpoints. If `{other}` \
                     is a default of the workload, clear it with `{other}=`"
                ));
            }
            std::fs::File::open(path)
                .and_then(|file| file.metadata())
                .map_err(|e| format!("{SECURE_CONNECT_BUNDLE_PARAM} '{path}': {e}"))
                .and_then(|meta| {
                    if meta.is_file() {
                        Ok(())
                    } else {
                        Err(format!(
                            "{SECURE_CONNECT_BUNDLE_PARAM} '{path}' is not a file"
                        ))
                    }
                })?;
            return Ok(Self::Bundle(std::path::PathBuf::from(path)));
        }
        let hosts = params
            .get("hosts")
            .or_else(|| params.get("host"))
            .cloned()
            .unwrap_or_else(|| DEFAULT_HOSTS.into());
        let port = match params.get("port") {
            Some(v) => v
                .parse()
                .map_err(|_| format!("invalid port value '{v}' — expected an integer"))?,
            None => DEFAULT_PORT,
        };
        Ok(Self::Contact { hosts, port })
    }

    /// How the endpoint is named when a session is announced: the
    /// contact points, or the bundle's file name without its
    /// directory.
    fn announced(&self) -> String {
        match self {
            Self::Contact { hosts, port } => format!("to hosts={hosts} port={port}"),
            Self::Bundle(path) => format!(
                "through secure connect bundle {}",
                path.file_name()
                    .map(|name| name.to_string_lossy())
                    .unwrap_or_else(|| path.to_string_lossy())
            ),
        }
    }
}

/// The password a `password_file` holds: the file's content with one
/// trailing line ending removed (SRD-122). The path, not the content,
/// is what a run's params record.
fn read_password_file(path: &str) -> Result<String, String> {
    let content =
        std::fs::read_to_string(path).map_err(|e| format!("password_file '{path}': {e}"))?;
    let password = content
        .strip_suffix("\r\n")
        .or_else(|| content.strip_suffix('\n'))
        .unwrap_or(&content);
    if password.is_empty() {
        return Err(format!("password_file '{path}' is empty"));
    }
    Ok(password.to_string())
}

impl CqlConsistency {
    /// Parse from a CQL spec string. Case-insensitive.
    /// Returns `None` for unrecognized values.
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_uppercase().as_str() {
            "ANY" => Some(Self::Any),
            "ONE" => Some(Self::One),
            "TWO" => Some(Self::Two),
            "THREE" => Some(Self::Three),
            "QUORUM" => Some(Self::Quorum),
            "ALL" => Some(Self::All),
            "LOCAL_QUORUM" => Some(Self::LocalQuorum),
            "EACH_QUORUM" => Some(Self::EachQuorum),
            "LOCAL_ONE" => Some(Self::LocalOne),
            _ => None,
        }
    }

    /// All accepted spec strings, in canonical order. Surfaced in
    /// error messages when a parse fails.
    pub fn valid_names() -> &'static [&'static str] {
        &[
            "ANY",
            "ONE",
            "TWO",
            "THREE",
            "QUORUM",
            "ALL",
            "LOCAL_QUORUM",
            "EACH_QUORUM",
            "LOCAL_ONE",
        ]
    }
}

#[cfg(test)]
mod tests;
