// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! What an execution selection reads (SRD-77 §Invariants, 6).
//!
//! A series an execution recorded is that execution's, and a selection
//! takes it or leaves it by its `exec_id`. A series of the whole
//! session (a host measure, a tailed log) has no execution, so there is
//! nothing of its own to select it by. It is paired with an execution
//! by time: a reader that asks for one execution reads the series over
//! the stretch of the clock that execution ran in.
//!
//! | Selection | A series an execution recorded | A series of the whole session |
//! |-----------|--------------------------------|-------------------------------|
//! | `LatestPerInstance`, `All` | every one (the newest is picked after the read) | whole |
//! | `Specific(n)` | those of execution `n` | the samples that cover any of execution `n`'s span |
//! | `Latest` | those of the newest execution that recorded the family | the samples that cover any of the session's newest execution's span |
//!
//! An execution's span is from its start to its end, or to no end while
//! it runs. A sample covers the stretch from `timestamp − interval` to
//! `timestamp`. A session that recorded no execution has no span to
//! read over: `Specific(n)` then reads nothing of it, as of any series,
//! and `Latest` reads its series whole.
//!
//! A phase-framed read (SRD-118 §5.1) pairs the session's series with
//! phases itself, frame by frame, so it asks for them
//! [`Whole`](SessionSeries::Whole) and applies the selection to the
//! activations.
//!
//! A reader that writes its own SQL (`nmbrs metrics`) asks the same
//! of a store through [`ExecutionRead`], so that one execution means
//! the same series and samples whichever command reads them.

use super::ExecutionSelection;
use crate::reporters::sqlite::layout;

/// How a read takes the series of the whole session when one execution
/// is selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SessionSeries {
    /// Over the selected execution's span: a plain read.
    OverSpan,
    /// Whole. The caller pairs them with stretches of time itself.
    Whole,
}

/// The condition that the sample `sv` covers some of the span of the
/// execution `e`. Sample times are in milliseconds and an execution's
/// in nanoseconds.
fn covers_span(sv: &str) -> String {
    format!(
        "{sv}.timestamp_ms * 1000000 > e.started_at_nanos \
         AND ({sv}.timestamp_ms - {sv}.interval_ms) * 1000000 \
             < COALESCE(e.ended_at_nanos, 9223372036854775807)"
    )
}

/// What a read of one execution takes from a store, as SQL conditions
/// for a reader that writes its own statements.
///
/// The two conditions are asked together: [`series`](Self::series) of
/// each series, and [`sample`](Self::sample) of each of its samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecutionRead {
    exec_id: u64,
}

impl ExecutionRead {
    /// A read of the execution `exec_id`, of each session in the store.
    pub fn of(exec_id: u64) -> Self {
        Self { exec_id }
    }

    /// The condition that the series `mi` (a row of `metric_instance`)
    /// is one this read takes: one the execution recorded, or one of
    /// the whole session where the session ran the execution.
    ///
    /// An execution that started at 0 is not one: the earlier store
    /// layout wrote such a row to stand for the series of the whole
    /// session (`layout`), and it has no span.
    pub fn series(&self, mi: &str) -> String {
        let of_session = layout::series_of_the_session(mi);
        let n = self.exec_id;
        format!(
            "((NOT {of_session} AND {mi}.exec_id = {n}) \
              OR ({of_session} AND EXISTS (SELECT 1 FROM executions e \
                      WHERE e.session = {mi}.session AND e.exec_id = {n} \
                        AND e.started_at_nanos > 0)))"
        )
    }

    /// The condition that the sample `sv` (a row of `sample_value`) of
    /// the series `mi` is one this read takes: every sample of a
    /// series the execution recorded, and of a series of the whole
    /// session those that cover any of the execution's span.
    pub fn sample(&self, mi: &str, sv: &str) -> String {
        let of_session = layout::series_of_the_session(mi);
        let n = self.exec_id;
        let covers = covers_span(sv);
        format!(
            "(NOT {of_session} OR EXISTS (SELECT 1 FROM executions e \
                  WHERE e.session = {mi}.session AND e.exec_id = {n} \
                    AND e.started_at_nanos > 0 AND {covers}))"
        )
    }
}

/// The SQL that narrows a read of the series `mi` and their samples
/// `sv` to `selection`: empty, or a condition that begins with `AND`.
///
/// The condition for [`ExecutionSelection::Latest`] names the family
/// as the statement's first parameter (`?1`).
///
/// An execution that started at 0 is not one, as in [`ExecutionRead`].
pub(super) fn condition(selection: ExecutionSelection, session_series: SessionSeries) -> String {
    let of_session = layout::series_of_the_session("mi");
    let covers = covers_span("sv");
    let (own, span) = match selection {
        ExecutionSelection::All | ExecutionSelection::LatestPerInstance => return String::new(),
        ExecutionSelection::Specific(n) => {
            let read = ExecutionRead::of(n);
            return match session_series {
                SessionSeries::OverSpan => {
                    format!("AND {} AND {} ", read.series("mi"), read.sample("mi", "sv"))
                }
                SessionSeries::Whole => {
                    format!("AND ({of_session} OR mi.exec_id = {n}) ")
                }
            };
        }
        ExecutionSelection::Latest => (
            "mi.exec_id = (SELECT MAX(newest.exec_id) FROM metric_instance newest \
                           WHERE newest.family_id = ?1 AND newest.session = mi.session)"
                .to_string(),
            format!(
                "(NOT EXISTS (SELECT 1 FROM executions x \
                              WHERE x.session = mi.session AND x.started_at_nanos > 0) \
                  OR EXISTS (SELECT 1 FROM executions e \
                             WHERE e.session = mi.session \
                               AND e.exec_id = (SELECT MAX(x.exec_id) FROM executions x \
                                                WHERE x.session = mi.session \
                                                  AND x.started_at_nanos > 0) \
                               AND {covers}))"
            ),
        ),
    };
    let session = match session_series {
        SessionSeries::Whole => of_session.clone(),
        SessionSeries::OverSpan => format!("({of_session} AND {span})"),
    };
    format!("AND ((NOT {of_session} AND {own}) OR {session}) ")
}
