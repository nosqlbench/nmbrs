// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The unit a duration column of a report table is stored in, and the unit
//! it is displayed in.
//!
//! A table column is a MetricsQL expression. The renderer cannot reach the
//! metric registry, so the stored unit is read from the expression itself:
//!
//! - nmbrs's own time instruments (`cycles_servicetime_*`, the `result_*`
//!   stats, anything named `latency`, `duration`, `elapsed`, …) are
//!   nanoseconds;
//! - a metric whose name ends in `_ns`, `_us`, `_ms` or `_seconds` is in the
//!   unit its name states, and so is a statistic of it: a histogram
//!   `read_us` has the series `read_us_max`, `read_us_p99`, …, all in
//!   microseconds (`read_us_count` is a count, and not a duration);
//! - a whole expression divided by a bare `1000`, `1000000` or `1000000000`
//!   is a conversion its author wrote, so the value is that much coarser.
//!
//! The display unit is then chosen from the column's largest value, once the
//! values are understood in nanoseconds.

/// Nanoseconds in one unit of the value the expression yields, or `None`
/// when the expression is not a duration.
///
/// `avg(cycles_servicetime_p99)` is `1.0`; `max(insert_seconds)` is `1e9`;
/// `avg(cycles_servicetime_p99) / 1000000` is `1e6`.
pub(crate) fn duration_nanos_per_unit(expr: &str) -> Option<f64> {
    let lower = expr.to_ascii_lowercase();
    let (body, divisor) = split_authored_conversion(&lower);
    stored_nanos_per_unit(body).map(|base| base * divisor)
}

/// Split a trailing `/ 1000`, `/ 1000000` or `/ 1000000000` off an
/// expression: the rest, and the divisor (`1.0` when there is none).
///
/// Only a bare literal that divides the WHOLE expression counts. A divisor
/// in parentheses (`/ (1000 * (…))`) is part of a rate, not a unit
/// conversion.
fn split_authored_conversion(lower: &str) -> (&str, f64) {
    let trimmed = lower.trim_end();
    let digits = trimmed
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .count();
    let (head, literal) = trimmed.split_at(trimmed.len() - digits);
    let divisor = match literal {
        "1000" => 1e3,
        "1000000" => 1e6,
        "1000000000" => 1e9,
        _ => return (lower, 1.0),
    };
    let Some(body) = head.trim_end().strip_suffix('/') else {
        return (lower, 1.0);
    };
    let mut depth = 0i32;
    for c in body.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
    }
    if depth == 0 {
        (body, divisor)
    } else {
        (lower, 1.0)
    }
}

/// The endings by which a metric's name states the unit of its times,
/// and the nanoseconds in one of each.
const SUFFIXES: &[(&str, f64)] = &[("_ns", 1.0), ("_us", 1e3), ("_ms", 1e6), ("_seconds", 1e9)];

/// A metric's name without the unit it states: `phase_duration_ns` is
/// `phase_duration`. A name that states none is returned whole.
///
/// For a heading that shows the values in another unit, where the
/// stored one would contradict it (`phase duration ns (ms)`).
pub(crate) fn name_without_unit(name: &str) -> &str {
    SUFFIXES
        .iter()
        .find_map(|(suffix, _)| name.strip_suffix(suffix))
        .filter(|rest| !rest.is_empty())
        .unwrap_or(name)
}

/// Nanoseconds per unit of the metric the expression reads, before any
/// authored conversion.
fn stored_nanos_per_unit(lower: &str) -> Option<f64> {
    let tokens = || lower.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');

    // A unit stated in the metric's name outranks the name hints below:
    // `http_request_duration_seconds` is seconds, whatever "duration"
    // suggests.
    for tok in tokens() {
        let family = without_duration_stat(tok);
        for (suffix, nanos) in SUFFIXES {
            if family.ends_with(suffix) {
                return Some(*nanos);
            }
        }
    }

    const NAME_HINTS: &[&str] = &[
        "latency",
        "servicetime",
        "service_time",
        "duration",
        "elapsed",
        "responsetime",
        "response_time",
    ];
    if NAME_HINTS.iter().any(|h| lower.contains(h)) {
        return Some(1.0);
    }

    // SRD-91 outcome instruments: the `result_*` summaries record op service
    // time in nanoseconds, so their stat columns (`result_success_p99`,
    // `_mean`, …) are durations by contract. The bare `result_success` (a
    // count) and `_rate` (per second) are not.
    for tok in tokens() {
        if let Some(stat) = tok
            .strip_prefix("result_")
            .and_then(|t| t.rsplit('_').next())
        {
            let is_percentile = stat.len() >= 2
                && stat.starts_with('p')
                && stat[1..].chars().all(|c| c.is_ascii_digit());
            if is_percentile || matches!(stat, "mean" | "min" | "max" | "stddev" | "sum") {
                return Some(1.0);
            }
        }
    }
    None
}

/// A series name without the statistic a histogram or summary adds to its
/// family's name, when the statistic is in the family's own unit:
/// `read_us_p99` is `read_us`. A name with no such statistic is returned
/// as it is, and so is one whose statistic is not a duration
/// (`read_us_count`, `read_us_rate`).
fn without_duration_stat(series: &str) -> &str {
    let Some((family, stat)) = series.rsplit_once('_') else {
        return series;
    };
    let is_percentile =
        stat.len() >= 2 && stat.starts_with('p') && stat[1..].chars().all(|c| c.is_ascii_digit());
    if is_percentile || matches!(stat, "mean" | "min" | "max" | "stddev" | "sum") {
        family
    } else {
        series
    }
}

/// Display unit for a duration column: one unit for the whole column, so
/// its cells stay comparable and the unit is shown once, in the heading.
#[derive(Copy, Clone, Debug)]
pub(crate) struct TimeUnit {
    /// `s` / `ms` / `µs` / `ns`.
    pub(crate) symbol: &'static str,
    /// What a stored value is divided by to produce the displayed value.
    pub(crate) divisor: f64,
}

impl TimeUnit {
    /// The unit for a column of nanosecond values whose largest magnitude
    /// is `max_abs`.
    pub(crate) fn for_max_nanos(max_abs: f64) -> Self {
        let (symbol, divisor) = if max_abs >= 1e9 {
            ("s", 1e9)
        } else if max_abs >= 1e6 {
            ("ms", 1e6)
        } else if max_abs >= 1e3 {
            ("µs", 1e3)
        } else {
            ("ns", 1.0)
        };
        Self { symbol, divisor }
    }

    /// The unit for a column stored at `nanos_per_unit` nanoseconds per
    /// unit, whose largest stored magnitude is `max_abs`. The divisor
    /// applies to the stored value directly.
    pub(crate) fn for_column(nanos_per_unit: f64, max_abs: f64) -> Self {
        let unit = Self::for_max_nanos(max_abs * nanos_per_unit);
        Self {
            symbol: unit.symbol,
            divisor: unit.divisor / nanos_per_unit,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn for_max_nanos_picks_the_natural_scale() {
        assert_eq!(TimeUnit::for_max_nanos(2_500_000_000.0).symbol, "s");
        assert_eq!(TimeUnit::for_max_nanos(338_422_551.0).symbol, "ms");
        assert_eq!(TimeUnit::for_max_nanos(951_290.0).symbol, "µs");
        assert_eq!(TimeUnit::for_max_nanos(750.0).symbol, "ns");
        assert_eq!(TimeUnit::for_max_nanos(0.0).symbol, "ns");
    }

    #[test]
    fn the_canonical_time_names_are_nanoseconds() {
        for expr in [
            "avg(cycles_servicetime_mean) by (profile)",
            "avg(latency_p99) by (profile)",
            "avg(some_metric_ns)",
            "AVG(LATENCY_MEAN)",
        ] {
            assert_eq!(duration_nanos_per_unit(expr), Some(1.0), "{expr}");
        }
    }

    #[test]
    fn a_unit_in_the_metric_name_is_the_stored_unit() {
        assert_eq!(
            duration_nanos_per_unit("max(insert_seconds{phase=\"load\"})"),
            Some(1e9)
        );
        assert_eq!(duration_nanos_per_unit("avg(wait_ms)"), Some(1e6));
        assert_eq!(duration_nanos_per_unit("avg(wait_us)"), Some(1e3));
        // The stated unit outranks the "duration" name hint.
        assert_eq!(
            duration_nanos_per_unit("rate(http_request_duration_seconds[5m])"),
            Some(1e9)
        );
    }

    #[test]
    fn a_statistic_of_a_metric_is_in_the_metrics_unit() {
        assert_eq!(
            duration_nanos_per_unit("max(max_over_time(index_read_us_max[30d]))"),
            Some(1e3)
        );
        assert_eq!(duration_nanos_per_unit("avg(wait_ms_p99)"), Some(1e6));
        assert_eq!(duration_nanos_per_unit("sum(load_seconds_sum)"), Some(1e9));
        // A count of observations is not a duration, whatever the family
        // measures.
        assert_eq!(duration_nanos_per_unit("max(index_read_us_count)"), None);
        assert_eq!(duration_nanos_per_unit("max(index_read_us_rate)"), None);
    }

    #[test]
    fn an_authored_conversion_coarsens_the_unit() {
        assert_eq!(
            duration_nanos_per_unit("avg(cycles_servicetime_p99{phase=\"p\"}) by (conc) / 1000000"),
            Some(1e6)
        );
        assert_eq!(
            duration_nanos_per_unit("avg(cycles_servicetime_p99)/1000"),
            Some(1e3)
        );
        // A parenthesised divisor is a rate's denominator, not a conversion.
        assert_eq!(
            duration_nanos_per_unit("avg(latency_mean) / (1000 * rate(x[1m]))"),
            Some(1.0)
        );
        // Some other literal is arithmetic the author meant; the unit stands.
        assert_eq!(duration_nanos_per_unit("avg(latency_mean) / 3"), Some(1.0));
    }

    #[test]
    fn outcome_instrument_stats_are_durations() {
        // SRD-91: result_* summary stats are nanoseconds by contract.
        assert!(
            duration_nanos_per_unit(
                "max(max_over_time(result_success_p99{phase=\"x\"}[30d])) by (phase)"
            )
            .is_some()
        );
        assert!(duration_nanos_per_unit("avg(result_failure_mean)").is_some());
        // The bare counter and the per-second rate are not durations.
        assert!(duration_nanos_per_unit("max(last_over_time(result_success[30d]))").is_none());
        assert!(duration_nanos_per_unit("avg(avg_over_time(result_success_rate[30d]))").is_none());
        // recall_* stats are ratios, not times.
        assert!(duration_nanos_per_unit("avg(avg_over_time(recall_p50[30d])) by (r)").is_none());
    }

    #[test]
    fn dimensionless_columns_are_not_durations() {
        assert!(duration_nanos_per_unit("avg(recall_mean) by (profile)").is_none());
        assert!(duration_nanos_per_unit("count(rows_total)").is_none());
        assert!(duration_nanos_per_unit("max(connection_errors)").is_none());
    }

    /// The displayed value is the stored value in the display unit, whatever
    /// unit it was stored in.
    #[test]
    fn a_column_is_displayed_in_the_unit_its_values_reach() {
        // 1317 seconds of load, stored as seconds.
        let load = TimeUnit::for_column(1e9, 1317.0);
        assert_eq!(load.symbol, "s");
        assert_eq!(1317.0 / load.divisor, 1317.0);
        // 6.459 ms, already converted to milliseconds by the query.
        let probe = TimeUnit::for_column(1e6, 6.459);
        assert_eq!(probe.symbol, "ms");
        assert!((6.459 / probe.divisor - 6.459).abs() < 1e-9);
        // 5,103,000 ns, stored as nanoseconds.
        let raw = TimeUnit::for_column(1.0, 5_103_000.0);
        assert_eq!(raw.symbol, "ms");
        assert!((5_103_000.0 / raw.divisor - 5.103).abs() < 1e-9);
        // Half a millisecond stored as milliseconds reads in microseconds.
        let small = TimeUnit::for_column(1e6, 0.5);
        assert_eq!(small.symbol, "µs");
        assert!((0.5 / small.divisor - 500.0).abs() < 1e-9);
    }
}
