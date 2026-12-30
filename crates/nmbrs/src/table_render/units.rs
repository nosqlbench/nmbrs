// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! What can be read about a column's values from its expression and
//! its name, and the forms a number is written in: the facts
//! [`super::shown`] decides a column's presentation from.

/// Render a measurement at four significant digits, without trailing noise.
///
/// Fixed decimals were the wrong tool: `{:.4}` renders a count of two segments
/// as `2.0000` and a completion of 99.88% as `99.8788`, spending four digits on
/// precision the measurement does not have and burying the magnitude that does
/// matter. Significant digits track the value instead of the format string —
/// `2`, `99.88`, `0.3410`, `124.5`.
///
/// Whole numbers render without a decimal point at all, so a count reads as a
/// count.
pub(crate) fn format_sig(v: f64) -> String {
    if !v.is_finite() {
        return "-".to_string();
    }
    if v == 0.0 {
        return "0".to_string();
    }
    // An exact integer is a count (or has been rounded to one) — never dress it
    // up with a fractional part it does not have.
    if v.fract() == 0.0 && v.abs() < 1e15 {
        return format!("{v:.0}");
    }
    const SIG: i32 = 4;
    let magnitude = v.abs().log10().floor() as i32;
    // Digits after the point that leave SIG significant ones. Clamped at 0 so a
    // large value never grows a fractional tail, and at 6 so a very small one
    // does not run away.
    let decimals = (SIG - 1 - magnitude).clamp(0, 6) as usize;
    let rendered = format!("{v:.decimals$}");
    // Trim the zeros that rounding leaves behind (`0.3410` stays, `2.5000`
    // becomes `2.5`), but never leave a bare trailing point.
    if rendered.contains('.') {
        let trimmed = rendered.trim_end_matches('0').trim_end_matches('.');
        return trimmed.to_string();
    }
    rendered
}

/// A value already expressed in SECONDS, written as a clock.
///
/// The duration machinery below assumes nanoseconds (nmbrs metrics are nanos by
/// convention), but a difference of two `t*_over_time` moments is seconds. Left
/// to the SI scale such a column reads "2.00 (K)" — kiloseconds, which is
/// arithmetically right and useless to a human watching a compaction.
/// Elapsed time is written as a clock, not as a scaled number.
///
/// "4.50 (min)" asks the reader to convert; a scale that changes with the
/// column's magnitude asks them to check the heading first, and one tier at
/// "0.50 (min)" beside another at "4.50 (min)" hides that these are 30 seconds
/// and 4½ minutes. `HH:MM:SS` is unambiguous, sorts correctly, and every row
/// carries the same shape.
pub(crate) fn format_hms(total_seconds: f64) -> String {
    if !total_seconds.is_finite() || total_seconds < 0.0 {
        return "-".to_string();
    }
    let secs = total_seconds.round() as u64;
    format!(
        "{:02}:{:02}:{:02}",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

/// Whether a column's value is a DURATION in seconds: a moment arithmetic'd
/// against another moment. `is_timestamp_query` rejects these as not-a-moment;
/// this catches what that rejection leaves behind.
pub(crate) fn is_seconds_domain_query(expr: &str) -> bool {
    let lower = expr.to_ascii_lowercase();

    // Rule 2 — an explicit millisecond→second conversion: the whole expression
    // divided by a bare literal 1000. Narrow on purpose. `live_bytes_per_ms`
    // also contains "1000", but as `/ (1000 * (…))` — a parenthesised divisor,
    // not a trailing literal — so it stays a rate, which is the distinction the
    // rest of this function exists to protect.
    if let Some(head) = lower.trim_end().strip_suffix("1000") {
        let head = head.trim_end();
        if let Some(before) = head.strip_suffix('/') {
            let mut depth = 0i32;
            for c in before.chars() {
                match c {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
            }
            if depth == 0 {
                return true;
            }
        }
    }

    const MOMENT_FNS: &[&str] = &[
        "tfirst_over_time",
        "tlast_over_time",
        "tlast_change_over_time",
    ];
    if !MOMENT_FNS.iter().any(|f| lower.contains(f)) {
        return false;
    }
    // Seconds come from SUBTRACTING one moment from another. A rate that merely
    // DIVIDES by such a difference is not itself a duration — it carries the
    // units of its numerator, and labelling one "(h)" because the elapsed time
    // appears in its denominator turns bytes-per-millisecond into hours.
    // Unwrap whole-expression parens first so `(tlast(...) - tfirst(...))`
    // classifies the same as its bare form.
    let mut depth = 0i32;
    for c in strip_outer_parens(lower.trim()).chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            '-' if depth == 0 => return true,
            _ => {}
        }
    }
    false
}

/// Whether a column's name already ends in the unit it is displayed
/// in: `p99_ms` for `ms`, `load_s` or `load_seconds` for `s`,
/// `wait_us` for `µs`.
pub(crate) fn name_states_unit(name: &str, symbol: &str) -> bool {
    let suffixes: &[&str] = match symbol {
        "s" => &["_s", "_sec", "_secs", "_seconds"],
        "ms" => &["_ms", "_millis"],
        "µs" => &["_us", "_micros"],
        "ns" => &["_ns", "_nanos"],
        _ => &[],
    };
    let lower = name.to_ascii_lowercase();
    suffixes.iter().any(|suffix| lower.ends_with(suffix))
}

/// A magnitude shared by every cell in one column.
///
/// Chosen from the column's largest value and then applied to ALL of its rows,
/// so the rows stay comparable at a glance: a column of byte counts reads
/// 0.49 / 2.45 / 19.59 under a `G` heading, not 489170772 beside 19594373133
/// where the eye has to count digits to see which is bigger. Mixing magnitudes
/// within a column would defeat that, which is why the scale is a property of
/// the column rather than of each value.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct SiScale {
    pub(crate) symbol: &'static str,
    pub(crate) divisor: f64,
}

impl SiScale {
    /// The prefix for a column of cells: the one its smallest non-zero
    /// magnitude reaches, so every cell reads as at least 1 in it.
    /// A column whose smallest value is under a thousand is not scaled.
    pub(crate) fn for_cells(cells: impl Iterator<Item = f64>) -> Option<Self> {
        let min_nonzero_abs = cells
            .filter(|v| v.is_finite() && *v != 0.0)
            .fold(f64::INFINITY, |m, v| m.min(v.abs()));
        Self::for_max(min_nonzero_abs)
    }

    fn for_max(max_abs: f64) -> Option<Self> {
        // Below a thousand there is nothing to gain: the number is already
        // readable and a suffix would only add a decimal point.
        if !max_abs.is_finite() {
            None
        } else if max_abs >= 1e12 {
            Some(Self {
                symbol: "T",
                divisor: 1e12,
            })
        } else if max_abs >= 1e9 {
            Some(Self {
                symbol: "G",
                divisor: 1e9,
            })
        } else if max_abs >= 1e6 {
            Some(Self {
                symbol: "M",
                divisor: 1e6,
            })
        } else if max_abs >= 1e3 {
            Some(Self {
                symbol: "K",
                divisor: 1e3,
            })
        } else {
            None
        }
    }
}

/// Whether a column's value is a MOMENT rather than a quantity.
///
/// `tfirst_over_time` / `tlast_over_time` return Unix seconds, so the duration
/// heuristics below would happily label them "s" and print 1785…  as a magnitude.
/// A moment needs formatting as a clock time instead, and this test has to run
/// first because such a query also matches the `_seconds` suffix rule.
pub(crate) fn is_timestamp_query(expr: &str) -> bool {
    let lower = expr.to_ascii_lowercase();
    // Every MetricsQL `t*_over_time` returns a moment, so match the family rather
    // than listing members: `tlast_change_over_time` is not a substring of
    // `tlast_over_time` and was silently rendering as a raw epoch float.
    const MOMENT_FNS: &[&str] = &[
        "tfirst_over_time",
        "tlast_over_time",
        "tlast_change_over_time",
    ];
    if !MOMENT_FNS.iter().any(|f| lower.contains(f)) {
        return false;
    }
    // Only a BARE timestamp rollup is a moment. `tlast - tfirst` is an elapsed
    // duration and must scale like one; formatting it as a clock time turns
    // "5h25m of compaction" into a date in 1970. Any top-level arithmetic means
    // the value is derived, so look for an operator outside parentheses —
    // after unwrapping redundant whole-expression parens, which otherwise
    // hide the arithmetic at depth 1 (`(tlast(...) - tfirst(...))` is still
    // a duration).
    let mut depth = 0i32;
    for c in strip_outer_parens(lower.trim()).chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            '+' | '-' | '*' | '/' if depth == 0 => return false,
            _ => {}
        }
    }
    true
}

/// Strip paren pairs that wrap the ENTIRE expression, so depth-0
/// operator scans see through `(a - b)`. Only a pair whose opener
/// matches the final char is removed — `(a) - (b)` is untouched.
fn strip_outer_parens(mut s: &str) -> &str {
    while s.starts_with('(') && s.ends_with(')') {
        let mut depth = 0i32;
        let mut wraps_whole = true;
        for (i, c) in s.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 && i != s.len() - 1 {
                        wraps_whole = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if !wraps_whole {
            break;
        }
        s = s[1..s.len() - 1].trim();
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moment_classifiers_see_through_whole_expression_parens() {
        // A wrapped moment difference is still a DURATION, not a moment —
        // without the unwrap it rendered as a UTC date.
        let wrapped = "(max(tlast_over_time(x{p=\"a\"}[1d])) by (p) - \
                       min(tfirst_over_time(x{p=\"a\"}[1d])) by (p))";
        assert!(
            !is_timestamp_query(wrapped),
            "wrapped difference is not a moment"
        );
        assert!(
            is_seconds_domain_query(wrapped),
            "wrapped difference is seconds"
        );
        // A wrapped BARE rollup stays a moment.
        assert!(is_timestamp_query("(tlast_over_time(x[1d]))"));
        // Adjacent groups are not whole-expression wrapping.
        assert_eq!(strip_outer_parens("(a) - (b)"), "(a) - (b)");
        assert_eq!(strip_outer_parens("((a - b))"), "a - b");
    }

    /// One magnitude per column, chosen from that column's largest value, so rows
    /// stay comparable without counting digits.
    #[test]
    fn si_scale_is_per_column_not_per_value() {
        assert_eq!(SiScale::for_max(19_594_373_133.0).unwrap().symbol, "G");
        assert_eq!(SiScale::for_max(489_170_772.0).unwrap().symbol, "M");
        assert_eq!(SiScale::for_max(23_187.0).unwrap().symbol, "K");
        // Small enough to read as-is — a suffix would only add a decimal point.
        assert!(SiScale::for_max(999.0).is_none());
        assert!(SiScale::for_max(0.0).is_none());
        // A column's smallest values ride the column's scale, not their own:
        // 489170772 in a column topping 19.6G shows as 0.49, not 489.17M.
        let col = SiScale::for_max(19_594_373_133.0).unwrap();
        assert_eq!(format!("{:.2}", 489_170_772.0 / col.divisor), "0.49");
    }

    /// A value already in seconds needs a time scale, not an SI one: the duration
    /// machinery elsewhere assumes nanoseconds, and SI alone renders a compaction
    /// that has run 2000 seconds as "2.00 (K)" — kiloseconds.
    /// A prefix is used only when every cell reads as at least 1 in it.
    #[test]
    fn a_column_is_scaled_by_its_smallest_value() {
        // 232 QPS at one level and 5796 at another: unscaled, not
        // `0.232 K` beside `5.796 K`.
        assert!(SiScale::for_cells([232.4, 5796.0].into_iter()).is_none());
        assert_eq!(
            SiScale::for_cells([12_000.0, 480_000.0].into_iter())
                .unwrap()
                .symbol,
            "K"
        );
        // A zero cell does not hold the whole column unscaled.
        assert_eq!(
            SiScale::for_cells([0.0, 2_000_000.0, 3_500_000.0].into_iter())
                .unwrap()
                .symbol,
            "M"
        );
        assert!(SiScale::for_cells(std::iter::empty()).is_none());
    }

    /// A column named for the unit it is displayed in shows it once.
    #[test]
    fn a_unit_in_the_column_name_is_not_repeated() {
        assert!(name_states_unit("serial_p99_ms", "ms"));
        assert!(name_states_unit("load_duration_s", "s"));
        assert!(name_states_unit("insert_seconds", "s"));
        assert!(name_states_unit("wait_us", "µs"));
        // Displayed in another unit than the name states: the unit shows.
        assert!(!name_states_unit("serial_p99_ms", "µs"));
        assert!(!name_states_unit("latency", "ms"));
        // `_s` is a suffix, not any trailing `s`.
        assert!(!name_states_unit("rows", "s"));
    }

    #[test]
    fn seconds_domain_columns_scale_as_time() {
        // A clock, not a scaled number: "4.50 (min)" makes the reader convert, and
        // a magnitude that shifts with the column hides that 0.50 and 4.50 are
        // 30 seconds and 4 and a half minutes.
        assert_eq!(format_hms(7_200.0), "02:00:00");
        assert_eq!(format_hms(2_080.0), "00:34:40");
        assert_eq!(format_hms(45.0), "00:00:45");
        assert_eq!(format_hms(0.0), "00:00:00");
        assert_eq!(format_hms(f64::NAN), "-");

        // A difference of two moments IS a duration.
        assert!(is_seconds_domain_query(
            "max(tlast_over_time(x[7d])) - on() group_right() min(tfirst_over_time(y[7d])) by (p)"
        ));
        // A rate that divides BY that difference is not: it keeps its numerator's
        // units, and calling it "(h)" turned bytes-per-ms into hours.
        assert!(!is_seconds_domain_query(
            "max(bytes) by (p) / (1000 * (max(tlast_over_time(x[7d])) - on() group_right() min(tfirst_over_time(y[7d])) by (p)))"
        ));
        // A bare moment is neither — it is an instant, handled as a timestamp.
        assert!(!is_seconds_domain_query(
            "min(tfirst_over_time(x[7d])) by (p)"
        ));
        assert!(is_timestamp_query("min(tfirst_over_time(x[7d])) by (p)"));
    }
}
