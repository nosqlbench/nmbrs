// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! What a report's expressions read: a session's recorded series,
//! the reference series the report declares (SRD-116 §12), and the
//! times the session stored for each phase (SRD-116 §15).
//!
//! A table column, a `stat` and a value quoted in text are each one
//! MetricsQL expression, and each is evaluated here, the same way:
//! over the whole span the session's samples cover, taking the last
//! value each resulting series has. There is one evaluation path, so
//! a figure in a sentence cannot disagree with the same figure in a
//! table.
//!
//! Reference series and phase times are answered in front of the
//! session's: an expression reads `published_qps{...}` or
//! `phase_ended_ns{...}` by name as it reads a recorded metric,
//! and gets the one value at every moment of the span.

use std::path::{Path, PathBuf};

use nmbrs_metrics::queryapi::sqlite::{ExecutionSelection, SqliteDataSource};
use nmbrs_metrics::queryapi::{MatchOp, Matcher, MetricAccess, QueryError, Sample, Series, Vector};
use nmbrs_metricsql::eval::{EvalContext, evaluate};
use nmbrs_workload::report::ReferenceSeries;

/// One series an expression yielded, reduced to the value a report
/// shows for it.
#[derive(Debug, Clone)]
pub(crate) struct SeriesValue {
    /// The series' labels.
    pub labels: Vec<(String, String)>,
    /// Its last finite sample, or `None` when it has none.
    pub value: Option<f64>,
}

impl SeriesValue {
    /// The value of one label, when the series carries it.
    pub(crate) fn label(&self, key: &str) -> Option<&str> {
        self.labels
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

/// The session's series with the report's reference series and the
/// session's phase times in front.
struct WithReference {
    session: SqliteDataSource,
    /// The series that hold one value for the whole span: the
    /// reference the report declares, then the phase times.
    fixed: Vec<Series>,
    /// Phase-time names the session also recorded a metric under. A
    /// selector that reads one is refused: neither stands in for the
    /// other.
    recorded_phase_times: Vec<&'static str>,
}

impl WithReference {
    /// The fixed series a selector names, or `None` when it names a
    /// recorded metric.
    fn fixed(&self, matchers: &[Matcher], at_ms: i64) -> Result<Option<Vector>, QueryError> {
        let Some(name) = matchers
            .iter()
            .find(|m| m.label == "__name__" && m.op == MatchOp::Eq)
        else {
            return Ok(None);
        };
        if self.recorded_phase_times.contains(&name.value.as_str()) {
            return Err(QueryError::new(format!(
                "`{0}` is a phase time (the stored start, end or length of a phase) and also \
                 a metric this session recorded. Neither stands in for the other: give the \
                 metric another name",
                name.value
            )));
        }
        let named = |s: &&Series| {
            s.labels
                .iter()
                .any(|(k, v)| k == "__name__" && *v == name.value)
        };
        if !self.fixed.iter().any(|s| named(&s)) {
            return Ok(None);
        }
        let series = self
            .fixed
            .iter()
            .filter(named)
            .filter(|s| matchers.iter().all(|m| m.matches(&s.labels)))
            .map(|s| Series {
                labels: s.labels.clone(),
                // A fixed series holds its value at every moment: it
                // is sampled wherever it is asked for.
                samples: vec![Sample {
                    timestamp_ms: at_ms,
                    value: s.samples[0].value,
                }],
            })
            .collect();
        Ok(Some(Vector::new(series)))
    }
}

impl MetricAccess for WithReference {
    fn select_range(
        &self,
        matchers: &[Matcher],
        start_ms: i64,
        end_ms: i64,
    ) -> Result<Vector, QueryError> {
        match self.fixed(matchers, end_ms)? {
            Some(found) => Ok(found),
            None => self.session.select_range(matchers, start_ms, end_ms),
        }
    }

    fn select_instant(
        &self,
        matchers: &[Matcher],
        at_ms: i64,
        lookback_ms: Option<i64>,
    ) -> Result<Vector, QueryError> {
        match self.fixed(matchers, at_ms)? {
            Some(found) => Ok(found),
            None => self.session.select_instant(matchers, at_ms, lookback_ms),
        }
    }
}

/// A session, open for a report to read.
pub(crate) struct ReportSource {
    access: WithReference,
    start_ms: i64,
    end_ms: i64,
    db_path: PathBuf,
    /// What the place of the item being rendered adds to every
    /// expression (SRD-113): nothing, for an item that takes no view.
    scope: crate::report_views::ViewScope,
}

impl ReportSource {
    /// Open a session's metrics db with the report's reference series
    /// and the session's phase times in front of it.
    ///
    /// `Ok(None)` is a session with no samples yet: there is nothing
    /// to evaluate against, and a table over it is empty. A reference
    /// whose name the session also recorded is an error that names
    /// it: a declared value never stands in for a recorded one. A
    /// phase-time name the session also recorded is an error for the
    /// expression that reads it.
    pub(crate) fn open(
        db_path: &Path,
        selection: ExecutionSelection,
        reference: &[ReferenceSeries],
    ) -> Result<Option<Self>, String> {
        let session = SqliteDataSource::open(db_path)
            .map_err(|e| format!("open metricsql sqlite adapter: {e}"))?
            .with_execution_selection(selection);
        let conn = read_only(db_path)?;
        let (start_ms, end_ms): (i64, i64) = conn
            .query_row(
                "SELECT COALESCE(MIN(timestamp_ms), 0), COALESCE(MAX(timestamp_ms), 0) \
                 FROM sample_value",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|e| format!("read time bounds: {e}"))?;
        if end_ms == 0 {
            return Ok(None);
        }
        let mut names: Vec<&str> = reference.iter().map(|r| r.name.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        for name in names {
            if crate::report_phase_times::NAMES.contains(&name) {
                return Err(format!(
                    "reference `{name}` is the name of a phase time, which every session \
                     has: give the reference another name"
                ));
            }
            let recorded = session
                .select_range(&[Matcher::eq("__name__", name)], start_ms, end_ms)
                .map(|v| !v.is_empty())
                .unwrap_or(false);
            if recorded {
                return Err(format!(
                    "reference `{name}` is also a metric this session recorded. A reference \
                     never stands in for a recorded value: give the reference another name"
                ));
            }
        }
        let recorded = |name: &str| {
            session
                .select_range(&[Matcher::eq("__name__", name)], start_ms, end_ms)
                .map(|v| !v.is_empty())
                .unwrap_or(false)
        };
        let recorded_phase_times: Vec<&'static str> = crate::report_phase_times::NAMES
            .into_iter()
            .filter(|name| recorded(name))
            .collect();
        let phase_times = crate::report_phase_times::series(&conn, selection, end_ms)?;
        let mut fixed: Vec<Series> = reference
            .iter()
            .map(|r| {
                let mut labels = vec![("__name__".to_string(), r.name.clone())];
                labels.extend(r.labels.iter().cloned());
                Series {
                    labels,
                    samples: vec![Sample {
                        timestamp_ms: end_ms,
                        value: r.value,
                    }],
                }
            })
            .collect();
        fixed.extend(phase_times);
        Ok(Some(Self {
            access: WithReference {
                session,
                fixed,
                recorded_phase_times,
            },
            start_ms,
            end_ms,
            db_path: db_path.to_path_buf(),
            scope: Default::default(),
        }))
    }

    /// This source as an item under a view reads it (SRD-113): every
    /// expression evaluated through it is keyed by the view's labels
    /// and restricted to the tuple `scope` names.
    pub(crate) fn within(mut self, scope: crate::report_views::ViewScope) -> Self {
        self.scope = scope;
        self
    }

    /// Evaluate one expression and reduce each series it yields to
    /// the value a report shows.
    ///
    /// The value is the LAST the expression produced for the series,
    /// and nothing is reduced after evaluation: a column that wants a
    /// mean or a maximum over the run asks for it (`avg_over_time`,
    /// `max_over_time`), and a column that asks for nothing gets the
    /// series' last sample, however long before the session's end the
    /// series stopped.
    ///
    /// The expression is evaluated once, over the session's whole
    /// span. A bare series is its samples, each at the time it was
    /// recorded. A rollup (`..._over_time(x[w])`, `rate(x[w])`) is one
    /// sample at the end of the span, and so is a reference series.
    /// Two operands of `+ - * /`, `and`, `unless` or a comparison pair
    /// only where their samples are at one time, so operands that are
    /// to meet are written as rollups: `max_over_time(a[30d]) /
    /// max_over_time(b[30d])`, and likewise beside a reference. Two
    /// bare series pair at every window that recorded them both, a
    /// window's samples being at one instant (SRD-40a §2.4): two
    /// measures of one phase meet, and two phases that ran one after
    /// the other share no window.
    pub(crate) fn values(&self, expr: &str) -> Result<Vec<SeriesValue>, String> {
        Ok(self
            .series(expr)?
            .into_iter()
            .map(|s| SeriesValue {
                value: s
                    .samples
                    .iter()
                    .rev()
                    .map(|sample| sample.value)
                    .find(|v| v.is_finite()),
                labels: s.labels,
            })
            .collect())
    }

    /// Evaluate one expression, once, over the session's whole span:
    /// every series it yields, with every sample. A table shows the
    /// last of them ([`Self::values`]); a plot draws them.
    pub(crate) fn series(&self, expr: &str) -> Result<Vec<Series>, String> {
        let mut parsed =
            nmbrs_metricsql::parse(expr).map_err(|e| format!("parse '{expr}': {e}"))?;
        self.scope
            .apply(&mut parsed)
            .map_err(|e| format!("'{expr}': {e}"))?;
        let ctx = EvalContext {
            data: &self.access,
            start_ms: self.start_ms,
            end_ms: self.end_ms,
            step_ms: 60_000,
            lookback_ms: Some(300_000),
            query_start_ms: Some(self.start_ms),
            query_end_ms: Some(self.end_ms),
        };
        evaluate(&ctx, &parsed).map_err(|e| format!("evaluate '{expr}': {e}"))
    }

    /// The label keys the session's metric instances carry, for a
    /// diagnostic that has to say which labels there are.
    ///
    /// The evaluated series cannot answer this: `… by (part)` strips
    /// every label the aggregation did not group on, so a result that
    /// failed to group carries no labels at all.
    pub(crate) fn session_label_keys(&self) -> Vec<String> {
        read_only(&self.db_path)
            .ok()
            .and_then(|conn| {
                conn.prepare("SELECT DISTINCT key FROM instance_label ORDER BY key")
                    .and_then(|mut st| {
                        st.query_map([], |r| r.get::<_, String>(0))?
                            .collect::<Result<Vec<_>, _>>()
                    })
                    .ok()
            })
            .unwrap_or_default()
    }
}

/// A connection that cannot write to the session it reads.
fn read_only(db_path: &Path) -> Result<rusqlite::Connection, String> {
    rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("open db: {e}"))
}
