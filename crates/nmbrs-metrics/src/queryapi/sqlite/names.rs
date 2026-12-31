// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A queried name resolved to a stored family and the column that
//! holds it: a family by its own name, or a family and a statistic
//! suffix (`latency_p99`, `gauge_max`).

use super::*;

/// Lookup result for `__name__` resolution.
pub(super) struct ResolvedName {
    pub(super) family_id: i64,
    /// Virtual name as the user wrote it (e.g. `latency_p99`).
    /// Re-applied as `__name__` on every result series so the
    /// downstream evaluator sees the name it queried for.
    pub(super) virtual_name: String,
    /// Full SQL expression that produces the sample's value
    /// from a `sample_value` row aliased as `sv`. For native
    /// columns this is `sv.<col>`; the synthetic `_rate`
    /// suffix uses a derived expression that blends `count`
    /// and `interval_ms` so single-snapshot counters yield a
    /// useful per-second value without needing PromQL's
    /// `rate([window])` (which requires ≥2 samples).
    pub(super) stat_expr: &'static str,
    /// `true` when the resolved name carries the synthetic
    /// `_rate` suffix. Used by [`fetch`](super::SqliteDataSource::fetch) to project
    /// `sv.interval_ms` alongside the value column and warn
    /// when any sample's interval is below 1s — a `_rate`
    /// computation over a sub-second window quantizes
    /// heavily (a 50ms sample of a counter that counted N
    /// items gives `N × 20 ops/sec` granularity), and
    /// operators rarely want that quietly.
    pub(super) is_rate: bool,
}

/// Try to resolve a metric name to a (family, stat-expr)
/// pair. The lookup tries the bare name first (for
/// counter/gauge/summary families with no suffix), then —
/// if no family is found — strips a known stat suffix and
/// tries again (the summary-suffix convention).
pub(super) fn resolve_family(
    conn: &Connection,
    name: &str,
) -> Result<Option<ResolvedName>, DataSourceError> {
    // Bare-name lookup: matches counter / gauge / summary
    // families whose name equals the query verbatim.
    if let Some((family_id, family_type)) = lookup_family(conn, name)? {
        let stat_expr = default_column_for_type(&family_type);
        return Ok(Some(ResolvedName {
            family_id,
            virtual_name: name.to_string(),
            stat_expr,
            is_rate: false,
        }));
    }
    // Suffix lookup: `<family>_<stat>` against summary,
    // histogram, counter or gauge-with-count families. The
    // suffix list is closed and ordered longest-first so
    // `_p999` is preferred over `_p9`.
    //
    // Each suffix lists which family types it applies to:
    // `_p99` only makes sense on summary/histogram (with a
    // p99 column); `_rate` makes sense on anything with a
    // `count` column (counters, summaries, histograms).
    for suffix in STAT_SUFFIXES {
        if let Some(stripped) = name.strip_suffix(suffix.text)
            && let Some((family_id, family_type)) = lookup_family(conn, stripped)?
            && suffix.applies_to(&family_type)
        {
            return Ok(Some(ResolvedName {
                family_id,
                virtual_name: name.to_string(),
                stat_expr: suffix.expr,
                is_rate: suffix.text == "_rate",
            }));
        }
    }
    Ok(None)
}

pub(super) fn lookup_family(
    conn: &Connection,
    name: &str,
) -> Result<Option<(i64, String)>, DataSourceError> {
    conn.query_row(
        "SELECT id, type FROM metric_family WHERE name = ?1",
        rusqlite::params![name],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
    )
    .optional()
    .map_err(|e| DataSourceError::new(format!("family lookup: {e}")))
}

/// Default expression for a family type's bare-name value.
/// Returns a SQL fragment that reads from `sv.*` columns;
/// the suffix lookup overrides this when the user names a
/// specific stat.
pub fn default_column_for_type(family_type: &str) -> &'static str {
    match family_type {
        // Counters: cumulative observation total.
        "counter" => "sv.count",
        // Gauges: instantaneous reading.
        "gauge" => "sv.mean",
        // Summaries: bare name returns observation count;
        // suffixes route to specific stat columns
        // (`_sum` → sum, `_p99` → p99, etc.).
        "summary" => "sv.count",
        // Histograms (bucketed): bare name returns the
        // cumulative count column. Bucket samples are
        // distinguished via the `le` label, not via the
        // metric name; selectors typically look like
        // `latency_bucket{le="0.5"}`. The `_bucket` suffix
        // resolves to the same `count` column, while
        // `_sum` and `_count` siblings resolve through the
        // STAT_SUFFIXES table.
        "histogram" => "sv.count",
        // GaugeHistogram: identical schema shape to
        // Histogram; the type label tells consumers
        // (metricsql evaluator) to allow non-monotonic
        // buckets.
        "gaugehistogram" => "sv.count",
        // Info: always-1 metric whose data lives in its
        // labels.
        "info" => "sv.count",
        // StateSet: one series per state, value 0 or 1
        // indicating whether the state is active. Stored
        // in the `mean` column (gauge convention).
        "stateset" => "sv.mean",
        // Unknown / OpenMetrics fallback: treat as gauge
        // (mean column). Defensive — any type tag we don't
        // explicitly recognise returns the mean column so
        // the query at least produces something rather
        // than empty.
        "unknown" => "sv.mean",
        _ => "sv.mean", // Same fallback for non-spec types.
    }
}

/// Closed table of stat-name suffixes. Order matters
/// only insofar as `strip_suffix` matches the longest first
/// would — Rust's `str::strip_suffix` is exact; we just
/// iterate in the natural order.
pub(super) struct StatSuffix {
    pub(super) text: &'static str,
    /// SQL expression read from `sv.*` columns. For native
    /// columns this is `sv.<col>`; the synthetic `_rate`
    /// derives `(count * 1000.0 / interval_ms)` so per-sample
    /// counters yield a per-second rate without needing a
    /// range vector.
    pub(super) expr: &'static str,
    /// Family-type predicate. Returns true if the suffix can
    /// be applied to a family of the given type. Percentile
    /// stats only make sense on histograms; `_rate` makes
    /// sense on anything with a `count` column.
    pub(super) applies_to_fn: fn(&str) -> bool,
}

impl StatSuffix {
    fn applies_to(&self, family_type: &str) -> bool {
        (self.applies_to_fn)(family_type)
    }
}

pub(super) fn applies_summary(t: &str) -> bool {
    matches!(t, "summary" | "histogram" | "gaugehistogram")
}

pub(super) fn applies_gauge(t: &str) -> bool {
    t == "gauge"
}

pub(super) fn applies_counted(t: &str) -> bool {
    // Anything with a `count` column on `sample_value`. The
    // openmetrics types that fall in here: counter, summary,
    // histogram (bucketed), info. A gauge's `count` is how many
    // observations its window held, not a running total, so a rate
    // of it means nothing.
    matches!(
        t,
        "counter" | "summary" | "histogram" | "gaugehistogram" | "info"
    )
}

pub(super) fn applies_any(_t: &str) -> bool {
    // Every `sample_value` row carries `interval_ms` regardless of
    // family type — the accumulated window this sample covers.
    true
}

pub(super) const STAT_SUFFIXES: &[StatSuffix] = &[
    // A gauge's window statistics (SRD-42): the least, the greatest
    // and the mean of the observations in the sample's window, and
    // how many there were. A store written before gauges kept them
    // has NULL there, and the three read as the gauge's value.
    StatSuffix {
        text: "_min",
        expr: "COALESCE(sv.min, sv.mean)",
        applies_to_fn: applies_gauge,
    },
    StatSuffix {
        text: "_max",
        expr: "COALESCE(sv.max, sv.mean)",
        applies_to_fn: applies_gauge,
    },
    StatSuffix {
        text: "_mean",
        expr: "COALESCE(sv.sum / NULLIF(sv.count, 0), sv.mean)",
        applies_to_fn: applies_gauge,
    },
    StatSuffix {
        text: "_count",
        expr: "sv.count",
        applies_to_fn: applies_gauge,
    },
    StatSuffix {
        text: "_p999",
        expr: "sv.p999",
        applies_to_fn: applies_summary,
    },
    StatSuffix {
        text: "_p99",
        expr: "sv.p99",
        applies_to_fn: applies_summary,
    },
    StatSuffix {
        text: "_p98",
        expr: "sv.p98",
        applies_to_fn: applies_summary,
    },
    StatSuffix {
        text: "_p95",
        expr: "sv.p95",
        applies_to_fn: applies_summary,
    },
    StatSuffix {
        text: "_p90",
        expr: "sv.p90",
        applies_to_fn: applies_summary,
    },
    StatSuffix {
        text: "_p75",
        expr: "sv.p75",
        applies_to_fn: applies_summary,
    },
    StatSuffix {
        text: "_p50",
        expr: "sv.p50",
        applies_to_fn: applies_summary,
    },
    StatSuffix {
        text: "_count",
        expr: "sv.count",
        applies_to_fn: applies_summary,
    },
    StatSuffix {
        text: "_sum",
        expr: "sv.sum",
        applies_to_fn: applies_summary,
    },
    StatSuffix {
        text: "_min",
        expr: "sv.min",
        applies_to_fn: applies_summary,
    },
    StatSuffix {
        text: "_max",
        expr: "sv.max",
        applies_to_fn: applies_summary,
    },
    StatSuffix {
        text: "_mean",
        expr: "sv.mean",
        applies_to_fn: applies_summary,
    },
    StatSuffix {
        text: "_stddev",
        expr: "sv.stddev",
        applies_to_fn: applies_summary,
    },
    // Synthetic per-second rate. Counters are stored CUMULATIVE
    // (Prometheus/VM-schematic, see the cumulative-counter note), so the
    // per-window rate is the increase since the previous sample over its
    // interval: `(count − LAG(count)) * 1000 / interval_ms`. `COALESCE`
    // treats the series start (no predecessor) as 0, so a phase that
    // produced exactly one cadence snapshot still gives
    // `total / phase_duration_seconds` — the per-phase throughput — and
    // multi-sample series give each window's true per-second increase.
    // `NULLIF` guards div-by-zero when interval_ms is 0.
    // (Histograms keep a per-window `count`; aligning histogram counts to
    // cumulative is a separate follow-on — `_rate` over a histogram is
    // not a supported path.)
    StatSuffix {
        text: "_rate",
        expr: "((CAST(sv.count AS REAL) \
                - COALESCE(LAG(CAST(sv.count AS REAL)) \
                    OVER (PARTITION BY sv.instance_id ORDER BY sv.timestamp_ms), 0)) \
               * 1000.0 / NULLIF(sv.interval_ms, 0))",
        applies_to_fn: applies_counted,
    },
    // Synthetic active-window length. Every sample records the wall
    // clock its window accumulated (`interval_ms`), so
    // `sum_over_time(F_interval_ns[…])` is a series' total ACTIVE
    // time — exact even for the single close-flush sample a
    // sub-cadence phase leaves behind, where first/last timestamp
    // arithmetic degenerates to zero. Exposed in nanoseconds to
    // match the ecosystem's raw-ns + display-scaling convention
    // (`TimeUnit::for_max_nanos`); precision is honest to the
    // stored millisecond.
    StatSuffix {
        text: "_interval_ns",
        expr: "(CAST(sv.interval_ms AS REAL) * 1000000.0)",
        applies_to_fn: applies_any,
    },
];
