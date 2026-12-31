// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Sqlite [`MetricAccess`] adapter against the nmbrs
//! `metrics.db` schema. **First non-test `MetricAccess`
//! impl** — see SRD-47 §"What this push enables next".
//!
//! # Schema contract
//!
//! Mirrors the writer-side schema in
//! `crates/nmbrs-metrics/src/reporters/sqlite.rs::create_schema`
//! (post-cutover, fully denormalised — no `label_set`):
//!
//! - `metric_family(id, name, type, unit, help)` —
//!   `type` ∈ `{"counter", "gauge", "summary"}`.
//! - `metric_instance(id, family_id, spec UNIQUE)` —
//!   `spec` is the OpenMetrics-canonical sample identifier
//!   `name{k="v",…}` (sorted by key). Two logical label sets
//!   that are equal as a mapping produce equal spec text and
//!   resolve to the same instance row.
//! - `instance_label(instance_id, key, value)` —
//!   one row per label pair, including `__name__` (so
//!   queries filter on metric family the same way they
//!   filter on any other dimension).
//! - `sample_value(instance_id, timestamp_ms, interval_ms,
//!   count, sum, min, max, mean, stddev, p50..p999)` —
//!   one row per (instance, sample). Per `metric_family.type`
//!   only some columns are populated:
//!     - `counter`: `count` only
//!     - `gauge`:   `mean` only
//!     - `summary`: all stat columns
//!
//! Indexes: `instance_label(key, value, instance_id)` covers
//! matcher resolution; `instance_label(instance_id)` covers
//! per-instance label materialisation.
//!
//! # Metric naming convention
//!
//! MetricsQL queries reference values by `__name__`. For the
//! nmbrs schema:
//!
//! - **Counter** family `cycles_total` is queried as
//!   `cycles_total` (no suffix).
//! - **Gauge** family `cpu_load` is queried as
//!   `cpu_load`.
//! - **Summary** family `latency` exposes virtual metric
//!   names `latency_count`, `latency_sum`, `latency_min`,
//!   `latency_max`, `latency_mean`, `latency_stddev`,
//!   `latency_p50` … `latency_p999` — each maps to one
//!   stat column on `sample_value`.
//!
//! The adapter resolves `__name__` by trying the bare name
//! against `metric_family.name` first; if no row is found,
//! it strips a known stat suffix (`_count`, `_p99`, etc.)
//! and tries the truncated name. This matches Prometheus'
//! convention for summary/histogram metrics.

use super::catalog::{ExemplarPoint, LabelSet, MetricCatalog, MetricFamilyMeta, MetricType};
use super::{
    MatchOp as MatcherOp, Matcher, MetricAccess, QueryError as DataSourceError, Sample, Series,
    Vector,
};
use rusqlite::{Connection, OptionalExtension, params_from_iter, types::Value};
use std::path::PathBuf;
use std::sync::Mutex;

/// How a metric instance is selected across the executions in a
/// (possibly `refine`-d) session store. Reports default to
/// [`LatestPerInstance`](ExecutionSelection::LatestPerInstance).
///
/// Each session numbers its own executions. A store that holds
/// several sessions (SRD-116 §13) holds each one's series under its
/// `session` label, and every selection here is made within a
/// session: one session's execution numbers are never compared with
/// another's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExecutionSelection {
    /// For each logical metric instance (its dimensional labels,
    /// ignoring `exec_id`), keep only the data from the NEWEST
    /// execution that produced it. A `refine`'s unchanged-phase
    /// instances survive from their original execution. The default.
    #[default]
    LatestPerInstance,
    /// No execution filtering — every matching sample across every
    /// execution is included.
    All,
    /// Only the newest execution of each session that recorded the
    /// family (its max `exec_id`); instances that only ran in older
    /// executions are excluded. A family no execution recorded, which
    /// a session holds as series of its own (SRD-77 §Invariants, 6),
    /// is read whole.
    Latest,
    /// One specific `exec_id`, of each session. A series of the whole
    /// session is of no execution, and is not selected.
    Specific(u64),
}

/// Sqlite-backed [`MetricAccess`] (and [`MetricCatalog`]).
/// Wraps a [`Connection`] behind a [`Mutex`] so the trait's
/// `&self` methods can serialize statement preparation and
/// execution.
///
/// Open with [`SqliteDataSource::open`] for a path or
/// [`SqliteDataSource::from_connection`] to bring your own
/// connection (useful for in-memory tests). Either path
/// applies the read-side PRAGMAs the adapter wants.
///
/// `db_path` is captured when [`Self::open`] is used so the
/// catalog cache layer can mtime-invalidate against the
/// on-disk file. Sources opened via
/// [`Self::from_connection`] don't have a path and thus
/// can't drive mtime-based invalidation; their cache layer
/// has to fall back to TTL + manual `invalidate()`.
pub struct SqliteDataSource {
    conn: Mutex<Connection>,
    db_path: Option<PathBuf>,
    selection: ExecutionSelection,
}

impl SqliteDataSource {
    /// Open `metrics.db` at `path` for read queries. Applies
    /// read-tuned PRAGMAs (cache, mmap, temp store) but does
    /// NOT mutate the schema — schema creation is the
    /// writer's responsibility.
    pub fn open(path: impl AsRef<std::path::Path>) -> Result<Self, DataSourceError> {
        let path_ref = path.as_ref();
        let conn = Connection::open_with_flags(
            path_ref,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| DataSourceError::new(format!("open metrics.db: {e}")))?;
        let mut src = Self::from_connection(conn)?;
        src.db_path = Some(path_ref.to_path_buf());
        Ok(src)
    }

    /// Path the source was opened against, if any.
    /// `None` when constructed via [`Self::from_connection`]
    /// (e.g. `:memory:` test fixtures).
    ///
    /// Used by [`Self::mtime_fn`] so `CachedCatalog` can
    /// invalidate against on-disk changes when the writer
    /// flushes new data.
    pub fn db_path(&self) -> Option<&std::path::Path> {
        self.db_path.as_deref()
    }

    /// Closure suitable for
    /// [`super::catalog::CachedCatalog::with_mtime_fn`].
    /// Returns the latest `mtime` of the underlying file as
    /// a monotonic [`Instant`](std::time::Instant) (computed by anchoring the
    /// system-time-difference against an initial fixed
    /// epoch — `Instant` itself isn't constructable from a
    /// system time, but the comparison is what matters and
    /// the offset-relative-to-epoch survives that).
    ///
    /// Returns `None` when the source was opened via
    /// [`Self::from_connection`] (no path available) or when
    /// the file has disappeared since open.
    pub fn mtime_fn(
        &self,
    ) -> Option<impl Fn() -> Option<std::time::Instant> + Send + Sync + 'static> {
        let path = self.db_path.clone()?;
        // Anchor the mtime translation: capture
        // `Instant::now() - SystemTime::now()` once, then
        // mtime → Instant = anchor_instant + (mtime -
        // anchor_system_time). This stays monotonic for as
        // long as the system clock doesn't run backwards.
        let anchor_instant = std::time::Instant::now();
        let anchor_system = std::time::SystemTime::now();
        Some(move || -> Option<std::time::Instant> {
            let meta = std::fs::metadata(&path).ok()?;
            let mtime = meta.modified().ok()?;
            let delta = mtime.duration_since(anchor_system).ok()?;
            anchor_instant.checked_add(delta)
        })
    }

    /// Wrap an existing [`Connection`]. PRAGMAs the adapter
    /// wants are applied here too — safe to call against
    /// connections opened in any mode (the PRAGMAs are
    /// connection-scoped).
    pub fn from_connection(conn: Connection) -> Result<Self, DataSourceError> {
        // Connection-scoped read-side tuning. WAL mode is set
        // by the writer (database-wide and persistent), so
        // we don't touch it here. The adapter's own scope is
        // page cache + temp-table location + mmap window.
        conn.execute_batch(
            "PRAGMA cache_size = -65536;\
             PRAGMA temp_store = MEMORY;\
             PRAGMA mmap_size  = 268435456;",
        )
        .map_err(|e| DataSourceError::new(format!("apply pragmas: {e}")))?;
        register_regexp(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            db_path: None,
            selection: ExecutionSelection::default(),
        })
    }

    /// Set how metric instances are selected across executions.
    /// Defaults to [`ExecutionSelection::LatestPerInstance`].
    pub fn with_execution_selection(mut self, selection: ExecutionSelection) -> Self {
        self.selection = selection;
        self
    }
}

/// One series as it is stored: its samples and the stretch of time
/// each covers.
struct Stored {
    series: Series,
    /// `interval_ms` of each sample, in the samples' order.
    intervals: Vec<i64>,
}

impl MetricAccess for SqliteDataSource {
    fn select_range(
        &self,
        matchers: &[Matcher],
        start_ms: i64,
        end_ms: i64,
    ) -> Result<Vector, DataSourceError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| DataSourceError::new("sqlite mutex poisoned"))?;
        let mut out: Vec<Series> = match super::phase_samples::requested(matchers)? {
            Some(mode) => phases::select(self, &conn, matchers, start_ms, end_ms, mode)?,
            None => self
                .fetch(&conn, matchers, start_ms, end_ms)?
                .into_iter()
                .map(|stored| stored.series)
                .collect(),
        };
        // `LatestPerInstance`: among the series fetched across all
        // executions, keep only the newest execution's data per
        // logical instance. (`Specific`/`Latest`/`All` already
        // applied their filter in SQL or not at all.)
        if self.selection == ExecutionSelection::LatestPerInstance {
            out = retain_latest_per_instance(out);
        }
        Ok(Vector::new(out))
    }
}

impl SqliteDataSource {
    /// The series matching every matcher, each with the samples whose
    /// timestamp is in `[start_ms, end_ms]`, as they are stored. The
    /// execution selection that is applied in SQL is applied here;
    /// `LatestPerInstance` is the caller's.
    fn fetch(
        &self,
        conn: &Connection,
        matchers: &[Matcher],
        start_ms: i64,
        end_ms: i64,
    ) -> Result<Vec<Stored>, DataSourceError> {
        // 1. Resolve __name__ to (family_id, family_name, stat_column).
        //    Without a name matcher we can't build a meaningful
        //    selector — return nothing rather than scanning all
        //    families.
        let Some(name_matcher) = matchers.iter().find(|m| m.label == "__name__") else {
            return Ok(Vec::new());
        };
        let resolved = match name_matcher.op {
            MatcherOp::Eq => resolve_family(conn, &name_matcher.value)?,
            // `!=` / regex on `__name__` would mean "every
            // family except / matching pattern" — out of
            // scope for this push (would need to enumerate
            // families and dispatch per-family). Cleanly
            // surface the gap.
            _ => {
                return Err(DataSourceError::new(
                    "non-Eq match on __name__ not supported by sqlite adapter yet",
                ));
            }
        };
        let Some(resolved) = resolved else {
            // Family doesn't exist — empty result, not an error.
            return Ok(Vec::new());
        };

        // 2. Resolve label matchers to a set of candidate
        //    label_set_ids. The empty matcher list means
        //    "every label set under this family" — handled
        //    by skipping the IN clause entirely. `exec_id` is a *column*
        //    (`mi.exec_id`), not an `instance_label` row, so it is excluded
        //    here and applied as `exec_label_filter` below (SRD-90 §M6: the
        //    `exec_id` dimensional label, applied where it lives in sqlite).
        let other_matchers: Vec<&Matcher> = matchers
            .iter()
            .filter(|m| m.label != "__name__" && m.label != "exec_id")
            .collect();
        // The family and the time range are bound ahead of the labels.
        let label_filter = instance_label_filter_clause(&other_matchers, 4)?;

        // 3. JOIN to sample_value. Single query grouped per
        //    instance; per-instance labels are materialised
        //    in a follow-up query. `stat_expr` is a full SQL
        //    expression (referring to `sv.*` columns) so
        //    derived stats like `_rate` can blend `count` and
        //    `interval_ms` per row.
        //
        //    For `_rate` queries we additionally project
        //    `sv.interval_ms` so the loop below can warn when
        //    any sample's underlying window was sub-second —
        //    `_rate` over a sub-second window quantizes harshly
        //    (a phase that completed 10k ops in 800ms gives
        //    `12500 ops/sec`; 700ms or 900ms give the same to
        //    integer precision). Surfacing the warning prevents
        //    silent fictional precision.
        let stat_expr = resolved.stat_expr;
        // Execution selection (SRD-77). `Specific` / `Latest` narrow
        // at the SQL level; `LatestPerInstance` fetches every
        // execution and picks the newest per logical instance in a
        // post-pass (below); `All` does no filtering.
        // SRD-89 §3b / SRD-90 §M6 — `exec_id` is a uniform dimensional label:
        // when a read carries an `exec_id="N"` matcher (injected by the scoping
        // layer for the reading execution), apply it to the `exec_id` column
        // here, exactly as the in-memory tier applies it to its label set. This
        // is what scopes a hybrid live read's sqlite tail to the reading
        // execution. It composes with `ExecutionSelection` (the report path,
        // which carries no such matcher).
        let exec_label_filter = matchers
            .iter()
            .find(|m| m.label == "exec_id" && m.op == MatcherOp::Eq)
            .and_then(|m| m.value.parse::<i64>().ok())
            .map(|n| format!("AND mi.exec_id = {n} "))
            .unwrap_or_default();
        let exec_filter = match self.selection {
            ExecutionSelection::Specific(n) => format!("AND mi.exec_id = {n} "),
            // `IS`, so that a family whose series have no execution
            // (their column is NULL, and so is the newest) is read: a
            // session-wide family is the session's, whichever execution
            // is newest. A store in the earlier layout holds such a
            // series under execution 0, which compares the same way.
            ExecutionSelection::Latest => "AND mi.exec_id IS \
                (SELECT MAX(newest.exec_id) FROM metric_instance newest \
                 WHERE newest.family_id = ?1 AND newest.session = mi.session) "
                .to_string(),
            ExecutionSelection::All | ExecutionSelection::LatestPerInstance => String::new(),
        };
        let exec_filter = format!("{exec_filter}{exec_label_filter}");
        let sql = format!(
            "SELECT mi.id, sv.timestamp_ms, {stat_expr}, sv.interval_ms \
             FROM metric_instance mi \
             JOIN sample_value sv ON sv.instance_id = mi.id \
             WHERE mi.family_id = ?1 \
               AND sv.timestamp_ms >= ?2 AND sv.timestamp_ms <= ?3 \
               {label_filter} {exec_filter}\
             ORDER BY mi.id, sv.timestamp_ms"
        );

        let mut params: Vec<Value> = vec![
            Value::Integer(resolved.family_id),
            Value::Integer(start_ms),
            Value::Integer(end_ms),
        ];
        for m in &other_matchers {
            params.push(Value::Text(m.label.clone()));
            params.push(Value::Text(m.value.clone()));
        }

        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| DataSourceError::new(format!("prepare fetch: {e}")))?;

        // Stream rows, grouping by instance into Series. The
        // ORDER BY lets us batch contiguous rows of the same
        // instance.
        let mut rows = stmt
            .query(params_from_iter(params.iter()))
            .map_err(|e| DataSourceError::new(format!("query fetch: {e}")))?;
        let mut out: Vec<Stored> = Vec::new();
        let mut current_instance_id: Option<i64> = None;
        let mut current_samples: Vec<Sample> = Vec::new();
        let mut current_intervals: Vec<i64> = Vec::new();
        // Sub-1s rate warning state: track the minimum interval
        // observed for any `_rate` row across the whole query.
        // Emit a single summary warning post-fetch so a
        // multi-series query doesn't fan out one warning per
        // instance.
        let mut min_rate_interval_ms: Option<i64> = None;

        while let Some(row) = rows
            .next()
            .map_err(|e| DataSourceError::new(format!("step fetch: {e}")))?
        {
            let instance_id: i64 = row
                .get(0)
                .map_err(|e| DataSourceError::new(format!("row.get(0): {e}")))?;
            let timestamp_ms: i64 = row
                .get(1)
                .map_err(|e| DataSourceError::new(format!("row.get(1): {e}")))?;
            let value: f64 = row
                .get::<_, Option<f64>>(2)
                .map_err(|e| DataSourceError::new(format!("row.get(2): {e}")))?
                .unwrap_or(f64::NAN);
            let iv: i64 = row
                .get::<_, Option<i64>>(3)
                .map_err(|e| DataSourceError::new(format!("row.get(3): {e}")))?
                .unwrap_or(0);
            if resolved.is_rate && iv > 0 && iv < 1000 {
                min_rate_interval_ms = Some(min_rate_interval_ms.map(|m| m.min(iv)).unwrap_or(iv));
            }

            if Some(instance_id) != current_instance_id {
                if let Some(prev) = current_instance_id.take() {
                    out.push(Stored {
                        series: materialize_series(
                            conn,
                            prev,
                            &resolved.virtual_name,
                            std::mem::take(&mut current_samples),
                        )?,
                        intervals: std::mem::take(&mut current_intervals),
                    });
                }
                current_instance_id = Some(instance_id);
            }
            current_samples.push(Sample {
                timestamp_ms,
                value,
            });
            current_intervals.push(iv);
        }
        if let Some(iv) = min_rate_interval_ms {
            eprintln!(
                "warning: `{}` evaluated over samples with sub-1s windows \
                 (shortest seen: {iv}ms). Intervals are precisely measured \
                 (ms-resolution), so the numeric rate is honest — but a short \
                 window samples a brief slice of phase activity and is more \
                 susceptible to instantaneous noise (warmup, GC pause, single \
                 outlier op). For a steady-state view, prefer rate({}[30s]) or \
                 ensure the phase runs long enough to span ≥ 1 cadence window.",
                resolved.virtual_name,
                resolved.virtual_name.trim_end_matches("_rate"),
            );
        }
        if let Some(last) = current_instance_id {
            out.push(Stored {
                series: materialize_series(conn, last, &resolved.virtual_name, current_samples)?,
                intervals: current_intervals,
            });
        }
        Ok(out)
    }
}

mod catalog;
mod names;
mod phases;
mod regexp;
mod series;

pub use names::default_column_for_type;
use names::*;
use regexp::*;
pub use series::parse_labels_spec;
use series::*;

// Register the sqlite reader as a discoverable access backend so the
// MetricsQL engine (or any consumer) can locate it by scheme without a
// compile dep: `queryapi::provider("sqlite").open(db_path)`.
inventory::submit! {
    crate::queryapi::AccessProvider {
        scheme: "sqlite",
        open: |target| {
            SqliteDataSource::open(target)
                .map(|s| Box::new(s) as Box<dyn crate::queryapi::MetricAccess>)
        },
    }
}
