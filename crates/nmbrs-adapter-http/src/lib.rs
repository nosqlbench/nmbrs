// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! HTTP adapter: executes operations as HTTP requests.
//!
//! Op template fields map to HTTP request components:
//! - `method` — GET, POST, PUT, DELETE, PATCH, HEAD (default: GET)
//! - `uri` or `url` — the request URL (required)
//! - `body` — request body (for POST/PUT/PATCH)
//! - `content_type` — Content-Type header (default: application/json)
//! - `headers` — additional headers as "Name: Value" lines
//! - `ok_status` — expected status codes (default: 200-299)
//! - `rows_at` — JSON pointer to the array of result rows
//!   (`/results/bindings`); the op's result is that array
//! - `auth` — `basic` (default) or `none`: whether this op sends the
//!   adapter's Basic credentials
//!
//! Adapter params `username` with `password` or `password_file` give
//! HTTP Basic credentials, sent with every request unless an op says
//! `auth: none`. `password` is a secret param (SRD-122).
//!
//! Example workload:
//! ```yaml
//! bindings: |
//!   user_id := mod(hash(cycle), 1000000)
//! ops:
//!   read:
//!     method: GET
//!     uri: "http://localhost:8080/api/users/{user_id}"
//!   write:
//!     method: POST
//!     uri: "http://localhost:8080/api/users"
//!     body: '{"id": {user_id}, "name": "user_{user_id}"}'
//!     content_type: application/json
//! ```

use nmbrs_runtime::adapter::{
    AdapterError, DriverAdapter, ExecutionError, JsonBody, OpDispenser, OpResult, ResultBody,
    TextBody,
};
use nmbrs_workload::model::ParsedOp;

/// Configuration for the HTTP adapter.
pub struct HttpConfig {
    /// Base URL prefix prepended to relative URIs.
    pub base_url: Option<String>,
    /// Default timeout per request in milliseconds.
    pub timeout_ms: u64,
    /// Timeout for ESTABLISHING the TCP connection (the connect
    /// phase), in ms. `None` leaves reqwest on the OS default (~tens
    /// of seconds for an unreachable host). Distinct from `timeout_ms`
    /// — the whole-request deadline — which cannot bound a connection
    /// that never opens. Set via the `connect_timeout` param.
    pub connect_timeout_ms: Option<u64>,
    /// Whether to follow redirects.
    pub follow_redirects: bool,
    /// HTTP Basic credentials sent with every request unless the op says
    /// `auth: none`: `username` plus `password` or `password_file`.
    pub basic_auth: Option<BasicAuth>,
}

/// Basic-auth credentials. `Debug` never prints the password.
#[derive(Clone)]
pub struct BasicAuth {
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for BasicAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BasicAuth")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// The credentials part of the shared-resource key: the username and a
/// hash of the password, so phases with different credentials never
/// share a client and the key never holds the password.
fn auth_key(auth: Option<&BasicAuth>) -> String {
    use std::hash::{Hash, Hasher};
    match auth {
        None => String::new(),
        Some(a) => {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            a.password.hash(&mut h);
            format!("{}:{:016x}", a.username, h.finish())
        }
    }
}

/// `username` with `password` / `password_file`: Basic credentials. A
/// password without a username is refused, as the other adapters do.
fn basic_auth_from_params(
    params: &std::collections::HashMap<String, String>,
) -> Result<Option<BasicAuth>, String> {
    let password = nmbrs_runtime::secret_params::password_from_params("http", params)?;
    let username = params.get("username").filter(|v| !v.is_empty()).cloned();
    match (username, password) {
        (Some(username), Some(password)) => Ok(Some(BasicAuth { username, password })),
        (Some(username), None) => Ok(Some(BasicAuth {
            username,
            password: String::new(),
        })),
        (None, Some(_)) => Err("http: a password was given without `username`".into()),
        (None, None) => Ok(None),
    }
}

impl Default for HttpConfig {
    fn default() -> Self {
        Self {
            base_url: None,
            timeout_ms: 30_000,
            connect_timeout_ms: None,
            follow_redirects: true,
            basic_auth: None,
        }
    }
}

impl HttpConfig {
    /// Construct a config from CLI/workload params.
    ///
    /// `timeout` is whole milliseconds (`5000`) or a duration with a
    /// unit (`5s`, `250ms`). Any other value is an error: falling back
    /// to the default would run the whole workload on a timeout nobody
    /// chose.
    pub fn from_params(params: &std::collections::HashMap<String, String>) -> Result<Self, String> {
        let timeout_ms = match params.get("timeout") {
            Some(s) => parse_timeout_param(s)?,
            None => 30_000,
        };
        Ok(Self {
            base_url: params.get("base_url").or(params.get("host")).cloned(),
            timeout_ms,
            // No client-wide `connect_timeout` from workload params: that
            // name is already the CQL cluster-connect timeout at the workload
            // root, and one value can't be both. HTTP takes `connect_timeout`
            // as a PER-OP field instead (see `map_op`), so a Jolokia op can
            // fail-fast without touching the CQL connect budget.
            connect_timeout_ms: None,
            follow_redirects: true,
            basic_auth: basic_auth_from_params(params)?,
        })
    }
}

/// The `timeout` param: a bare integer is milliseconds (the adapter's
/// long-standing reading); a value with a unit goes through the shared
/// duration parser.
fn parse_timeout_param(s: &str) -> Result<u64, String> {
    if let Ok(ms) = s.trim().parse::<u64>() {
        return Ok(ms);
    }
    if s.trim().ends_with(|c: char| c.is_ascii_alphabetic()) {
        return nmbrs_runtime::timeval::parse_time_ms(s)
            .map_err(|e| format!("http: timeout '{s}': {e}"));
    }
    Err(format!(
        "http: timeout '{s}' is neither whole milliseconds (5000) nor a duration with a unit (5s)"
    ))
}

/// The HTTP adapter: executes ops as HTTP requests.
pub struct HttpAdapter {
    client: reqwest::Client,
    base_url: Option<String>,
    /// Retained so `map_op` can rebuild a client with a PER-OP
    /// `connect_timeout` — reqwest's `.connect_timeout()` is client-wide,
    /// not settable per request.
    config: HttpConfig,
}

/// Build a reqwest client from the adapter config, optionally overriding the
/// connect-timeout for a single op. reqwest's `.connect_timeout()` is a
/// client-wide setting, so a per-op value needs its own client — built once
/// at map_op (per op template), never per request.
fn build_http_client(
    config: &HttpConfig,
    connect_timeout_override_ms: Option<u64>,
) -> reqwest::Client {
    let mut builder = reqwest::Client::builder()
        .timeout(std::time::Duration::from_millis(config.timeout_ms))
        .redirect(if config.follow_redirects {
            reqwest::redirect::Policy::limited(10)
        } else {
            reqwest::redirect::Policy::none()
        });
    if let Some(ct) = connect_timeout_override_ms.or(config.connect_timeout_ms) {
        builder = builder.connect_timeout(std::time::Duration::from_millis(ct));
    }
    builder.build().expect("failed to build HTTP client")
}

impl Default for HttpAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpAdapter {
    /// Create with default config.
    pub fn new() -> Self {
        Self::with_config(HttpConfig::default())
    }

    /// Create with explicit config.
    pub fn with_config(config: HttpConfig) -> Self {
        let client = build_http_client(&config, None);
        let base_url = config.base_url.clone();
        Self {
            client,
            base_url,
            config,
        }
    }
}

/// Classify a reqwest error into an error name for the error router.
/// Format a reqwest error together with its `.source()` chain. reqwest's
/// own `Display` shows only the top layer (`error sending request for url
/// (…)`); the ACTUAL cause — connection refused, connect timeout, dns
/// failure — lives in the sources. Append each distinct layer so the
/// operator sees WHAT failed, not just that something did.
fn format_error_chain(e: &reqwest::Error) -> String {
    use std::error::Error;
    let mut msg = e.to_string();
    let mut src: Option<&(dyn Error + 'static)> = e.source();
    while let Some(s) = src {
        let layer = s.to_string();
        if !layer.is_empty() && !msg.contains(&layer) {
            msg.push_str(": ");
            msg.push_str(&layer);
        }
        src = s.source();
    }
    msg
}

/// True when the failure is a transient connection-phase problem —
/// connect refused/reset/timeout, or a request timeout — worth retrying.
/// reqwest's top-level `is_connect()` / `is_timeout()` report false when
/// the real cause is buried under a generic "error sending request", so
/// also walk the `.source()` chain for an io connect/timeout error.
fn is_transient_failure(e: &reqwest::Error) -> bool {
    use std::error::Error;
    if e.is_timeout() || e.is_connect() {
        return true;
    }
    let mut src: Option<&(dyn Error + 'static)> = e.source();
    while let Some(s) = src {
        if let Some(io) = s.downcast_ref::<std::io::Error>() {
            use std::io::ErrorKind::*;
            if matches!(
                io.kind(),
                ConnectionRefused
                    | ConnectionReset
                    | ConnectionAborted
                    | TimedOut
                    | NotConnected
                    | BrokenPipe
            ) {
                return true;
            }
        }
        let low = s.to_string().to_ascii_lowercase();
        if low.contains("timed out")
            || low.contains("connection refused")
            || low.contains("connection reset")
            || low.contains("dns error")
            || low.contains("unreachable")
        {
            return true;
        }
        src = s.source();
    }
    false
}

/// Parsed `ok_status` spec: comma-separated status codes and
/// inclusive ranges (`"200-299,404"`). The adapter's doc has
/// always promised this field; SRD-30's unknown-field guard is
/// what surfaced that it was never wired.
#[derive(Debug, Clone)]
struct OkStatusSpec(Vec<(u16, u16)>);

impl OkStatusSpec {
    fn parse(spec: &str) -> Result<Self, String> {
        let mut ranges = Vec::new();
        for piece in spec.split(',') {
            let piece = piece.trim();
            if piece.is_empty() {
                continue;
            }
            let (lo, hi) = match piece.split_once('-') {
                Some((a, b)) => (a.trim(), b.trim()),
                None => (piece, piece),
            };
            let lo: u16 = lo.parse().map_err(|_| {
                format!("ok_status '{spec}': '{piece}' is not a status code or range")
            })?;
            let hi: u16 = hi.parse().map_err(|_| {
                format!("ok_status '{spec}': '{piece}' is not a status code or range")
            })?;
            if lo > hi {
                return Err(format!("ok_status '{spec}': range '{piece}' is inverted"));
            }
            ranges.push((lo, hi));
        }
        if ranges.is_empty() {
            return Err(format!("ok_status '{spec}': no status codes"));
        }
        Ok(Self(ranges))
    }

    fn accepts(&self, status: u16) -> bool {
        self.0.iter().any(|&(lo, hi)| (lo..=hi).contains(&status))
    }
}

fn classify_reqwest_error(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "Timeout".into()
    } else if e.is_connect() {
        "ConnectionRefused".into()
    } else if is_transient_failure(e) {
        // Connect/timeout cause buried under a generic request error —
        // name it by the underlying reason so `errors:` policies and the
        // operator both see a connection problem, not bare "RequestError".
        if format_error_chain(e)
            .to_ascii_lowercase()
            .contains("timed out")
        {
            "Timeout".into()
        } else {
            "ConnectionRefused".into()
        }
    } else if e.is_request() {
        "RequestError".into()
    } else {
        "HttpError".into()
    }
}

impl DriverAdapter for HttpAdapter {
    fn name(&self) -> &str {
        "http"
    }

    /// HTTP adapter reads a closed vocabulary of op fields:
    /// request-shape (`method`, `uri` / `url`), body framing
    /// (`content_type`, `body`), and header overrides
    /// (`headers`). Declaring the list opts this adapter into
    /// SRD 30's unknown-field guard — typos like `bdoy:` or
    /// misplaced core directives surface at init time rather
    /// than silently becoming ResolvedFields the adapter never
    /// looks at.
    fn known_op_fields(&self) -> Option<&'static [&'static str]> {
        // `request_timeout_ms` (not `timeout_ms`) to avoid
        // colliding with the polling wrapper's `timeout_ms`,
        // which is the loop-level deadline. The HTTP adapter's
        // value is a single-request budget.
        //
        // `on_timeout` is the SRD-74-style modifier that turns
        // an HTTP-client-side timeout into a non-error empty
        // result. Pairs with a short `request_timeout_ms` to
        // express "fire and yield" — the server keeps doing
        // its work whether or not the client is still
        // listening (the canonical use case is Cassandra's
        // synchronous `forceKeyspaceCompaction`, where the
        // poll layer is the actual waiter / observer).
        Some(&[
            "method",
            "content_type",
            "uri",
            "url",
            "body",
            "headers",
            "request_timeout_ms",
            "on_timeout",
            "connect_timeout",
            "expect_body",
            "ok_status",
            "rows_at",
            "auth",
        ])
    }

    fn map_op<'a>(
        &'a self,
        template: &'a ParsedOp,
        // Every field of this adapter's ops is read at cycle time,
        // through the wires of the kernel the runtime bound the op
        // against; nothing is read from it here.
        _parent: std::sync::Arc<dyn nmbrs_runtime::adapter::Kernel>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Box<dyn OpDispenser>, String>> + Send + 'a>,
    > {
        Box::pin(async move {
            // Extract static method from template (default GET)
            let method = template
                .op
                .get("method")
                .and_then(|v: &serde_json::Value| v.as_str())
                .map(|s: &str| s.to_uppercase())
                .unwrap_or_else(|| "GET".into());

            // Extract content type (default application/json)
            let content_type = template
                .op
                .get("content_type")
                .and_then(|v: &serde_json::Value| v.as_str())
                .unwrap_or("application/json")
                .to_string();

            // SRD-68 Push 5: snapshot the per-cycle field templates at
            // map_op. Each is rendered through `substitute_via_wires`
            // at execute — the generic Polydat API resolves bind points by
            // name, no synthesis-layer ResolvedFields involvement.
            // `url` is an alias for `uri`; honour whichever appears.
            let uri_template = template
                .op
                .get("uri")
                .or_else(|| template.op.get("url"))
                .and_then(|v| v.as_str())
                .map(String::from);
            let body_template = template
                .op
                .get("body")
                .and_then(|v| v.as_str())
                .map(String::from);
            let headers_template = template
                .op
                .get("headers")
                .and_then(|v| v.as_str())
                .map(String::from);
            // Per-op timeout override. Cassandra's
            // `forceKeyspaceCompaction` JMX op is synchronous (blocks
            // for the entire compaction); the default 30s client
            // timeout is far too short for any real table size. This
            // field lets workloads opt into a longer per-request
            // budget without raising the adapter-wide default.
            // Named `request_timeout_ms` (not `timeout_ms`) so it
            // doesn't collide with the polling wrapper's loop-level
            // `timeout_ms`.
            let per_op_timeout_ms = match template.op.get("request_timeout_ms") {
                None => None,
                Some(v) => Some(
                    v.as_u64()
                        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
                        .ok_or_else(|| {
                            format!(
                                "op '{}': request_timeout_ms {v} is not whole milliseconds",
                                template.name
                            )
                        })?,
                ),
            };

            // `on_timeout: accept` is the fire-and-yield modifier
            // (SRD-74-style). When a request_timeout_ms is set and
            // the HTTP client trips it, the adapter would normally
            // return a `Timeout` ExecutionError that fails the
            // op. With `accept`, that specific outcome converts to
            // a successful `OpResult` with no body — the server
            // is presumed to still be doing the work; the polling
            // layer is what observes its completion.
            //
            // Errors that are NOT `is_timeout()` (connection
            // refused, body read errors, non-2xx responses) still
            // surface normally. The modifier only translates
            // client-side request-timeout firings.
            // `expect_body: false` DECLARES that a body-less success is a normal
            // outcome for this op — the fire-and-forget trigger whose work the
            // poll layer observes, or any 204. The accept-timeout diagnostic
            // below exists to explain a SURPRISE; an op that has said it expects
            // no body is not surprised, and on a 256-phase sweep that warning is
            // pure noise repeated once per tier. Declaring it drops the line to
            // Debug rather than removing it, so `--log-level=debug` can still
            // recover the timing.
            let expect_body = template
                .op
                .get("expect_body")
                .and_then(|v: &serde_json::Value| v.as_bool())
                .unwrap_or(true);
            let on_timeout_accept = template
                .op
                .get("on_timeout")
                .and_then(|v| v.as_str())
                .map(|s| s.eq_ignore_ascii_case("accept"))
                .unwrap_or(false);

            // Per-op connect timeout. reqwest's `.connect_timeout()` is
            // client-wide, so an op that sets `connect_timeout` (a duration
            // spec-string like `15s`, or a bare number = fractional seconds) gets
            // its OWN client built with that value. Distinct from
            // `request_timeout_ms` (the response deadline): this bounds the TCP
            // CONNECT phase, so an unreachable endpoint fails fast and `retries:`
            // kicks in instead of hanging on the OS default (~tens of seconds).
            let connect_timeout_ms = match template.op.get("connect_timeout") {
                None => None,
                Some(v) => {
                    let text = match v {
                        serde_json::Value::String(s) => s.clone(),
                        serde_json::Value::Number(n) => n.to_string(),
                        other => {
                            return Err(format!(
                                "op '{}': connect_timeout {other} is not a duration",
                                template.name
                            ));
                        }
                    };
                    Some(nmbrs_runtime::timeval::parse_time_ms(&text).map_err(|e| {
                        format!("op '{}': connect_timeout '{text}': {e}", template.name)
                    })?)
                }
            };
            let client = match connect_timeout_ms {
                Some(_) => build_http_client(&self.config, connect_timeout_ms),
                None => self.client.clone(),
            };

            // `ok_status` — which response statuses count as success
            // for THIS op (`"200-299,404"`). Default: reqwest's
            // is_success (2xx). The canonical use is idempotent
            // teardown, where 404 on an absent resource is the no-op
            // outcome, not an error.
            let ok_status = match template.op.get("ok_status").and_then(|v| v.as_str()) {
                Some(spec) => Some(
                    OkStatusSpec::parse(spec)
                        .map_err(|e| format!("op '{}': {e}", template.name))?,
                ),
                None => None,
            };

            // `rows_at` — a JSON pointer (RFC 6901) to the array of
            // rows in the response: `/results/bindings` for SPARQL
            // results, `/rows` for an endpoint that wraps them. The
            // op's result is then that array, so `min_rows` counts rows
            // and `field:` reads the first one.
            let rows_at = match template.op.get("rows_at") {
                None => None,
                Some(serde_json::Value::String(p)) if p.is_empty() || p.starts_with('/') => {
                    Some(p.clone())
                }
                Some(other) => {
                    return Err(format!(
                        "op '{}': rows_at {other} is not a JSON pointer; write one that \
                         starts with `/`, such as `/results/bindings`",
                        template.name
                    ));
                }
            };

            // `auth: none` sends this op without the adapter's Basic
            // credentials (an unauthenticated probe); `basic` (the
            // default) sends them when the adapter has them.
            let basic_auth = match template.op.get("auth").and_then(|v| v.as_str()) {
                None | Some("basic") => self.config.basic_auth.clone(),
                Some("none") => None,
                Some(other) => {
                    return Err(format!(
                        "op '{}': auth '{other}' is neither `basic` nor `none`",
                        template.name
                    ));
                }
            };

            Ok(Box::new(HttpDispenser {
                client,
                basic_auth,
                base_url: self.base_url.clone(),
                method,
                content_type,
                uri_template,
                body_template,
                headers_template,
                per_op_timeout_ms,
                on_timeout_accept,
                expect_body,
                ok_status,
                rows_at,
            }) as Box<dyn OpDispenser>)
        })
    }
}

/// Op dispenser for the HTTP adapter. Pre-analyzes method and content type
/// at init time; resolves URI and body from wires per-cycle.
struct HttpDispenser {
    client: reqwest::Client,
    /// Credentials for this op, `None` for `auth: none` or an adapter
    /// without them.
    basic_auth: Option<BasicAuth>,
    base_url: Option<String>,
    method: String,
    content_type: String,
    /// Cycle-time templates rendered through `substitute_via_wires`.
    /// `uri` is mandatory; `body` and `headers` are optional.
    uri_template: Option<String>,
    body_template: Option<String>,
    headers_template: Option<String>,
    /// Optional per-op request timeout override. When set, the
    /// builder applies `.timeout(...)` on the request — bypassing
    /// the adapter's client-wide default. Use for long-running
    /// JMX/REST calls (e.g. Jolokia synchronous
    /// `forceKeyspaceCompaction`) that legitimately take many
    /// minutes.
    per_op_timeout_ms: Option<u64>,
    /// When `true`, a request-timeout firing translates to a
    /// successful empty-body `OpResult` instead of a
    /// `Timeout` op error. Pair with a short
    /// `per_op_timeout_ms` to express "fire and yield":
    /// submit the request, give the server a brief window to
    /// respond, but don't fail the phase if it doesn't —
    /// the server keeps working server-side regardless of
    /// whether the client is still listening.
    on_timeout_accept: bool,
    /// False when the workload declared `expect_body: false`.
    expect_body: bool,
    /// Op-declared success statuses (`ok_status:`); `None` means
    /// the 2xx default.
    ok_status: Option<OkStatusSpec>,
    /// `rows_at:` — a JSON pointer to the array of result rows in a
    /// successful response. `None`: the whole body is the result.
    rows_at: Option<String>,
}

/// The array `pointer` names in a successful response, as the op's
/// result. A body that is not JSON, a pointer that names nothing, and
/// a value that is not an array are errors: the op declared where its
/// rows are, and a response without them did not return rows.
fn select_rows(
    pointer: &str,
    parsed: Option<serde_json::Value>,
    body_text: &str,
) -> Result<serde_json::Value, ExecutionError> {
    let fail = |message: String| {
        ExecutionError::Op(AdapterError {
            error_name: "RowsAtMissing".into(),
            message,
            retryable: false,
        })
    };
    let snippet = || body_text.chars().take(200).collect::<String>();
    let Some(mut json) = parsed else {
        return Err(fail(format!(
            "rows_at '{pointer}': the response is not JSON: {}",
            snippet()
        )));
    };
    match json.pointer_mut(pointer).map(serde_json::Value::take) {
        Some(rows @ serde_json::Value::Array(_)) => Ok(rows),
        Some(other) => Err(fail(format!(
            "rows_at '{pointer}' names a {} in the response, not an array",
            json_kind(&other)
        ))),
        None => Err(fail(format!(
            "rows_at '{pointer}' names nothing in the response: {}",
            snippet()
        ))),
    }
}

fn json_kind(v: &serde_json::Value) -> &'static str {
    match v {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}

impl OpDispenser for HttpDispenser {
    fn execute<'a>(
        &'a self,
        _cycle: u64,
        ctx: &'a nmbrs_runtime::adapter::ExecCtx<'a>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<OpResult, ExecutionError>> + Send + 'a>,
    > {
        let wires = ctx.wires;
        Box::pin(async move {
            let uri_template = self.uri_template.as_deref().ok_or_else(|| {
                ExecutionError::Op(AdapterError {
                    error_name: "missing_field".into(),
                    message: "HTTP op requires a 'uri' or 'url' field".into(),
                    retryable: false,
                })
            })?;

            // SRD-68 Push 5: render each per-cycle template via the
            // generic wires API. Bind-point resolution failures are
            // returned as op errors so the error router decides.
            let uri =
                nmbrs_runtime::wires::substitute_via_wires(uri_template, wires).map_err(|e| {
                    ExecutionError::Op(AdapterError {
                        error_name: "BindError".into(),
                        message: format!("uri: {e}"),
                        retryable: false,
                    })
                })?;

            let full_url = if let Some(ref base) = self.base_url {
                if uri.starts_with("http://") || uri.starts_with("https://") {
                    uri.clone()
                } else {
                    format!("{}{}", base.trim_end_matches('/'), uri)
                }
            } else {
                uri.clone()
            };

            let body = match &self.body_template {
                Some(t) => Some(
                    nmbrs_runtime::wires::substitute_via_wires(t, wires).map_err(|e| {
                        ExecutionError::Op(AdapterError {
                            error_name: "BindError".into(),
                            message: format!("body: {e}"),
                            retryable: false,
                        })
                    })?,
                ),
                None => None,
            };

            // Parse additional headers from the rendered headers
            // field. Per-line `Name: Value` entries.
            let extra_headers: Vec<(String, String)> = match &self.headers_template {
                Some(t) => {
                    let rendered =
                        nmbrs_runtime::wires::substitute_via_wires(t, wires).map_err(|e| {
                            ExecutionError::Op(AdapterError {
                                error_name: "BindError".into(),
                                message: format!("headers: {e}"),
                                retryable: false,
                            })
                        })?;
                    rendered
                        .lines()
                        .filter_map(|line| {
                            let mut parts = line.splitn(2, ':');
                            let name = parts.next()?.trim().to_string();
                            let value = parts.next()?.trim().to_string();
                            Some((name, value))
                        })
                        .collect()
                }
                None => Vec::new(),
            };

            let mut builder = match self.method.as_str() {
                "GET" => self.client.get(&full_url),
                "POST" => self.client.post(&full_url),
                "PUT" => self.client.put(&full_url),
                "DELETE" => self.client.delete(&full_url),
                "PATCH" => self.client.patch(&full_url),
                "HEAD" => self.client.head(&full_url),
                other => {
                    return Err(ExecutionError::Op(AdapterError {
                        error_name: "InvalidMethod".into(),
                        message: format!("unsupported HTTP method: {other}"),
                        retryable: false,
                    }));
                }
            };

            builder = builder.header("Content-Type", &self.content_type);
            if let Some(a) = &self.basic_auth {
                builder = builder.basic_auth(&a.username, Some(&a.password));
            }

            for (name, value) in &extra_headers {
                builder = builder.header(name.as_str(), value.as_str());
            }

            // Per-op timeout override. When unset, reqwest falls
            // back to the adapter's client-wide default
            // (`timeout=` in workload params, 30s otherwise).
            if let Some(ms) = self.per_op_timeout_ms {
                builder = builder.timeout(std::time::Duration::from_millis(ms));
            }

            if let Some(body_str) = body {
                builder = builder.body(body_str);
            }

            let request_start = std::time::Instant::now();
            let response = match builder.send().await {
                Ok(r) => r,
                Err(e) => {
                    // `on_timeout: accept` converts ONLY the
                    // client-side request-timeout firing into a
                    // benign empty-body success. Every other error
                    // path (connection refused, request build
                    // failure, body read failure) still surfaces
                    // — the modifier is narrowly scoped to the
                    // "fire and yield" pattern where the
                    // expectation is that the request reached the
                    // server but the server is doing long work
                    // synchronously, and the polling layer is the
                    // canonical waiter / observer.
                    if e.is_timeout() && self.on_timeout_accept {
                        // Diagnostic: this branch is the ONLY way
                        // the HTTP adapter returns `body: None`.
                        // Value predicates downstream go vacuous
                        // rather than failing, so without this log
                        // an accepted timeout would be entirely
                        // silent — and "the call timed out but the
                        // server is still working" is exactly the
                        // state an operator needs to see. Surfacing
                        // the accept here makes the chain obvious
                        // in session.log without changing the
                        // success-shape semantics.
                        let elapsed_ms = request_start.elapsed().as_millis();
                        let configured_ms = self
                            .per_op_timeout_ms
                            .map(|n| n.to_string())
                            .unwrap_or_else(|| "client-default".to_string());
                        nmbrs_runtime::observer::log(
                            // An op that declared `expect_body: false` has said a
                            // body-less success is its normal outcome, so this is
                            // not news - Debug, not Warn. Without that declaration
                            // it stays a warning: a silently swallowed timeout IS
                            // worth seeing.
                            if self.expect_body {
                                nmbrs_runtime::observer::LogLevel::Warn
                            } else {
                                nmbrs_runtime::observer::LogLevel::Debug
                            },
                            &format!(
                                "http: `on_timeout: accept` swallowed a \
                                 request timeout after {elapsed_ms}ms \
                                 (configured per_op_timeout_ms={configured_ms}) \
                                 → returning Ok(body=None). \
                                 URL={full_url}. \
                                 Value predicates in a downstream `verify:` \
                                 go vacuous (nothing to read); `is: not_null` \
                                 or `min_rows:` still fail, which is how to \
                                 demand a body here."
                            ),
                        );
                        return Ok(OpResult {
                            body: None,
                            skipped: false,
                        });
                    }
                    let retryable = is_transient_failure(&e);
                    let scope = if e.is_connect() {
                        ExecutionError::Adapter
                    } else {
                        ExecutionError::Op
                    };
                    return Err(scope(AdapterError {
                        error_name: classify_reqwest_error(&e),
                        message: format_error_chain(&e),
                        retryable,
                    }));
                }
            };

            let status = response.status().as_u16() as i32;
            let success = match &self.ok_status {
                Some(spec) => spec.accepts(response.status().as_u16()),
                None => response.status().is_success(),
            };
            // Capture content-type before consuming the response
            // body so we can pick the right `ResultBody` shape.
            // `application/json` (or any `…/json` subtype like
            // `application/vnd.api+json`) parses into a `JsonBody`
            // — verify-blocks can then address nested fields
            // (`field: status, eq: "200"`) instead of substring
            // matching on the raw text.
            let content_type_says_json = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(|ct| ct.contains("json"))
                .unwrap_or(false);
            let body_text = response.text().await.map_err(|e| {
                ExecutionError::Op(AdapterError {
                    error_name: "BodyReadError".into(),
                    message: format!("failed to read response body: {e}"),
                    retryable: false,
                })
            })?;

            if success {
                // Promote to `JsonBody` whenever the body parses
                // as JSON — not just when the server bothered to
                // set the right Content-Type. Jolokia 1.x and
                // various JMX bridges return JSON with a
                // `text/plain` (or missing) content type;
                // requiring the header would make verify blocks
                // unable to address nested fields (`field:
                // status, eq: "200"` → `<not-json>` even though
                // the body literally is JSON).
                //
                // Gate the parse attempt on a cheap prefix check
                // (`{` / `[` after whitespace) so we don't
                // serde_json::from_str scan arbitrary text
                // bodies that happen to start with a digit or a
                // quoted string. That keeps "parse a scalar like
                // "42" into a JSON number" — a real risk for
                // plain-text endpoints — from happening.
                let looks_like_json = body_text.trim_start().starts_with(['{', '[']);
                let parsed_json = if content_type_says_json || looks_like_json {
                    serde_json::from_str::<serde_json::Value>(&body_text).ok()
                } else {
                    None
                };
                let body: Box<dyn ResultBody> = match (&self.rows_at, parsed_json) {
                    (Some(pointer), parsed) => {
                        Box::new(JsonBody(select_rows(pointer, parsed, &body_text)?))
                    }
                    (None, Some(v)) => Box::new(JsonBody(v)),
                    (None, None) => Box::new(TextBody(body_text)),
                };
                Ok(OpResult {
                    body: Some(body),
                    skipped: false,
                })
            } else {
                Err(ExecutionError::Op(AdapterError {
                    error_name: format!("HttpStatus{}", status),
                    message: format!("HTTP {} {}: {}", status, full_url, body_text),
                    retryable: (500..600).contains(&status),
                }))
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nmbrs_workload::model::ParsedOp;

    #[test]
    fn default_config() {
        let config = HttpConfig::default();
        assert_eq!(config.timeout_ms, 30_000);
        assert!(config.follow_redirects);
        assert!(config.base_url.is_none());
    }

    #[test]
    fn adapter_creates() {
        let _adapter = HttpAdapter::new();
    }

    fn params(pairs: &[(&str, &str)]) -> std::collections::HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// `timeout` is whole milliseconds or a duration with a unit; any
    /// other value fails the run instead of quietly becoming 30s.
    #[test]
    fn timeout_param_parses_or_fails() {
        let ms =
            |v: &str| HttpConfig::from_params(&params(&[("timeout", v)])).map(|c| c.timeout_ms);
        assert_eq!(ms("5000"), Ok(5000));
        assert_eq!(ms("5s"), Ok(5000));
        assert_eq!(ms("250ms"), Ok(250));
        for bad in ["soon", "-5", "1.5", ""] {
            let err = ms(bad).expect_err(bad);
            assert!(err.contains("timeout"), "{bad}: {err}");
        }
        assert_eq!(
            HttpConfig::from_params(&params(&[])).map(|c| c.timeout_ms),
            Ok(30_000)
        );
    }

    /// `rows_at` makes the named array the result, so `min_rows`
    /// counts rows; a response without that array is an error.
    #[test]
    fn rows_at_selects_the_row_array_or_fails() {
        let sparql = serde_json::json!({
            "head": {"vars": ["p"]},
            "results": {"bindings": [{"p": {"value": "a"}}, {"p": {"value": "b"}}]}
        });
        let rows = select_rows("/results/bindings", Some(sparql.clone()), "").unwrap();
        assert_eq!(JsonBody(rows).element_count(), 2);

        let name = |r: Result<serde_json::Value, ExecutionError>| match r {
            Err(ExecutionError::Op(e)) => (e.error_name, e.message),
            other => panic!("expected an op error, got {other:?}"),
        };
        let (n, m) = name(select_rows("/rows", Some(sparql.clone()), "{}"));
        assert_eq!(n, "RowsAtMissing");
        assert!(m.contains("names nothing"), "{m}");
        let (_, m) = name(select_rows("/head", Some(sparql), ""));
        assert!(m.contains("object"), "{m}");
        let (_, m) = name(select_rows("/rows", None, "plain text"));
        assert!(m.contains("not JSON"), "{m}");
    }

    #[tokio::test]
    async fn rows_at_must_be_a_json_pointer() {
        let adapter = HttpAdapter::new();
        let mut op = http_op("GET", "http://127.0.0.1:1/", None, None);
        op.op.insert(
            "rows_at".into(),
            serde_json::Value::String("results.bindings".into()),
        );
        let err = adapter
            .map_op(&op, test_kernel())
            .await
            .err()
            .expect("refused");
        assert!(err.contains("JSON pointer"), "{err}");
    }

    /// An op-level timeout that does not parse is a `map_op` error.
    #[tokio::test]
    async fn bad_op_timeouts_fail_map_op() {
        let adapter = HttpAdapter::new();
        let mut op = http_op("GET", "http://127.0.0.1:1/", Some("quick"), None);
        let err = adapter
            .map_op(&op, test_kernel())
            .await
            .err()
            .expect("request_timeout_ms 'quick' must fail");
        assert!(err.contains("request_timeout_ms"), "{err}");

        op.op.remove("request_timeout_ms");
        op.op.insert(
            "connect_timeout".into(),
            serde_json::Value::String("fast".into()),
        );
        let err = adapter
            .map_op(&op, test_kernel())
            .await
            .err()
            .expect("connect_timeout 'fast' must fail");
        assert!(err.contains("connect_timeout"), "{err}");

        op.op.insert("connect_timeout".into(), serde_json::json!(2));
        assert!(adapter.map_op(&op, test_kernel()).await.is_ok());
    }

    /// Spin up a TCP listener that accepts a single connection
    /// and then sleeps forever — the canonical "server is busy
    /// doing the long thing, won't answer" shape that
    /// `on_timeout: accept` exists to handle. Returns the
    /// listener's bound port; the caller addresses
    /// `http://127.0.0.1:<port>/`.
    async fn spawn_stalling_listener() -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind 127.0.0.1:0");
        let port = listener.local_addr().expect("local_addr").port();
        tokio::spawn(async move {
            // Accept connections in a loop so a test that
            // retries doesn't deadlock on the second attempt.
            // Each accepted socket is just held — never read,
            // never written — until the test process tears it
            // down.
            while let Ok((sock, _)) = listener.accept().await {
                // Stash the socket on the task heap so the OS
                // doesn't drop the connection and let the client
                // see EOF instead of a timeout.
                tokio::spawn(async move {
                    let _hold = sock;
                    std::future::pending::<()>().await;
                });
            }
        });
        port
    }

    /// A server that answers every request with the Authorization
    /// header it received (or `-`) as a JSON string body.
    async fn spawn_auth_echo() -> u16 {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind 127.0.0.1:0");
        let port = listener.local_addr().expect("local_addr").port();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = sock.read(&mut buf).await.expect("read request");
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let auth = req
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .starts_with("authorization:")
                                .then(|| l["authorization:".len()..].trim().to_string())
                        })
                        .unwrap_or_else(|| "-".into());
                    let body = serde_json::to_string(&auth).expect("json string");
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    sock.write_all(resp.as_bytes())
                        .await
                        .expect("write response");
                });
            }
        });
        port
    }

    async fn run_once(adapter: &HttpAdapter, template: &ParsedOp) -> serde_json::Value {
        let dispenser = adapter
            .map_op(template, test_kernel())
            .await
            .expect("map_op");
        let mut k =
            polydat::dsl::compile_interpreter("input cycle: u64\n", &Default::default()).unwrap();
        let cw = nmbrs_runtime::wires::CycleWires::new(&mut k);
        let pulls = nmbrs_runtime::fixture::ResolvedPulls::empty();
        let empty = nmbrs_runtime::adapter::ResolvedFields::new(Vec::new(), Vec::new());
        let ctx = nmbrs_runtime::adapter::ExecCtx::with_wires(&empty, &pulls, &cw);
        let r = dispenser.execute(0, &ctx).await.expect("request succeeds");
        r.body.expect("a body").to_json()
    }

    #[test]
    fn basic_auth_params() {
        let dir = std::env::temp_dir().join(format!("nmbrs-http-auth-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let pw = dir.join("pw");
        std::fs::write(&pw, "s3cret\n").expect("write pw");
        let cfg = HttpConfig::from_params(&params(&[
            ("username", "admin"),
            ("password_file", pw.to_str().unwrap()),
        ]))
        .expect("username + password_file");
        let a = cfg.basic_auth.expect("credentials");
        assert_eq!(
            (a.username.as_str(), a.password.as_str()),
            ("admin", "s3cret")
        );
        assert!(
            !format!("{a:?}").contains("s3cret"),
            "Debug must not print the password"
        );
        let err = HttpConfig::from_params(&params(&[("password", "x")]))
            .err()
            .expect("password without username is refused");
        assert!(err.contains("username"), "{err}");
        assert!(
            HttpConfig::from_params(&params(&[]))
                .unwrap()
                .basic_auth
                .is_none()
        );
        std::fs::remove_dir_all(&dir).expect("clean up");
    }

    #[tokio::test]
    async fn basic_auth_is_sent_unless_the_op_says_none() {
        let port = spawn_auth_echo().await;
        let cfg = HttpConfig {
            basic_auth: Some(BasicAuth {
                username: "admin".into(),
                password: "pw".into(),
            }),
            ..Default::default()
        };
        let adapter = HttpAdapter::with_config(cfg);
        let url = format!("http://127.0.0.1:{port}/");
        let with = run_once(&adapter, &http_op("GET", &url, None, None)).await;
        // base64("admin:pw")
        assert_eq!(with, serde_json::json!("Basic YWRtaW46cHc="));
        let mut anon = http_op("GET", &url, None, None);
        anon.op.insert("auth".into(), serde_json::json!("none"));
        assert_eq!(run_once(&adapter, &anon).await, serde_json::json!("-"));
        let mut bad = http_op("GET", &url, None, None);
        bad.op.insert("auth".into(), serde_json::json!("bearer"));
        assert!(adapter.map_op(&bad, test_kernel()).await.is_err());
    }

    #[test]
    fn auth_key_separates_credentials_without_holding_them() {
        let a = BasicAuth {
            username: "u".into(),
            password: "p1".into(),
        };
        let b = BasicAuth {
            username: "u".into(),
            password: "p2".into(),
        };
        assert_ne!(auth_key(Some(&a)), auth_key(Some(&b)));
        assert!(!auth_key(Some(&a)).contains("p1"));
        assert_eq!(auth_key(None), "");
    }

    fn test_kernel() -> std::sync::Arc<dyn nmbrs_runtime::adapter::Kernel> {
        std::sync::Arc::new(
            polydat::dsl::compile_interpreter("input cycle: u64\n", &Default::default()).unwrap(),
        )
    }

    /// Build an HTTP op-template programmatically. Bypasses
    /// the full workload parser to keep the test focused on
    /// the adapter's per-op behaviour.
    fn http_op(
        method: &str,
        uri: &str,
        request_timeout_ms: Option<&str>,
        on_timeout: Option<&str>,
    ) -> ParsedOp {
        let mut template = ParsedOp::simple("test", "");
        template.op.remove("stmt");
        template
            .op
            .insert("method".into(), serde_json::Value::String(method.into()));
        template
            .op
            .insert("uri".into(), serde_json::Value::String(uri.into()));
        if let Some(ms) = request_timeout_ms {
            template.op.insert(
                "request_timeout_ms".into(),
                serde_json::Value::String(ms.into()),
            );
        }
        if let Some(v) = on_timeout {
            template
                .op
                .insert("on_timeout".into(), serde_json::Value::String(v.into()));
        }
        template
    }

    /// With `on_timeout: accept`, a request-timeout firing
    /// converts to a successful empty-body `OpResult`. The
    /// canonical use case is Cassandra's synchronous
    /// `forceKeyspaceCompaction` (server keeps working
    /// regardless of whether the client is still listening);
    /// here we stand up a TcpListener that accepts the
    /// connection but never answers, which produces the same
    /// client-side reqwest error.
    #[tokio::test]
    async fn on_timeout_accept_swallows_request_timeout() {
        let port = spawn_stalling_listener().await;
        let adapter = HttpAdapter::new();
        let template = http_op(
            "GET",
            &format!("http://127.0.0.1:{port}/"),
            Some("100"),    // 100ms request timeout
            Some("accept"), // swallow client-side timeout
        );
        let dispenser = adapter
            .map_op(&template, test_kernel())
            .await
            .expect("map_op");

        let mut k =
            polydat::dsl::compile_interpreter("input cycle: u64\n", &Default::default()).unwrap();
        let cw = nmbrs_runtime::wires::CycleWires::new(&mut k);
        let pulls = nmbrs_runtime::fixture::ResolvedPulls::empty();
        let empty = nmbrs_runtime::adapter::ResolvedFields::new(Vec::new(), Vec::new());
        let ctx = nmbrs_runtime::adapter::ExecCtx::with_wires(&empty, &pulls, &cw);

        let result = dispenser
            .execute(0, &ctx)
            .await
            .expect("on_timeout: accept should map Timeout → Ok(empty)");
        assert!(
            result.body.is_none(),
            "expected empty-body OpResult after accepted timeout"
        );
        assert!(
            !result.skipped,
            "accepted-timeout is a real (not skipped) op result"
        );
    }

    /// Without `on_timeout: accept`, the same stalling-listener
    /// scenario produces a `Timeout` op error. Pins the
    /// negative case so the accept-branch can't accidentally
    /// regress to swallowing every error category.
    #[tokio::test]
    async fn timeout_without_accept_still_errors() {
        let port = spawn_stalling_listener().await;
        let adapter = HttpAdapter::new();
        let template = http_op(
            "GET",
            &format!("http://127.0.0.1:{port}/"),
            Some("100"),
            None,
        );
        let dispenser = adapter
            .map_op(&template, test_kernel())
            .await
            .expect("map_op");

        let mut k =
            polydat::dsl::compile_interpreter("input cycle: u64\n", &Default::default()).unwrap();
        let cw = nmbrs_runtime::wires::CycleWires::new(&mut k);
        let pulls = nmbrs_runtime::fixture::ResolvedPulls::empty();
        let empty = nmbrs_runtime::adapter::ResolvedFields::new(Vec::new(), Vec::new());
        let ctx = nmbrs_runtime::adapter::ExecCtx::with_wires(&empty, &pulls, &cw);

        let err = dispenser
            .execute(0, &ctx)
            .await
            .expect_err("default behaviour: client-side timeout → op error");
        match err {
            ExecutionError::Op(ad) => assert_eq!(
                ad.error_name, "Timeout",
                "expected error_name='Timeout', got: {ad:?}"
            ),
            other => panic!("expected ExecutionError::Op(Timeout), got {other:?}"),
        }
    }

    /// Happy-path regression test: when the server returns a
    /// well-formed JSON body, the adapter's `OpResult.body` is
    /// `Some(JsonBody(...))` — not `None`. This pins the
    /// invariant that the HTTP adapter never returns
    /// `body: None` for a successful request (the only None
    /// path is the timeout-accept branch tested elsewhere). A
    /// regression here would surface as
    /// `<no body returned by op>` in validation diagnostics
    /// even though the server replied normally.
    #[tokio::test]
    async fn successful_json_response_populates_body() {
        // Spin up a one-shot HTTP server that replies with a
        // Jolokia-shaped JSON body.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind 127.0.0.1:0");
        let port = listener.local_addr().expect("local_addr").port();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    let body = r#"{"status":200,"value":null,"request":{"type":"exec"}}"#;
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body,
                    );
                    let _ = sock.write_all(response.as_bytes()).await;
                });
            }
        });

        let adapter = HttpAdapter::new();
        let template = http_op(
            "POST",
            &format!("http://127.0.0.1:{port}/jolokia/"),
            None, // no per-op timeout
            None, // no on_timeout
        );
        let dispenser = adapter
            .map_op(&template, test_kernel())
            .await
            .expect("map_op");

        let mut k =
            polydat::dsl::compile_interpreter("input cycle: u64\n", &Default::default()).unwrap();
        let cw = nmbrs_runtime::wires::CycleWires::new(&mut k);
        let pulls = nmbrs_runtime::fixture::ResolvedPulls::empty();
        let empty = nmbrs_runtime::adapter::ResolvedFields::new(Vec::new(), Vec::new());
        let ctx = nmbrs_runtime::adapter::ExecCtx::with_wires(&empty, &pulls, &cw);

        let result = dispenser
            .execute(0, &ctx)
            .await
            .expect("successful HTTP request should return Ok");
        let body = result.body.as_ref().expect(
            "successful response with body must populate result.body — \
                     no body indicates an adapter regression (the only legit \
                     body=None path is timeout-accept, which this test doesn't \
                     exercise)",
        );
        let json = body.to_json();
        assert_eq!(
            json.get("status").and_then(|v| v.as_u64()),
            Some(200),
            "body should preserve the server's `status` field; got: {json}"
        );
    }
}

// =========================================================================
// Adapter Registration (inventory-based, link-time)
// =========================================================================

inventory::submit! {
    nmbrs_runtime::adapter::AdapterRegistration {
        name: "http",
        known_params: || &["base_url", "host", "timeout", "username", "password", "password_file"],
        secret_params: || &["password"],
        display_preference: |_params| nmbrs_runtime::adapter::DisplayPreference::Auto,
        supported_controls: || &[],
        create: |params| Box::pin(async move {
            Ok(std::sync::Arc::new(HttpAdapter::with_config(HttpConfig::from_params(&params)?))
                as std::sync::Arc<dyn nmbrs_runtime::adapter::DriverAdapter>)
        }),
    }
}

// SRD-35 Push C: HTTP adapter declares itself
// pool-shareable. The reqwest `Client` is documented
// thread-safe and pools connections internally; sharing
// one `HttpAdapter` across all phases that target the
// same `(base_url, timeout)` combination eliminates the
// per-phase TLS handshake / connection-establish storm.
//
// `base_url` and `timeout` are instance-shaping (the same
// reqwest client serves every request that uses them);
// per-call URL paths and method overrides come in via the
// op-template layer and don't affect the resource key.
inventory::submit! {
    nmbrs_runtime::adapter::SharedDriverRegistration {
        adapter: "http",
        driver: nmbrs_runtime::adapter::DEFAULT_DRIVER_NAME,
        share_capability: nmbrs_runtime::resource_pool::ShareCapability::Shared,
        resource_key: |params| {
            let cfg = HttpConfig::from_params(params)?;
            Ok(nmbrs_runtime::resource_pool::ResourceKey::new("http")
                .with("base_url", cfg.base_url.unwrap_or_default())
                .with("timeout_ms", cfg.timeout_ms.to_string())
                .with("auth", auth_key(cfg.basic_auth.as_ref())))
        },
    }
}
