// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Phase times as series a report's expressions read (SRD-116 §15).
//!
//! A session stores when each phase started and ended, to the
//! nanosecond, with the phase's outcome. A phase's metrics do not say
//! it as well: a series' first sample is recorded up to a reporting
//! interval after its phase starts. So an interval between two phases
//! is read from the stored times, as three series for every phase that
//! ran: [`STARTED`], [`ENDED`] and [`DURATION`].

use nmbrs_metrics::queryapi::sqlite::{ExecutionRead, ExecutionSelection};
use nmbrs_metrics::queryapi::{Sample, Series};
use rusqlite::Connection;

/// When a phase started, in nanoseconds since the Unix epoch. A value
/// is a 64-bit float, which holds a moment of this century to 256
/// nanoseconds.
pub(crate) const STARTED: &str = "phase_started_ns";
/// When a phase ended, in nanoseconds since the Unix epoch, to the
/// same 256 nanoseconds.
pub(crate) const ENDED: &str = "phase_ended_ns";
/// How long a phase ran, in nanoseconds.
pub(crate) const DURATION: &str = "phase_duration_ns";
/// The names an expression reads phase times by.
pub(crate) const NAMES: [&str; 3] = [STARTED, ENDED, DURATION];

/// One phase that ran, as the session stored it.
struct Ran {
    session: String,
    exec_id: i64,
    phase: String,
    labels: String,
    started_nanos: i64,
    ended_nanos: i64,
}

/// The phase-time series of a session db, each with one sample at
/// `at_ms`.
///
/// A phase that did not run has no series. Where a phase ran in more
/// than one execution, `selection` picks among them as it does among
/// a metric's instances. A db from before phase times were stored has
/// none, which is not an error: an expression that reads one then
/// yields nothing, as it does for any series a session lacks.
pub(crate) fn series(
    conn: &Connection,
    selection: ExecutionSelection,
    at_ms: i64,
) -> Result<Vec<Series>, String> {
    if !stores_times(conn).map_err(|e| format!("read phase times: {e}"))? {
        return Ok(Vec::new());
    }
    let mut ran = read(conn, selection).map_err(|e| format!("read phase times: {e}"))?;
    select(&mut ran, selection);

    let mut out = Vec::with_capacity(ran.len() * NAMES.len());
    for phase in &ran {
        let values = [
            (STARTED, phase.started_nanos as f64),
            (ENDED, phase.ended_nanos as f64),
            (DURATION, (phase.ended_nanos - phase.started_nanos) as f64),
        ];
        for (name, value) in values {
            out.push(Series {
                labels: labels_of(name, phase),
                samples: vec![Sample {
                    timestamp_ms: at_ms,
                    value,
                }],
            });
        }
    }
    Ok(out)
}

/// Whether the db has the table and the columns the times are in.
fn stores_times(conn: &Connection) -> rusqlite::Result<bool> {
    let mut statement = conn.prepare("PRAGMA table_info(phase_outcomes)")?;
    let columns: Vec<String> = statement
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<Result<_, _>>()?;
    Ok(["started_at_nanos", "ended_at_nanos"]
        .iter()
        .all(|c| columns.iter().any(|have| have == c)))
}

/// Every phase the session stored a start and an end for, of the
/// execution `selection` names where it names one. What one execution
/// is, and which is a session's latest, is the store reader's to say
/// ([`ExecutionRead`]).
fn read(conn: &Connection, selection: ExecutionSelection) -> rusqlite::Result<Vec<Ran>> {
    let of_execution = match selection {
        ExecutionSelection::Specific(id) => Some(ExecutionRead::of(id)),
        ExecutionSelection::Latest => Some(ExecutionRead::newest()),
        ExecutionSelection::All | ExecutionSelection::LatestPerInstance => None,
    }
    .map(|read| format!("AND {} ", read.recorded_by("po")))
    .unwrap_or_default();
    let mut statement = conn.prepare(&format!(
        "SELECT po.session, po.exec_id, po.phase_name, po.phase_labels, \
                po.started_at_nanos, po.ended_at_nanos \
         FROM phase_outcomes po \
         WHERE po.started_at_nanos > 0 AND po.ended_at_nanos >= po.started_at_nanos \
         {of_execution}\
         ORDER BY po.session, po.phase_name, po.phase_labels, po.exec_id"
    ))?;
    statement
        .query_map([], |r| {
            Ok(Ran {
                session: r.get(0)?,
                exec_id: r.get(1)?,
                phase: r.get(2)?,
                labels: r.get(3)?,
                started_nanos: r.get(4)?,
                ended_nanos: r.get(5)?,
            })
        })?
        .collect()
}

/// Where `selection` is the newest execution of each phase, keep
/// that one, as the metric source does for a metric's instances. One
/// named execution was chosen when the rows were read.
fn select(ran: &mut Vec<Ran>, selection: ExecutionSelection) {
    if selection != ExecutionSelection::LatestPerInstance {
        return;
    }
    let same_phase =
        |a: &Ran, b: &Ran| a.session == b.session && a.phase == b.phase && a.labels == b.labels;
    let keep: Vec<i64> = ran
        .iter()
        .map(|r| {
            ran.iter()
                .filter(|other| same_phase(r, other))
                .map(|other| other.exec_id)
                .max()
                .unwrap_or(r.exec_id)
        })
        .collect();
    retain_where(ran, &keep);
}

/// Keep each phase whose execution is the one named for it.
fn retain_where(ran: &mut Vec<Ran>, exec_ids: &[i64]) {
    let mut wanted = exec_ids.iter();
    ran.retain(|r| wanted.next() == Some(&r.exec_id));
}

/// A series' labels: its name, the session and the execution, the
/// phase, and the labels of the scopes the phase ran under. A scope
/// label named as one of the first four does not replace it.
///
/// The session is the one the phase's row names, as a metric's
/// `session` label is the session that recorded it (SRD-116 §13), so
/// the phases of several sessions read together are told apart the
/// way their metrics are. A row that names none has no such label.
fn labels_of(name: &str, phase: &Ran) -> Vec<(String, String)> {
    let mut labels = vec![
        ("__name__".to_string(), name.to_string()),
        ("exec_id".to_string(), phase.exec_id.to_string()),
        ("phase".to_string(), phase.phase.clone()),
    ];
    if !phase.session.is_empty() {
        labels.push(("session".to_string(), phase.session.clone()));
    }
    for (key, value) in scope_labels(&phase.labels) {
        if !labels.iter().any(|(have, _)| *have == key) {
            labels.push((key, value));
        }
    }
    labels.sort();
    labels
}

/// The labels a stored phase-label text says: `(k=v, k2=v2), (k=v)`,
/// a group per scope the phase ran under, as the scope coordinate path
/// is written (`polydat::kernel::scope::format_scope_coordinate_path`).
///
/// The text is written for display and quotes nothing, so a value
/// that holds a separator followed by `name=` reads as the next
/// label. Any other piece without a `name=` in front is the rest of
/// the value before it, with the separator that split it.
pub(crate) fn scope_labels(text: &str) -> Vec<(String, String)> {
    let text = text.trim();
    let Some(body) = text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) else {
        return Vec::new();
    };
    let mut labels: Vec<(String, String)> = Vec::new();
    let mut rest = body;
    let mut separator = "";
    loop {
        let (piece, next_separator, after) = next_piece(rest);
        match piece.split_once('=') {
            Some((key, value)) if is_label_name(key) => {
                labels.push((key.to_string(), value.to_string()));
            }
            _ => match labels.last_mut() {
                Some((_, value)) => {
                    value.push_str(separator);
                    value.push_str(piece);
                }
                None => return Vec::new(),
            },
        }
        let Some(after) = after else {
            return labels;
        };
        separator = next_separator;
        rest = after;
    }
}

/// The text up to the next separator, that separator, and what
/// follows it. `), (` ends a group and `, ` a label.
fn next_piece(text: &str) -> (&str, &'static str, Option<&str>) {
    const GROUP: &str = "), (";
    const LABEL: &str = ", ";
    let group = text.find(GROUP);
    let label = text.find(LABEL);
    match (group, label) {
        (Some(g), Some(l)) if g < l => (&text[..g], GROUP, Some(&text[g + GROUP.len()..])),
        (_, Some(l)) => (&text[..l], LABEL, Some(&text[l + LABEL.len()..])),
        (Some(g), None) => (&text[..g], GROUP, Some(&text[g + GROUP.len()..])),
        (None, None) => (text, "", None),
    }
}

/// Whether `text` can be a label's name.
fn is_label_name(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && chars.all(|c| c.is_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests;
