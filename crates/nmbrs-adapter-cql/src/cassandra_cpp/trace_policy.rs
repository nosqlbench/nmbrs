// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Which executions are traced, and where their traces are written.
//!
//! Two things decide whether one execution is traced (SRD 73
//! §"Tracing terminology"):
//!
//! - the op's own `cql_trace` field, when it has one: `true` traces
//!   every execution of the op, `false` none;
//! - otherwise the session's `cql_trace_rate` control, the fraction of
//!   executions traced, started from the `trace_rate` param.
//!
//! A traced execution is run through the driver's traced path, so its
//! trace id comes back, and it is submitted to the trace log
//! ([`super::tracing`]) whichever of the two asked for it. The raw,
//! prepared and batch dispensers all decide through
//! [`trace_this_op`], so they cannot come to differ.
//!
//! The log is a file in the session's own directory
//! ([`trace_log_path`]), so that a run's traces are kept with the rest
//! of what the run wrote.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// The trace log's file name when the `trace_log` param gives none.
pub(super) const TRACE_LOG_NAME: &str = "cql_traces.jsonl";

/// Whether this execution is traced.
///
/// `op_trace` is the op's own `cql_trace` field
/// ([`crate::common::op_modifier::resolve_cql_trace`]): what it states
/// is final. An op that states nothing is traced with the probability
/// held in `rate_bits` (an `f64` as bits, written by the
/// `cql_trace_rate` control). The random roll is made only when that
/// rate is above zero, so an untraced session pays one atomic load.
pub(super) fn trace_this_op(rate_bits: &AtomicU64, op_trace: Option<bool>) -> bool {
    match op_trace {
        Some(stated) => stated,
        None => {
            let rate = f64::from_bits(rate_bits.load(Ordering::Acquire));
            rate > 0.0 && rand::random::<f64>() < rate
        }
    }
}

/// The trace log's path: `name` inside the session's directory, or
/// [`TRACE_LOG_NAME`] there when no name is given.
///
/// `name` comes from the `trace_log` param, which a workload file can
/// set, so it is confined to the session's directory: an absolute path
/// or one with `..` is an error whether or not a session directory is
/// known.
///
/// `Ok(None)` is a process that has no session directory (an adapter
/// built outside a run). It has nowhere to keep a trace, and the first
/// traced execution says so.
pub(super) fn trace_log_path(
    session_dir: Option<&Path>,
    name: Option<&str>,
) -> Result<Option<PathBuf>, String> {
    let name = name.unwrap_or(TRACE_LOG_NAME);
    let confined =
        nmbrs_runtime::session::confine_to_dir(session_dir.unwrap_or_else(|| Path::new("")), name)
            .map_err(|e| format!("trace_log: {e}"))?;
    Ok(session_dir.map(|_| confined))
}

/// True if `activity` looks like a request-complete marker: the
/// coordinator's last event of a request. Case-insensitive; the
/// `"complete"` substring covers `"Request complete"`, the older
/// `"Request is complete"` and `"Executing ... completed"`.
pub(super) fn is_complete_marker(activity: &str) -> bool {
    activity.to_ascii_lowercase().contains("complete")
}

/// Whether a read of a trace's events returned the whole trace.
///
/// `seen_before` is how many events the read before this one returned
/// (`None` for the first read), `seen` how many this one did, and
/// `marker_seen` whether one of them is the coordinator's
/// request-complete marker ([`is_complete_marker`]). The marker is
/// looked for among all the events, not as the last: events are
/// ordered by the clocks of the nodes that wrote them.
///
/// The coordinator's request-complete marker says the coordinator is
/// done. Every other node that took part writes its own events, and
/// its last ones can arrive after the marker: a search's index-read
/// summary is among a replica's last. So a trace is whole when the
/// marker is there and a second read finds nothing more.
pub(super) fn trace_is_whole(seen_before: Option<usize>, seen: usize, marker_seen: bool) -> bool {
    marker_seen && seen > 0 && seen_before == Some(seen)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rate(r: f64) -> AtomicU64 {
        AtomicU64::new(r.to_bits())
    }

    #[test]
    fn an_op_that_asks_for_a_trace_is_traced_at_any_rate() {
        assert!(trace_this_op(&rate(0.0), Some(true)));
        assert!(trace_this_op(&rate(1.0), Some(true)));
    }

    #[test]
    fn an_op_that_refuses_a_trace_is_never_traced() {
        assert!(!trace_this_op(&rate(0.0), Some(false)));
        assert!(!trace_this_op(&rate(1.0), Some(false)));
    }

    #[test]
    fn an_op_that_says_nothing_follows_the_rate() {
        for _ in 0..64 {
            assert!(!trace_this_op(&rate(0.0), None));
            assert!(trace_this_op(&rate(1.0), None));
        }
    }

    #[test]
    fn the_log_is_in_the_session_directory() {
        let dir = Path::new("/runs/session_a");
        assert_eq!(
            trace_log_path(Some(dir), None).unwrap(),
            Some(dir.join("cql_traces.jsonl"))
        );
        assert_eq!(
            trace_log_path(Some(dir), Some("probes/traces.jsonl")).unwrap(),
            Some(dir.join("probes/traces.jsonl"))
        );
    }

    #[test]
    fn a_name_that_leaves_the_session_directory_is_refused() {
        let dir = Path::new("/runs/session_a");
        for name in ["/tmp/traces.jsonl", "../traces.jsonl", ""] {
            assert!(trace_log_path(Some(dir), Some(name)).is_err(), "{name:?}");
            assert!(trace_log_path(None, Some(name)).is_err(), "{name:?}");
        }
    }

    #[test]
    fn no_session_directory_is_no_log() {
        assert_eq!(trace_log_path(None, None).unwrap(), None);
        assert_eq!(trace_log_path(None, Some("traces.jsonl")).unwrap(), None);
    }

    #[test]
    fn a_trace_is_whole_when_a_second_read_adds_nothing_after_the_marker() {
        // The first read is never enough: a replica's events may follow.
        assert!(!trace_is_whole(None, 80, true));
        // More arrived between the two reads.
        assert!(!trace_is_whole(Some(80), 85, true));
        // Nothing more arrived.
        assert!(trace_is_whole(Some(85), 85, true));
    }

    #[test]
    fn a_trace_without_the_marker_or_without_events_is_not_whole() {
        assert!(!trace_is_whole(Some(12), 12, false));
        assert!(!trace_is_whole(Some(0), 0, true));
    }

    #[test]
    fn the_marker_is_any_activity_that_says_complete() {
        assert!(is_complete_marker("Request complete"));
        assert!(is_complete_marker("Executing prepared message completed"));
        assert!(!is_complete_marker(
            "Sending RANGE_REQ message to /10.0.0.1:7000"
        ));
    }
}
