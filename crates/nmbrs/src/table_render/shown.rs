// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! How the values of one expression are printed (SRD-116 §2).
//!
//! One decision is made for a whole column: its unit and its scale
//! are chosen over all of its values and shown once, in the heading,
//! so that its cells stay comparable. A `stat` and a value quoted in
//! text are a column of one value and take the same decision.
//!
//! The decision comes from what the author declared (`unit`,
//! `stored`, `scale`, `precision`) and, where they declared nothing,
//! from what can be read from the expression: a moment is printed as
//! a clock time, a duration in the unit its values reach, a
//! difference of moments as `h:m:s`, and anything else as a number
//! with a prefix when every value is large enough to carry one.

use nmbrs_workload::report::present::{Presentation, Scale};

use super::units::{
    SiScale, format_hms, format_sig, is_seconds_domain_query, is_timestamp_query, name_states_unit,
};
use crate::time_unit::{TimeUnit, duration_nanos_per_unit};

/// What a value is printed as.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Form {
    /// A moment, as a UTC clock time.
    Clock,
    /// A span of seconds, as `hh:mm:ss`.
    Hms,
    /// A number: the stored value over `divisor`.
    Number { divisor: f64 },
}

/// The decision for one column's values.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Shown {
    form: Form,
    /// The unit shown once in the heading, or after a lone value.
    unit: Option<String>,
    precision: Option<usize>,
    /// Thousands separators in the integer part: `scale: none`, and
    /// a time in a declared unit.
    group_digits: bool,
}

impl Shown {
    /// Decide how the values of `expr` are printed.
    ///
    /// `values` are every value the column holds, across all of its
    /// rows. A time `unit` whose stored unit can be read neither from
    /// the expression nor from `stored:` is an error: the conversion
    /// is never assumed.
    pub(crate) fn resolve(
        name: &str,
        expr: &str,
        present: &Presentation,
        values: &[f64],
    ) -> Result<Self, String> {
        let precision = present.precision;
        let group_digits = present.scale == Scale::None;
        let stored_nanos = present
            .stored
            .map(|u| u.nanos())
            .or_else(|| duration_nanos_per_unit(expr));

        // A declared time unit: convert from the stored unit.
        if let Some(unit) = present.time_unit() {
            if let Scale::Prefix(p) = present.scale {
                return Err(format!(
                    "`scale: {}` beside `unit: {}`: a time unit is its own scale",
                    p.symbol(),
                    unit.symbol()
                ));
            }
            let stored = stored_time_nanos(expr, present).ok_or_else(|| {
                format!(
                    "`unit: {}` is a time unit, and the unit the expression yields cannot \
                         be read from it; say which with `stored:` (ns, us, ms or s)",
                    unit.symbol()
                )
            })?;
            // A time in a declared unit is never rescaled, so a long
            // one is a long number: 1,492 ms. Its digits are grouped
            // as a whole number's are under `scale: none`.
            return Ok(Self {
                form: Form::Number {
                    divisor: unit.nanos() / stored,
                },
                unit: Some(unit.symbol().to_string()),
                precision,
                group_digits: true,
            });
        }

        // A declared label: the number is scaled, the label is not
        // converted.
        if let Some(label) = present.unit.as_deref() {
            let (divisor, prefix) = number_scale(present.scale, values);
            return Ok(Self {
                form: Form::Number { divisor },
                unit: Some(match prefix {
                    Some(p) => format!("{p} {label}"),
                    None => label.to_string(),
                }),
                precision,
                group_digits,
            });
        }

        // Nothing declared: read the expression.
        if is_timestamp_query(expr) {
            return Ok(Self {
                form: Form::Clock,
                unit: Some("UTC".to_string()),
                precision,
                group_digits: false,
            });
        }
        if present.scale == Scale::None {
            return Ok(Self {
                form: Form::Number { divisor: 1.0 },
                unit: None,
                precision,
                group_digits,
            });
        }
        if let Some(nanos_per_unit) = stored_nanos {
            let max_abs = values.iter().fold(0.0_f64, |m, v| m.max(v.abs()));
            let unit = TimeUnit::for_column(nanos_per_unit, max_abs);
            return Ok(Self {
                form: Form::Number {
                    divisor: unit.divisor,
                },
                unit: Some(unit.symbol.to_string()),
                precision,
                group_digits,
            });
        }
        if is_seconds_domain_query(expr) {
            return Ok(Self {
                form: Form::Hms,
                unit: Some("h:m:s".to_string()),
                precision,
                group_digits: false,
            });
        }
        // Percentages are already human-sized, and a `K` on a percent
        // column reads as an error.
        let name_l = name.to_ascii_lowercase();
        let dimensionless =
            name_l.contains("pct") || name_l.contains("percent") || name_l.contains("ratio");
        let (divisor, prefix) = if dimensionless && present.scale == Scale::Auto {
            (1.0, None)
        } else {
            number_scale(present.scale, values)
        };
        Ok(Self {
            form: Form::Number { divisor },
            unit: prefix.map(str::to_string),
            precision,
            group_digits,
        })
    }

    /// One value as a table cell. A value that is absent is `-`.
    ///
    /// `grouped` is whether this destination takes thousands
    /// separators at all: a CSV cell never does, whatever the column
    /// declared.
    pub(crate) fn cell(&self, value: Option<f64>, grouped: bool) -> String {
        let Some(v) = value else {
            return "-".to_string();
        };
        match self.form {
            Form::Clock => nmbrs_runtime::session::format_utc_short(v),
            Form::Hms => format_hms(v),
            Form::Number { divisor } => {
                let x = v / divisor;
                let text = match self.precision {
                    Some(p) => format!("{x:.p$}"),
                    None => format_sig(x),
                };
                if grouped && self.group_digits {
                    group_thousands(&text)
                } else {
                    text
                }
            }
        }
    }

    /// One value on its own, in a sentence or a tile: the number,
    /// then its unit (`6.46 ms`).
    pub(crate) fn lone(&self, value: f64) -> String {
        let number = self.cell(Some(value), true);
        match (&self.unit, self.form) {
            // A clock time and a span carry their own shape.
            (_, Form::Clock | Form::Hms) | (None, _) => number,
            (Some(unit), Form::Number { .. }) => format!("{number} {unit}"),
        }
    }

    /// What a stored value is divided by to give the displayed one,
    /// and the unit the result is in: for a plot's axis, which shows
    /// many values against one unit (SRD-116 §5). `None` for a clock
    /// time or a span, which are not a number over a divisor.
    pub(crate) fn divisor_and_unit(&self) -> Option<(f64, Option<&str>)> {
        match self.form {
            Form::Number { divisor } => Some((divisor, self.unit.as_deref())),
            Form::Clock | Form::Hms => None,
        }
    }

    /// The unit a heading shows beside `title`, once.
    ///
    /// `from_name` is whether the title is the column's own name (a
    /// column with no `title`). A name that already ends in the unit
    /// it is displayed in (`serial_p99_ms`, in ms) does not get it a
    /// second time.
    pub(crate) fn heading_unit(&self, title: &str, from_name: bool) -> Option<&str> {
        self.unit
            .as_deref()
            .filter(|unit| !(from_name && name_states_unit(title, unit)))
    }
}

/// Nanoseconds in one unit of the times `expr` yields: what `stored`
/// says, else what the expression's own names say. `None` when neither
/// says, and a conversion to a time unit is then refused, never assumed.
pub(crate) fn stored_time_nanos(expr: &str, present: &Presentation) -> Option<f64> {
    present
        .stored
        .map(|u| u.nanos())
        .or_else(|| duration_nanos_per_unit(expr))
        .or_else(|| is_seconds_domain_query(expr).then_some(1e9))
}

/// The divisor and the prefix a number column is shown in.
fn number_scale(scale: Scale, values: &[f64]) -> (f64, Option<&'static str>) {
    match scale {
        Scale::None => (1.0, None),
        Scale::Prefix(p) => (p.divisor(), Some(p.symbol())),
        Scale::Auto => match SiScale::for_cells(values.iter().copied()) {
            Some(si) => (si.divisor, Some(si.symbol)),
            None => (1.0, None),
        },
    }
}

/// `1234567.5` as `1,234,567.5`. The sign and the fraction are kept
/// as they are.
fn group_thousands(text: &str) -> String {
    let (sign, rest) = match text.strip_prefix('-') {
        Some(r) => ("-", r),
        None => ("", text),
    };
    let (int, frac) = match rest.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (rest, None),
    };
    if int.len() <= 3 || !int.chars().all(|c| c.is_ascii_digit()) {
        return text.to_string();
    }
    let mut grouped = String::with_capacity(int.len() + int.len() / 3);
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    match frac {
        Some(f) => format!("{sign}{grouped}.{f}"),
        None => format!("{sign}{grouped}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A column's heading as one line: its title, then its unit.
    fn heading(shown: &Shown, title: &str, from_name: bool) -> String {
        match shown.heading_unit(title, from_name) {
            Some(unit) => format!("{title} ({unit})"),
            None => title.to_string(),
        }
    }
    use nmbrs_workload::report::present::Presentation;

    fn present(fields: &[(&str, &str)]) -> Presentation {
        let mut p = Presentation::default();
        for (k, v) in fields {
            assert_eq!(p.set(k, v), Ok(true), "{k}: {v}");
        }
        p
    }

    #[test]
    fn a_time_unit_converts_from_the_unit_the_expression_states() {
        // Nanoseconds by name; shown in milliseconds, two places.
        let s = Shown::resolve(
            "p99",
            "avg(cycles_servicetime_p99{phase=\"serial\"})",
            &present(&[("unit", "ms"), ("precision", "2")]),
            &[6_460_000.0],
        )
        .unwrap();
        assert_eq!(s.cell(Some(6_460_000.0), true), "6.46");
        assert_eq!(heading(&s, "Serial p99", false), "Serial p99 (ms)");
        assert_eq!(s.lone(6_460_000.0), "6.46 ms");
    }

    #[test]
    fn an_authored_division_is_still_read_correctly() {
        // The query already divides nanoseconds down to milliseconds.
        let s = Shown::resolve(
            "p99_ms",
            "avg(cycles_servicetime_p99) / 1000000",
            &present(&[("unit", "ms")]),
            &[6.46],
        )
        .unwrap();
        assert_eq!(s.cell(Some(6.46), true), "6.46");
        // The name states the unit, so the heading does not repeat it.
        assert_eq!(heading(&s, "p99_ms", true), "p99_ms");
        assert_eq!(heading(&s, "Serial p99", false), "Serial p99 (ms)");
    }

    #[test]
    fn a_time_unit_with_no_readable_stored_unit_is_refused() {
        let err =
            Shown::resolve("x", "max(widgets)", &present(&[("unit", "ms")]), &[1.0]).unwrap_err();
        assert!(err.contains("`stored:`"), "{err}");
        let s = Shown::resolve(
            "x",
            "max(widgets)",
            &present(&[("unit", "ms"), ("stored", "s")]),
            &[1.5],
        )
        .unwrap();
        assert_eq!(s.cell(Some(1.5), true), "1,500");
    }

    #[test]
    fn a_label_unit_is_not_a_conversion() {
        let s = Shown::resolve(
            "peak",
            "max(cycles_total_rate)",
            &present(&[("unit", "QPS"), ("scale", "none"), ("precision", "0")]),
            &[7141.2, 148.0],
        )
        .unwrap();
        assert_eq!(s.cell(Some(7141.2), true), "7,141");
        assert_eq!(s.cell(Some(7141.2), false), "7141");
        assert_eq!(
            heading(&s, "Peak throughput", false),
            "Peak throughput (QPS)"
        );
        assert_eq!(s.lone(148.0), "148 QPS");
    }

    #[test]
    fn a_prefix_joins_the_unit_in_the_heading() {
        let s = Shown::resolve(
            "rows",
            "max(rows_total)",
            &present(&[("unit", "rows"), ("scale", "K")]),
            &[999_812.0],
        )
        .unwrap();
        assert_eq!(s.cell(Some(999_812.0), true), "999.8");
        assert_eq!(heading(&s, "Rows written", false), "Rows written (K rows)");
        // With no unit, the prefix is the whole annotation.
        let s = Shown::resolve(
            "rows",
            "max(rows_total)",
            &present(&[("scale", "K")]),
            &[5796.0],
        )
        .unwrap();
        assert_eq!(heading(&s, "Peak QPS", false), "Peak QPS (K)");
    }

    #[test]
    fn auto_scales_only_when_every_value_reaches_the_prefix() {
        let small =
            Shown::resolve("n", "max(n)", &Presentation::default(), &[232.0, 5796.0]).unwrap();
        assert_eq!(small.cell(Some(5796.0), true), "5796");
        assert_eq!(heading(&small, "n", true), "n");
        let large = Shown::resolve(
            "n",
            "max(n)",
            &Presentation::default(),
            &[12_000.0, 480_000.0],
        )
        .unwrap();
        assert_eq!(large.cell(Some(480_000.0), true), "480");
        assert_eq!(heading(&large, "n", true), "n (K)");
    }

    #[test]
    fn an_undeclared_column_is_read_from_its_expression() {
        let moment = Shown::resolve(
            "at",
            "max(tlast_over_time(x[30d]))",
            &Presentation::default(),
            &[1.7e9],
        )
        .unwrap();
        assert_eq!(heading(&moment, "at", true), "at (UTC)");
        let span = Shown::resolve(
            "took",
            "max(tlast_over_time(x[30d])) - max(tfirst_over_time(x[30d]))",
            &Presentation::default(),
            &[3725.0],
        )
        .unwrap();
        assert_eq!(span.cell(Some(3725.0), true), "01:02:05");
        // The same span with a declared unit is a number of seconds.
        let seconds = Shown::resolve(
            "took",
            "max(tlast_over_time(x[30d])) - max(tfirst_over_time(x[30d]))",
            &present(&[("unit", "s"), ("scale", "none"), ("precision", "0")]),
            &[3725.0],
        )
        .unwrap();
        assert_eq!(seconds.cell(Some(3725.0), true), "3,725");
    }

    #[test]
    fn a_time_unit_takes_no_prefix() {
        let err = Shown::resolve(
            "p",
            "avg(latency)",
            &present(&[("unit", "ms"), ("scale", "K")]),
            &[1.0],
        )
        .unwrap_err();
        assert!(err.contains("its own scale"), "{err}");
    }

    #[test]
    fn digits_group_in_threes_and_leave_the_fraction_alone() {
        assert_eq!(group_thousands("999812"), "999,812");
        assert_eq!(group_thousands("1234567.25"), "1,234,567.25");
        assert_eq!(group_thousands("-4635"), "-4,635");
        assert_eq!(group_thousands("148"), "148");
        assert_eq!(group_thousands("0.9929"), "0.9929");
    }

    /// A declared time unit is not rescaled, so its long values are
    /// grouped where the destination takes separators.
    #[test]
    fn a_time_in_a_declared_unit_groups_its_digits() {
        let shown = Shown::resolve(
            "p99",
            "max(latency_ns)",
            &present(&[("unit", "ms"), ("stored", "ns")]),
            &[1.492e9],
        )
        .unwrap();
        assert_eq!(shown.cell(Some(1.492e9), true), "1,492");
        assert_eq!(shown.cell(Some(1.492e9), false), "1492");
        assert_eq!(shown.cell(Some(5.153e6), true), "5.153");
    }

    #[test]
    fn an_absent_value_is_a_dash() {
        let s = Shown::resolve("n", "max(n)", &Presentation::default(), &[]).unwrap();
        assert_eq!(s.cell(None, true), "-");
    }
}
