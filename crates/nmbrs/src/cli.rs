// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Utility functions shared across subcommands.
//!
//! Shell completion is owned by [`crate::completion`] — driven by the
//! [`crate::cli_spec`] command tree — so `nmbrs run workload=<TAB>`,
//! `scenario=<TAB>`, `adapter=<TAB>`, etc. all expand identically
//! regardless of which adapter features are linked. `main.rs` wires
//! it up; nothing in this file duplicates that logic.

/// Resolve a potential workload path, trying extensions if needed.
///
/// Returns `Some(path)` if a workload file exists, `None` otherwise.
pub fn resolve_workload_path(name: &str) -> Option<String> {
    if name.ends_with(".yaml") || name.ends_with(".yml") {
        if std::path::Path::new(name).exists() {
            return Some(name.to_string());
        }
        return None;
    }

    for ext in &[".yaml", ".yml"] {
        let path = format!("{name}{ext}");
        if std::path::Path::new(&path).exists() {
            return Some(path);
        }
    }

    for ext in &["", ".yaml", ".yml"] {
        let path = format!("workloads/{name}{ext}");
        if std::path::Path::new(&path).exists() {
            return Some(path);
        }
    }

    // Examples are always probed too — handy for ad-hoc
    // explorations where the user just types the example name
    // (e.g. `nmbrs report plot --name X workload=feature_showcase`).
    for ext in &["", ".yaml", ".yml"] {
        let path = format!("examples/workloads/{name}{ext}");
        if std::path::Path::new(&path).exists() {
            return Some(path);
        }
    }

    None
}

/// Parse a bind address flexibly: bare IP, host:port, or full URL.
pub fn parse_bind_address(raw: &str, port_override: Option<&str>) -> (String, u16) {
    let default_port = 8080u16;

    let without_scheme = raw
        .strip_prefix("http://")
        .or_else(|| raw.strip_prefix("https://"))
        .unwrap_or(raw);

    let host_port = without_scheme.split('/').next().unwrap_or(without_scheme);

    let (host, embedded_port) = if let Some(colon_pos) = host_port.rfind(':') {
        let maybe_port = &host_port[colon_pos + 1..];
        if let Ok(p) = maybe_port.parse::<u16>() {
            (host_port[..colon_pos].to_string(), Some(p))
        } else {
            (host_port.to_string(), None)
        }
    } else {
        (host_port.to_string(), None)
    };

    let port = port_override
        .and_then(|s| s.parse::<u16>().ok())
        .or(embedded_port)
        .unwrap_or(default_port);

    let host = if host.is_empty() {
        "127.0.0.1".to_string()
    } else {
        host
    };
    (host, port)
}
