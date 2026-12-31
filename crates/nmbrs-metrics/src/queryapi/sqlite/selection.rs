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
//! | `Latest` | those of the session's newest execution | the samples that cover any of that execution's span |
//!
//! **The newest execution of a session** is the highest-numbered row
//! of its `executions` ([`newest_execution`], defined with the store's
//! layout). `Latest` is
//! `Specific(n)` for that `n`, in each session: a family that only an
//! older execution recorded is not read under it, and a session that
//! ran no execution has none to read. This is the one definition, for
//! every reader that asks for the latest.
//!
//! An execution's span is from its start to its end, or to no end while
//! it runs. A sample covers the stretch from `timestamp − interval` to
//! `timestamp`. No execution is numbered 0: the earlier store layout
//! wrote a row numbered 0 to stand for the series of the whole session
//! (`layout`), and it is not one.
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
pub use crate::reporters::sqlite::layout::newest_execution;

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

/// Which execution a read is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Of {
    /// The execution with this number, in each session.
    Numbered(u64),
    /// Each session's newest execution.
    Newest,
}

/// What a read of one execution takes from a store, as SQL conditions
/// for a reader that writes its own statements.
///
/// [`series`](Self::series) is asked of each series and
/// [`sample`](Self::sample) of each of its samples, together.
/// [`recorded_by`](Self::recorded_by) is asked of any other row that
/// names its session and its execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecutionRead {
    of: Of,
}

impl ExecutionRead {
    /// A read of the execution `exec_id`, of each session in the store.
    pub fn of(exec_id: u64) -> Self {
        Self {
            of: Of::Numbered(exec_id),
        }
    }

    /// A read of each session's newest execution
    /// ([`newest_execution`]).
    pub fn newest() -> Self {
        Self { of: Of::Newest }
    }

    /// The SQL expression for the number of the execution read, in the
    /// session the SQL expression `session` names.
    fn id(&self, session: &str) -> String {
        match self.of {
            Of::Numbered(n) => n.to_string(),
            Of::Newest => newest_execution(session),
        }
    }

    /// The condition that the row `row`, which names its `session` and
    /// its `exec_id` (a phase's outcome, an execution's key/value row),
    /// is of the execution read.
    pub fn recorded_by(&self, row: &str) -> String {
        format!("{row}.exec_id = {}", self.id(&format!("{row}.session")))
    }

    /// The condition that the series `mi` (a row of `metric_instance`)
    /// is one this read takes: one the execution recorded, or one of
    /// the whole session where the session ran the execution.
    pub fn series(&self, mi: &str) -> String {
        let of_session = layout::series_of_the_session(mi);
        let recorded = self.recorded_by(mi);
        let ran = self.ran(mi, "");
        format!("((NOT {of_session} AND {recorded}) OR ({of_session} AND {ran}))")
    }

    /// The condition that the sample `sv` (a row of `sample_value`) of
    /// the series `mi` is one this read takes: every sample of a
    /// series the execution recorded, and of a series of the whole
    /// session those that cover any of the execution's span.
    pub fn sample(&self, mi: &str, sv: &str) -> String {
        let of_session = layout::series_of_the_session(mi);
        let covered = self.ran(mi, &format!(" AND {}", covers_span(sv)));
        format!("(NOT {of_session} OR {covered})")
    }

    /// The condition that the session of the series `mi` ran the
    /// execution read, as the row `e` of `executions`, of which `and`
    /// asks more.
    fn ran(&self, mi: &str, and: &str) -> String {
        let id = self.id(&format!("{mi}.session"));
        format!(
            "EXISTS (SELECT 1 FROM executions e \
                     WHERE e.session = {mi}.session AND e.exec_id = {id} \
                       AND e.exec_id > 0{and})"
        )
    }
}

/// The SQL that narrows a read of the series `mi` and their samples
/// `sv` to `selection`: empty, or a condition that begins with `AND`.
pub(super) fn condition(selection: ExecutionSelection, session_series: SessionSeries) -> String {
    let read = match selection {
        ExecutionSelection::All | ExecutionSelection::LatestPerInstance => return String::new(),
        ExecutionSelection::Specific(n) => ExecutionRead::of(n),
        ExecutionSelection::Latest => ExecutionRead::newest(),
    };
    match session_series {
        SessionSeries::OverSpan => {
            format!("AND {} AND {} ", read.series("mi"), read.sample("mi", "sv"))
        }
        SessionSeries::Whole => {
            let of_session = layout::series_of_the_session("mi");
            format!("AND ({of_session} OR {}) ", read.recorded_by("mi"))
        }
    }
}
