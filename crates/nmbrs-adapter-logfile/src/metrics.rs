// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The tail's instruments (SRD-117 §6).
//!
//! A tail is a component under the session's root, labelled with its
//! `log` name, so its instruments are captured on every reporting
//! interval whether or not a phase that uses the tail is running. That
//! is what lets a `stop_when:` on a load phase read a match counter.
//!
//! The values are the atomics the reader already keeps. Capturing them
//! reads those; it adds no work to the reader.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};
use std::time::Instant;

use nmbrs_metrics::component::{self, Component, ComponentState, DynamicCapture};
use nmbrs_metrics::labels::Labels;
use nmbrs_metrics::snapshot::MetricSet;

use crate::rule::RecordKind;
use crate::state::{NO_LAG, TailState};
use crate::tail::Tail;

/// Attach a tail's instruments under the session's component root.
/// Without a session (a unit test of the tail alone) there is nowhere
/// to attach them, and nothing is done.
pub fn attach(tail: &Tail) {
    let Some(root) = nmbrs_runtime::polydat_nodes::runtime_context::session_root_handle() else {
        return;
    };
    let labels = Labels::of("adapter", "logfile").with("log", tail.spec.name.as_str());
    let node = Arc::new(RwLock::new(Component::new(labels, HashMap::new())));
    component::attach(&root, &node);
    let mut component = node.write().unwrap_or_else(|e| e.into_inner());
    // A captured point carries the labels it is inserted with, so each
    // one is given the component's: the session's, and the tail's own.
    let base = component.effective_labels().clone();
    component.set_dynamic_capture(Arc::new(TailCapture {
        state: tail.state.clone(),
        base,
    }));
    // Only a running component is captured.
    component.set_state(ComponentState::Running);
}

/// Reads a tail's published state into a metric set.
pub struct TailCapture {
    pub state: Arc<TailState>,
    /// The labels every point carries: the component's effective ones.
    pub base: Labels,
}

impl DynamicCapture for TailCapture {
    fn capture_into(&self, out: &mut MetricSet, now: Instant, drain: bool) {
        let state = &self.state;
        let none = || self.base.clone();
        let of = |key: &str, value: &str| self.base.with(key, value);
        let counter = |out: &mut MetricSet, family: &str, labels: Labels, value: u64| {
            out.insert_counter(family, labels, value, now);
        };
        let gauge = |out: &mut MetricSet, family: &str, labels: Labels, value: f64| {
            out.insert_gauge(family, labels, value, now);
        };

        // Per file: lines, bytes, and each rule's matches.
        for file in state.per_file().iter() {
            let labels = of("file", file.name.as_str());
            counter(
                out,
                "logfile_lines_total",
                labels.clone(),
                file.lines.load(Ordering::Relaxed),
            );
            counter(
                out,
                "logfile_bytes_total",
                labels.clone(),
                file.bytes.load(Ordering::Relaxed),
            );
            for (rule, matches) in state.rules.iter().zip(&file.matches) {
                counter(
                    out,
                    "logfile_matches_total",
                    labels.with("rule", rule.name.as_str()),
                    matches.load(Ordering::Relaxed),
                );
            }
        }

        gauge(
            out,
            "logfile_lag_bytes",
            none(),
            state.lag_bytes.load(Ordering::Acquire) as f64,
        );
        let lag = state.lag_ns.load(Ordering::Acquire);
        if lag != NO_LAG {
            out.insert_gauge_with_unit("logfile_lag", Some("ns"), none(), lag as f64, now);
        }
        gauge(
            out,
            "logfile_files",
            none(),
            state.files.load(Ordering::Acquire) as f64,
        );
        gauge(
            out,
            "logfile_order_unverified",
            none(),
            f64::from(u8::from(state.order_unverified.load(Ordering::Acquire))),
        );
        gauge(out, "logfile_watch", of("kind", state.watch_kind()), 1.0);
        for (family, value) in [
            ("logfile_rotations_total", &state.rotations),
            ("logfile_oversize_lines_total", &state.oversize_lines),
            ("logfile_partial_lines_total", &state.partial_lines),
            ("logfile_truncations_total", &state.truncations),
            (
                "logfile_missed_notifications_total",
                &state.missed_notifications,
            ),
        ] {
            counter(out, family, none(), value.load(Ordering::Relaxed));
        }

        for rule in &state.rules {
            let labels = of("rule", rule.name.as_str());
            counter(
                out,
                "logfile_time_regressions_total",
                labels.clone(),
                rule.regressions.load(Ordering::Relaxed),
            );
            for ((field, _), errors) in rule.fields.iter().zip(&rule.field_errors) {
                counter(
                    out,
                    "logfile_field_errors_total",
                    labels.with("field", field.as_str()),
                    errors.load(Ordering::Relaxed),
                );
            }
            if rule.ring.is_some() {
                counter(
                    out,
                    "logfile_backlog_dropped_total",
                    labels.clone(),
                    rule.dropped.load(Ordering::Relaxed),
                );
                let waits = if drain {
                    rule.await_wait.snapshot()
                } else {
                    rule.await_wait.peek_snapshot()
                };
                out.insert_histogram_with_unit_cumulative(
                    "logfile_await_wait",
                    Some("ns"),
                    labels.clone(),
                    waits,
                    rule.await_wait.total(),
                    now,
                );
            }
            for recorder in &rule.recorders {
                match recorder.kind {
                    RecordKind::Histogram => {
                        let values = if drain {
                            recorder.histogram.snapshot()
                        } else {
                            recorder.histogram.peek_snapshot()
                        };
                        out.insert_histogram_with_unit_cumulative(
                            recorder.family.as_str(),
                            None,
                            none(),
                            values,
                            recorder.histogram.total(),
                            now,
                        );
                    }
                    RecordKind::Gauge => {
                        if let Some(value) = recorder.gauge() {
                            gauge(out, &recorder.family, none(), value);
                        }
                    }
                    RecordKind::Counter => {
                        counter(
                            out,
                            &recorder.family,
                            none(),
                            recorder.counter.load(Ordering::Relaxed),
                        );
                    }
                }
            }
        }
    }
}
