// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Labels and series as the store holds them: the label spec, an
//! instance's labels, the matcher clause, and the newest execution's
//! series of each instance.

use super::*;

/// Parse the `key="value",key="value"` spec encoding back
/// into a label list. Inverse of the writer's spec
/// formatter. Tolerant of trailing whitespace / empty input.
pub fn parse_labels_spec(spec: &str) -> Vec<(String, String)> {
    let s = spec.trim();
    if s.is_empty() {
        return Vec::new();
    }
    // Manual tokenizer — quoted values may contain commas,
    // which serde_json would parse cleanly but we don't
    // want a JSON dep on this read path. Two-state walker.
    let mut out = Vec::new();
    let mut cur_key = String::new();
    let mut cur_val = String::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // Read key up to '='.
        while i < bytes.len() && bytes[i] != b'=' {
            cur_key.push(bytes[i] as char);
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        i += 1; // consume '='
        // Optional quote.
        let quoted = i < bytes.len() && bytes[i] == b'"';
        if quoted {
            i += 1;
        }
        while i < bytes.len() {
            if quoted {
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
            } else if bytes[i] == b',' {
                break;
            }
            cur_val.push(bytes[i] as char);
            i += 1;
        }
        out.push((cur_key.trim().to_string(), cur_val.clone()));
        cur_key.clear();
        cur_val.clear();
        // Skip optional ',' and any whitespace.
        while i < bytes.len() && (bytes[i] == b',' || bytes[i].is_ascii_whitespace()) {
            i += 1;
        }
    }
    out
}

/// Read every label pair for an instance into a sorted Vec.
/// Post-cutover the labels live denormalised on
/// `instance_label`, including `__name__`.
pub(super) fn materialize_instance_labels(
    conn: &Connection,
    instance_id: i64,
) -> Result<Vec<(String, String)>, DataSourceError> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT key, value FROM instance_label \
         WHERE instance_id = ?1 \
         ORDER BY key",
        )
        .map_err(|e| DataSourceError::new(format!("prepare label set: {e}")))?;
    let rows = stmt
        .query_map([instance_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(|e| DataSourceError::new(format!("query label set: {e}")))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| DataSourceError::new(format!("decode label entry: {e}")))?);
    }
    Ok(out)
}

/// Build the SQL fragment that narrows by label matchers.
/// Returns `""` when there are no non-`__name__` matchers.
/// Otherwise produces one `AND` term for each matcher, each a
/// subquery that hits the `instance_label(key, value, instance_id)`
/// covering index.
///
/// A label an instance does not carry reads as the empty string
/// (SRD-40a §5.2), as [`Matcher::matches`] reads it: a matcher the
/// empty string satisfies also admits the instances with no row for
/// the label. So `tier=""` selects the series that lack `tier`, and
/// `tier!="1m"` keeps them.
///
/// `first_param` is the number of the statement's first label
/// parameter: each matcher binds its label and then its value, after
/// whatever the statement binds ahead of them.
pub(super) fn instance_label_filter_clause(
    matchers: &[&Matcher],
    first_param: usize,
) -> Result<String, DataSourceError> {
    if matchers.is_empty() {
        return Ok(String::new());
    }
    let mut parts: Vec<String> = Vec::with_capacity(matchers.len());
    for (i, m) in matchers.iter().enumerate() {
        let kparam = i * 2 + first_param;
        let vparam = kparam + 1;
        let cmp_clause = match m.op {
            MatcherOp::Eq => format!("il.key = ?{kparam} AND il.value = ?{vparam}"),
            MatcherOp::Ne => format!("il.key = ?{kparam} AND il.value != ?{vparam}"),
            MatcherOp::EqRegex => format!("il.key = ?{kparam} AND il.value REGEXP ?{vparam}"),
            MatcherOp::NeRegex => format!("il.key = ?{kparam} AND NOT (il.value REGEXP ?{vparam})"),
        };
        let carried =
            format!("mi.id IN (SELECT il.instance_id FROM instance_label il WHERE {cmp_clause})");
        // What the matcher says of an instance with no such label.
        parts.push(if m.matches(&[]) {
            format!(
                "({carried} OR mi.id NOT IN \
                 (SELECT il.instance_id FROM instance_label il WHERE il.key = ?{kparam}))"
            )
        } else {
            carried
        });
    }
    Ok(format!(" AND {}", parts.join(" AND ")))
}

/// Build the `Series.labels` for an instance: every label
/// row, with `__name__` promoted to the first slot per the
/// trait contract. Uses `materialize_instance_labels` so the
/// single materialiser stays the chokepoint.
pub(super) fn materialize_series(
    conn: &Connection,
    instance_id: i64,
    virtual_name: &str,
    samples: Vec<Sample>,
) -> Result<Series, DataSourceError> {
    let mut labels = materialize_instance_labels(conn, instance_id)?;
    // Replace any stored `__name__` with the virtual name
    // (suffix-stripping resolves `latency_p99` → family
    // `latency` + stat `p99`; we want callers to see the
    // virtual name they queried). Promote to first slot.
    labels.retain(|(k, _)| k != "__name__");
    labels.insert(0, ("__name__".to_string(), virtual_name.to_string()));
    Ok(Series { labels, samples })
}

/// Among `series` (which carry an `exec_id` label), keep only the one
/// from the newest execution for each logical instance — its labels
/// excluding `exec_id`. Ties (shouldn't happen — exec_ids are
/// distinct) keep the first seen.
///
/// A series' `session` label is part of what it is. Each session
/// numbers its own executions, so where a store holds several sessions
/// (SRD-116 §13) the newest execution is found within each, and no
/// session's series stands in for another's.
pub(super) fn retain_latest_per_instance(series: Vec<Series>) -> Vec<Series> {
    use std::collections::{HashMap, HashSet};
    let mut best: HashMap<Vec<(String, String)>, (i64, usize)> = HashMap::new();
    for (i, s) in series.iter().enumerate() {
        let exec = s
            .labels
            .iter()
            .find(|(k, _)| k == "exec_id")
            .and_then(|(_, v)| v.parse::<i64>().ok())
            .unwrap_or(0);
        let mut logical: Vec<(String, String)> = s
            .labels
            .iter()
            .filter(|(k, _)| k != "exec_id")
            .cloned()
            .collect();
        logical.sort();
        match best.get(&logical) {
            Some(&(e, _)) if e >= exec => {}
            _ => {
                best.insert(logical, (exec, i));
            }
        }
    }
    let keep: HashSet<usize> = best.values().map(|(_, i)| *i).collect();
    series
        .into_iter()
        .enumerate()
        .filter_map(|(i, s)| keep.contains(&i).then_some(s))
        .collect()
}
