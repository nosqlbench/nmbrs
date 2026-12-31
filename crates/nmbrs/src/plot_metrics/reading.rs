// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! What a plot's queries read.
//!
//! Every query of a plot (its x and y queries, a query that gives an
//! axis its ticks) is evaluated against the same things: a session,
//! the executions of it that count, the report's reference series,
//! and what the plot's place in its report adds to each query
//! (SRD-113). [`Reading`] holds them, so they are named once
//! where the plot is rendered and every query reads the same source:
//! [`crate::report_source::ReportSource`], the one a report's tables
//! and computed values read (SRD-116 §12, §15).

use std::path::Path;

use nmbrs_metrics::queryapi::sqlite::ExecutionSelection;
use nmbrs_workload::report::ReferenceSeries;

use super::DbRow;

/// A session and how a plot's queries read it.
#[derive(Clone, Copy)]
pub(super) struct Reading<'a> {
    /// The session's database.
    pub(super) db: &'a Path,
    /// The executions that count (SRD-77). There is no implicit
    /// single-`exec_id` injection.
    pub(super) selection: ExecutionSelection,
    /// The report's reference series, read beside the session's.
    pub(super) reference: &'a [ReferenceSeries],
    /// What the plot's place in its report adds to every query: the
    /// labels of the views it is keyed by, and the tuple one rendering
    /// of a split is restricted to (SRD-113).
    pub(super) view: &'a crate::report_views::ViewScope,
}

impl<'a> Reading<'a> {
    /// A session with no reference series beside it.
    #[cfg(test)]
    pub(super) fn session(db: &'a Path, selection: ExecutionSelection) -> Self {
        Self {
            db,
            selection,
            reference: &[],
            view: &crate::report_views::NO_VIEW,
        }
    }

    /// The same source read with another selection of executions.
    pub(super) fn selecting(self, selection: ExecutionSelection) -> Self {
        Self { selection, ..self }
    }

    /// The series `expr` yields, each with its samples and their
    /// times. The paired path joins x and y samples by time, so it
    /// reads these.
    pub(super) fn series(&self, expr: &str) -> Result<Vec<nmbrs_metricsql::eval::Series>, String> {
        match crate::report_source::ReportSource::open(self.db, self.selection, self.reference)? {
            Some(source) => source.within(self.view.clone()).series(expr),
            // A session with no samples yet.
            None => Ok(Vec::new()),
        }
    }

    /// The samples `expr` yields as rows, one per sample: the series'
    /// labels and the sample's value as `mean`. The label-driven path
    /// buckets these on the x label.
    ///
    /// A row's `spec` is the series written as a selector
    /// (`name{label="value"}`), for diagnostics.
    pub(super) fn rows(&self, expr: &str) -> Result<Vec<DbRow>, String> {
        let mut rows: Vec<DbRow> = Vec::new();
        for s in self.series(expr)? {
            let labels: std::collections::HashMap<String, String> = s
                .labels
                .iter()
                .filter(|(k, _)| k != "__name__")
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let name = s
                .labels
                .iter()
                .find(|(k, _)| k == "__name__")
                .map(|(_, v)| v.clone())
                .unwrap_or_else(|| "result".into());
            let label_pairs: Vec<String> =
                labels.iter().map(|(k, v)| format!("{k}=\"{v}\"")).collect();
            let spec = if label_pairs.is_empty() {
                name.clone()
            } else {
                format!("{name}{{{}}}", label_pairs.join(","))
            };
            for sample in s.samples {
                rows.push(DbRow {
                    spec: spec.clone(),
                    mean: Some(sample.value),
                    labels: labels.clone(),
                });
            }
        }
        Ok(rows)
    }
}
