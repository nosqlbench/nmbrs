// SPDX-License-Identifier: Apache-2.0

//! Connection configuration for the `pg` adapter, read from run params.

use std::collections::HashMap;

/// The params the adapter accepts (CLI validation, `describe adapter=pg`).
pub const KNOWN_PARAMS: &[&str] = &[
    "host",
    "port",
    "dbname",
    "username",
    "password",
    "password_file",
    "connections",
    "connect_timeout",
    "request_timeout",
    "application_name",
    "sslmode",
    "results_file",
    "copy_protocol",
];

/// The params among [`KNOWN_PARAMS`] whose values are secrets (SRD-122).
pub const SECRET_PARAMS: &[&str] = &["password"];

/// How `copy:` ops send `COPY … FROM STDIN` (SRD-124 §3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyProtocol {
    /// A simple `Query`, as `psql` sends it, on connections of its own.
    Simple,
    /// The extended protocol (`Parse`/`Bind`/`Execute`), on the pool's
    /// connections, as the `tokio-postgres` client sends it.
    Extended,
}

/// Pool size when neither `connections` nor a numeric `concurrency` is given.
const DEFAULT_CONNECTIONS: usize = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgConfig {
    pub host: String,
    pub port: u16,
    pub dbname: String,
    pub username: String,
    pub password: Option<String>,
    /// Connections in the pool: one per concurrently executing op.
    pub connections: usize,
    pub connect_timeout_ms: u64,
    /// Per-statement client-side budget; `None` waits as long as the server.
    pub request_timeout_ms: Option<u64>,
    pub application_name: String,
    /// Where every executed op's outcome is appended as one JSON line, when set.
    pub results_file: Option<String>,
    pub copy_protocol: CopyProtocol,
}

impl PgConfig {
    /// Read the configuration from run params.
    ///
    /// | Param | Default | Notes |
    /// |---|---|---|
    /// | `host` | `localhost` | one host |
    /// | `port` | `5432` | |
    /// | `dbname` | `postgres` | |
    /// | `username` | `postgres` | |
    /// | `password` / `password_file` | none | at most one of the two |
    /// | `connections` | `concurrency`, else 1 | pool size |
    /// | `connect_timeout` | `10s` | timeval |
    /// | `request_timeout` | none | timeval; a statement past it fails the op as `Timeout` |
    /// | `application_name` | `nmbrs` | |
    /// | `sslmode` | `disable` | only `disable`: the adapter speaks plain TCP |
    /// | `results_file` | none | JSON-lines outcome record, see the crate docs |
    /// | `copy_protocol` | `simple` | `simple` or `extended`: how `copy:` ops send `COPY` |
    pub fn from_params(params: &HashMap<String, String>) -> Result<Self, String> {
        let given = |name: &str| {
            params
                .get(name)
                .map(String::as_str)
                .filter(|v| !v.is_empty())
        };
        let host = given("host").unwrap_or("localhost").to_string();
        if host.contains(',') {
            return Err(format!(
                "pg: `host` names one server; got the list '{host}'. Run one activity per server"
            ));
        }
        let port = match given("port") {
            Some(v) => v
                .parse::<u16>()
                .map_err(|_| format!("pg: invalid port '{v}': expected 1-65535"))?,
            None => 5432,
        };
        if port == 0 {
            return Err("pg: invalid port '0': expected 1-65535".into());
        }
        let password = nmbrs_runtime::secret_params::password_from_params("pg", params)?;
        let connections = match (given("connections"), given("concurrency")) {
            (Some(v), _) => parse_connections(v, "connections")?,
            // A phase concurrency written as a template (`{concurrency}`) is
            // resolved per phase, after the adapter exists; only a plain
            // number sizes the pool.
            (None, Some(v)) => v
                .parse::<usize>()
                .ok()
                .filter(|n| *n > 0)
                .unwrap_or(DEFAULT_CONNECTIONS),
            (None, None) => DEFAULT_CONNECTIONS,
        };
        let connect_timeout_ms = match given("connect_timeout") {
            Some(v) => nmbrs_runtime::timeval::parse_time_ms(v)
                .map_err(|e| format!("pg: invalid connect_timeout '{v}': {e}"))?,
            None => 10_000,
        };
        let request_timeout_ms = match given("request_timeout") {
            Some(v) => Some(
                nmbrs_runtime::timeval::parse_time_ms(v)
                    .map_err(|e| format!("pg: invalid request_timeout '{v}': {e}"))?,
            ),
            None => None,
        };
        match given("sslmode") {
            None | Some("disable") => {}
            Some(other) => {
                return Err(format!(
                    "pg: sslmode '{other}' is not supported; the adapter connects without TLS \
                     (sslmode=disable)"
                ));
            }
        }
        let copy_protocol = match given("copy_protocol") {
            None | Some("simple") => CopyProtocol::Simple,
            Some("extended") => CopyProtocol::Extended,
            Some(other) => {
                return Err(format!(
                    "pg: invalid copy_protocol '{other}': expected simple or extended"
                ));
            }
        };
        Ok(Self {
            host,
            port,
            dbname: given("dbname").unwrap_or("postgres").to_string(),
            username: given("username").unwrap_or("postgres").to_string(),
            password,
            connections,
            connect_timeout_ms,
            request_timeout_ms,
            application_name: given("application_name").unwrap_or("nmbrs").to_string(),
            results_file: given("results_file").map(str::to_string),
            copy_protocol,
        })
    }

    /// The driver configuration for one connection.
    pub fn driver_config(&self) -> tokio_postgres::Config {
        let mut cfg = tokio_postgres::Config::new();
        cfg.host(&self.host)
            .port(self.port)
            .dbname(&self.dbname)
            .user(&self.username)
            .application_name(&self.application_name)
            .connect_timeout(std::time::Duration::from_millis(self.connect_timeout_ms));
        if let Some(password) = &self.password {
            cfg.password(password);
        }
        cfg
    }

    /// The SRD-35 resource key: the params that shape one pool.
    pub fn resource_key(&self) -> nmbrs_runtime::resource_pool::ResourceKey {
        nmbrs_runtime::resource_pool::ResourceKey::new("pg")
            .with("host", self.host.clone())
            .with("port", self.port.to_string())
            .with("dbname", self.dbname.clone())
            .with("username", self.username.clone())
            .with("connections", self.connections.to_string())
            .with(
                "results_file",
                self.results_file.clone().unwrap_or_default(),
            )
            .with("copy_protocol", format!("{:?}", self.copy_protocol))
    }
}

fn parse_connections(v: &str, name: &str) -> Result<usize, String> {
    match v.parse::<usize>() {
        Ok(n) if n > 0 => Ok(n),
        _ => Err(format!(
            "pg: invalid {name} '{v}': expected a positive integer"
        )),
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
    fn defaults_name_a_local_server() {
        let cfg = PgConfig::from_params(&params(&[])).unwrap();
        assert_eq!(cfg.host, "localhost");
        assert_eq!(cfg.port, 5432);
        assert_eq!(cfg.dbname, "postgres");
        assert_eq!(cfg.connections, 1);
        assert_eq!(cfg.request_timeout_ms, None);
        assert_eq!(cfg.copy_protocol, CopyProtocol::Simple);
        let cfg = PgConfig::from_params(&params(&[("copy_protocol", "extended")])).unwrap();
        assert_eq!(cfg.copy_protocol, CopyProtocol::Extended);
    }

    #[test]
    fn a_numeric_concurrency_sizes_the_pool_and_connections_wins() {
        let cfg = PgConfig::from_params(&params(&[("concurrency", "8")])).unwrap();
        assert_eq!(cfg.connections, 8);
        let cfg =
            PgConfig::from_params(&params(&[("concurrency", "8"), ("connections", "3")])).unwrap();
        assert_eq!(cfg.connections, 3);
        let cfg = PgConfig::from_params(&params(&[("concurrency", "{concurrency}")])).unwrap();
        assert_eq!(cfg.connections, 1);
    }

    #[test]
    fn bad_values_are_refused_by_name() {
        for (k, v, needle) in [
            ("port", "x", "port"),
            ("port", "0", "port"),
            ("connections", "0", "connections"),
            ("sslmode", "require", "sslmode"),
            ("host", "a,b", "host"),
            ("request_timeout", "soon", "request_timeout"),
            ("copy_protocol", "binary", "copy_protocol"),
        ] {
            let err = PgConfig::from_params(&params(&[(k, v)])).unwrap_err();
            assert!(err.contains(needle), "{k}={v}: {err}");
        }
    }

    #[test]
    fn password_and_password_file_are_exclusive() {
        let err = PgConfig::from_params(&params(&[("password", "a"), ("password_file", "/x")]))
            .unwrap_err();
        assert!(err.contains("both given"), "{err}");
    }

    #[test]
    fn a_password_file_loses_one_line_ending() {
        let dir = std::env::temp_dir().join(format!("nmbrs-pg-pw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pw");
        std::fs::write(&path, "s3cret\n").unwrap();
        let cfg =
            PgConfig::from_params(&params(&[("password_file", path.to_str().unwrap())])).unwrap();
        assert_eq!(cfg.password.as_deref(), Some("s3cret"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
