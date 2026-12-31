// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The unit a plot's axis is displayed in (SRD-116 §5).
//!
//! `x-unit:`, `y1-unit:` … `y4-unit:` and `y-units: [..]` take the
//! unit rule a table's column takes (§2): a time unit converts from
//! the unit the query yields, anything else is a label, and the unit
//! is printed once, in the axis title. `x-stored:` and `y1-stored:` …
//! `y4-stored:` say the unit the queries yield when their names do
//! not, as a column's `stored:` does.
//!
//! The rule is the table's own ([`Shown::resolve`]), asked once for
//! each query on the axis. An axis has one scale, so its queries have
//! to agree on the conversion.

use nmbrs_workload::report::present::{Presentation, Scale, TimeUnitName};

use super::{PlotMetricsOpts, PlotPoint, ResolvedSecondaryAxis, TickSpec, further::Joined};
use crate::table_render::shown::{Shown, stored_time_nanos};
use std::collections::BTreeMap;

/// How one axis's values are displayed.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct AxisUnit {
    /// What a stored value is divided by.
    pub(super) divisor: f64,
    /// The unit as the title shows it.
    pub(super) text: String,
}

/// What a plot declares of one axis's unit.
#[derive(Debug, Clone, Copy)]
pub(super) struct Declared<'a> {
    /// `<axis>-unit:`, the unit to display.
    pub(super) unit: Option<&'a str>,
    /// `<axis>-stored:`, the unit the axis's values are in.
    pub(super) stored: Option<TimeUnitName>,
}

/// Read the value of an `<axis>-stored:` line.
pub(super) fn parse_stored(axis: &str, value: &str) -> Result<TimeUnitName, String> {
    TimeUnitName::parse(value).ok_or_else(|| {
        format!("`{axis}-stored: {value}` is not a time unit; it is one of ns, us, ms, s")
    })
}

/// Decide the display of the axis `axis`, whose values come from
/// `queries`. `None` when the axis declares no unit.
///
/// An axis with no query (a label on the x axis) has no expression to
/// read a stored unit from, so a time unit there needs `stored`.
pub(super) fn resolve(
    axis: &str,
    declared: Declared<'_>,
    queries: &[&str],
) -> Result<Option<AxisUnit>, String> {
    let Some(unit) = declared.unit else {
        return match declared.stored {
            Some(stored) => Err(format!(
                "`{axis}-stored: {}` says what unit the axis's values are in, for `{axis}-unit:` \
                 to convert from, and the plot gives no `{axis}-unit:`",
                stored.symbol()
            )),
            None => Ok(None),
        };
    };
    let present = Presentation {
        unit: Some(unit.to_string()),
        stored: declared.stored,
        // An axis's numbers are its ticks; a prefix is a column's.
        scale: Scale::None,
        ..Presentation::default()
    };
    let Some(time) = present.time_unit() else {
        return match declared.stored {
            Some(stored) => Err(format!(
                "`{axis}-stored: {}` beside `{axis}-unit: {unit}`: only a time unit is converted, \
                 and `{unit}` is a label",
                stored.symbol()
            )),
            None => Ok(Some(AxisUnit {
                divisor: 1.0,
                text: unit.to_string(),
            })),
        };
    };
    if queries.is_empty() {
        let stored = declared.stored.ok_or_else(|| {
            format!(
                "`{axis}-unit: {unit}` is a time unit, and the axis's values are a label's, not a \
                 query's, so the unit they are in cannot be read; say which with \
                 `{axis}-stored:` (ns, us, ms or s)"
            )
        })?;
        return Ok(Some(AxisUnit {
            divisor: time.nanos() / stored.nanos(),
            text: time.symbol().to_string(),
        }));
    }
    let mut decided: Option<(AxisUnit, &str)> = None;
    for query in queries {
        if stored_time_nanos(query, &present).is_none() {
            return Err(format!(
                "`{axis}-unit: {unit}` is a time unit, and the unit `{query}` yields cannot be \
                 read from it; say which with `{axis}-stored:` (ns, us, ms or s)"
            ));
        }
        let shown = Shown::resolve(axis, query, &present, &[])
            .map_err(|e| format!("{axis}: `{query}`: {e}"))?;
        let (divisor, text) = shown.divisor_and_unit().ok_or_else(|| {
            format!(
                "{axis}: `{query}` is a time of day or a span, which an axis unit cannot convert"
            )
        })?;
        let this = AxisUnit {
            divisor,
            text: text.unwrap_or(unit).to_string(),
        };
        match &decided {
            Some((first, first_query)) if *first != this => {
                return Err(format!(
                    "`{axis}-unit: {unit}`: the axis's queries are not in one unit. `{first_query}` \
                     and `{query}` convert differently, and an axis has one scale"
                ));
            }
            Some(_) => {}
            None => decided = Some((this, query)),
        }
    }
    Ok(decided.map(|(unit, _)| unit))
}

/// The queries drawn on one y axis: its own, then each further one.
fn queries_on<'a>(
    own: Option<&'a str>,
    joined: Joined,
    resolved: &'a [ResolvedSecondaryAxis],
) -> Vec<&'a str> {
    own.into_iter()
        .chain(
            resolved
                .iter()
                .filter(move |r| r.joined == joined)
                .filter_map(|r| r.cfg.query.as_deref()),
        )
        .collect()
}

fn scale_y(series: &mut BTreeMap<String, Vec<PlotPoint>>, divisor: f64) {
    for p in series.values_mut().flatten() {
        p.y /= divisor;
    }
}

fn scale_x(series: &mut BTreeMap<String, Vec<PlotPoint>>, divisor: f64) {
    for p in series.values_mut().flatten() {
        p.x /= divisor;
    }
}

/// Ticks read from the data are in the stored unit; ticks the plot
/// lists are in the displayed one already.
fn scale_ticks(spec: &TickSpec, ticks: &mut [f64], divisor: f64) {
    if !matches!(spec, TickSpec::Literal(_)) {
        for t in ticks.iter_mut() {
            *t /= divisor;
        }
    }
}

/// Convert every axis that declares a unit, in place: the series'
/// values, and the ticks that were read from them. Each axis's unit is
/// left as the text its title shows.
///
/// `categorical` says the x axis's positions are categories' places,
/// which no unit converts.
pub(super) fn apply(
    opts: &mut PlotMetricsOpts,
    primary: &mut BTreeMap<String, Vec<PlotPoint>>,
    resolved: &mut [ResolvedSecondaryAxis],
    x_ticks: &mut [f64],
    y_ticks: &mut [f64],
    categorical: bool,
) -> Result<(), String> {
    // x: one axis under every series.
    let x_queries: Vec<&str> = opts.x_query.as_deref().into_iter().collect();
    let x_declared = Declared {
        unit: opts.x_unit.as_deref(),
        stored: opts.x_stored,
    };
    if let Some(decided) = resolve("x", x_declared, &x_queries)? {
        if decided.divisor != 1.0 {
            if categorical {
                return Err(format!(
                    "`x-unit: {}` converts numbers, and this plot's x axis is categorical: its \
                     values are names, not times",
                    decided.text
                ));
            }
            scale_x(primary, decided.divisor);
            for axis in resolved.iter_mut() {
                scale_x(&mut axis.series, decided.divisor);
            }
            scale_ticks(&opts.x_ticks, x_ticks, decided.divisor);
        }
        opts.x_unit = Some(decided.text);
    }
    // y1, with the further queries drawn on it.
    let y_declared = Declared {
        unit: opts.y_unit.as_deref(),
        stored: opts.y_stored,
    };
    let y_decided = resolve(
        "y1",
        y_declared,
        &queries_on(opts.query.as_deref(), Joined::Primary, resolved),
    )?;
    if let Some(decided) = y_decided {
        if decided.divisor != 1.0 {
            scale_y(primary, decided.divisor);
            for axis in resolved.iter_mut().filter(|a| a.joined == Joined::Primary) {
                scale_y(&mut axis.series, decided.divisor);
            }
            scale_ticks(&opts.y_ticks, y_ticks, decided.divisor);
        }
        opts.y_unit = Some(decided.text);
    }
    // y2 … y4, each with its further queries.
    for index in 0..resolved.len() {
        if resolved[index].joined != Joined::No {
            continue;
        }
        let name = resolved[index].name.clone();
        let decided = resolve(
            &name,
            Declared {
                unit: resolved[index].cfg.unit.as_deref(),
                stored: resolved[index].cfg.stored,
            },
            &queries_on(
                resolved[index].cfg.query.as_deref(),
                Joined::Secondary(index),
                resolved,
            ),
        )?;
        let Some(decided) = decided else {
            continue;
        };
        if decided.divisor != 1.0 {
            for axis in resolved.iter_mut().enumerate().filter_map(|(i, a)| {
                (i == index || a.joined == Joined::Secondary(index)).then_some(a)
            }) {
                scale_y(&mut axis.series, decided.divisor);
                let spec = axis.cfg.ticks.clone();
                scale_ticks(&spec, &mut axis.ticks, decided.divisor);
            }
        }
        resolved[index].cfg.unit = Some(decided.text);
    }
    Ok(())
}

/// Apply `y-units: [u1, u2, …]`: one unit to an axis, in axis order.
pub(super) fn apply_plural(opts: &mut PlotMetricsOpts, value: &str) -> Result<(), String> {
    let items = super::split_array_value(value).map_err(|e| format!("y-units: {e}"))?;
    let axes = 1 + opts.secondary_axes.len();
    if items.len() > axes {
        return Err(format!(
            "y-units: {} entries supplied but only {axes} y-axis(es) declared",
            items.len(),
        ));
    }
    for (i, item) in items.iter().enumerate() {
        let unit = super::strip_quotes(item).to_string();
        if i == 0 {
            opts.y_unit = Some(unit);
        } else {
            opts.ensure_secondary_axis(i + 1)?.unit = Some(unit);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::parse_spec;
    use super::*;

    /// The display of an axis that declares `unit` and no stored unit.
    fn unit_of(axis: &str, unit: &str, queries: &[&str]) -> Result<AxisUnit, String> {
        let declared = Declared {
            unit: Some(unit),
            stored: None,
        };
        resolve(axis, declared, queries).map(|decided| decided.expect("a unit is declared"))
    }

    #[test]
    fn a_time_unit_converts_from_the_unit_the_query_yields() {
        let ms = unit_of(
            "y1",
            "ms",
            &["avg(cycles_servicetime_p99{phase=\"p\"}) by (conc)"],
        )
        .unwrap();
        assert_eq!(
            ms,
            AxisUnit {
                divisor: 1e6,
                text: "ms".into()
            }
        );
        // A division the author wrote is read, not applied twice.
        let s = unit_of("y1", "s", &["avg(cycles_servicetime_p99) / 1000000"]).unwrap();
        assert_eq!(s.divisor, 1e3);
        let us = unit_of("y1", "us", &["avg(read_ns)"]).unwrap();
        assert_eq!(us.text, "µs");
    }

    #[test]
    fn anything_else_is_a_label() {
        let qps = unit_of("y2", "QPS", &["avg(cycles_total_rate) by (conc)"]).unwrap();
        assert_eq!(
            qps,
            AxisUnit {
                divisor: 1.0,
                text: "QPS".into()
            }
        );
        let on_a_label = unit_of("x", "requests in flight", &[]).unwrap();
        assert_eq!(on_a_label.divisor, 1.0);
    }

    #[test]
    fn an_axis_with_no_unit_is_left_alone() {
        let none = Declared {
            unit: None,
            stored: None,
        };
        assert_eq!(resolve("y1", none, &["avg(read_ns)"]).unwrap(), None);
    }

    #[test]
    fn a_time_unit_the_query_does_not_state_is_refused_and_stored_states_it() {
        let query = "avg(settle_wait) by (conc)";
        let err = unit_of("y2", "ms", &[query]).unwrap_err();
        assert!(
            err.contains("cannot be read") && err.contains("`y2-stored:`"),
            "{err}"
        );
        let stated = Declared {
            unit: Some("ms"),
            stored: Some(TimeUnitName::S),
        };
        let decided = resolve("y2", stated, &[query]).unwrap().unwrap();
        assert_eq!(decided.divisor, 1e-3);

        // A label on the x axis has no expression to read.
        let err = unit_of("x", "ms", &[]).unwrap_err();
        assert!(
            err.contains("a label's, not a query's") && err.contains("`x-stored:`"),
            "{err}"
        );
        let on_a_label = resolve("x", stated, &[]).unwrap().unwrap();
        assert_eq!(
            on_a_label,
            AxisUnit {
                divisor: 1e-3,
                text: "ms".into()
            }
        );
    }

    #[test]
    fn a_stored_unit_is_for_a_time_unit_to_convert_from() {
        let alone = Declared {
            unit: None,
            stored: Some(TimeUnitName::Ns),
        };
        let err = resolve("y1", alone, &["avg(read_ns)"]).unwrap_err();
        assert!(err.contains("gives no `y1-unit:`"), "{err}");
        let beside_a_label = Declared {
            unit: Some("QPS"),
            stored: Some(TimeUnitName::Ns),
        };
        let err = resolve("y1", beside_a_label, &["avg(rate)"]).unwrap_err();
        assert!(err.contains("`QPS` is a label"), "{err}");
        assert!(
            parse_stored("y1", "fortnights")
                .unwrap_err()
                .contains("ns, us, ms, s")
        );
    }

    #[test]
    fn the_queries_of_one_axis_agree_on_the_conversion() {
        unit_of("y1", "ms", &["avg(read_p50_ns)", "avg(read_p99_ns)"]).unwrap();
        let err = unit_of("y1", "ms", &["avg(read_p50_ns)", "avg(read_seconds)"]).unwrap_err();
        assert!(err.contains("not in one unit"), "{err}");
    }

    #[test]
    fn the_body_gives_units_axis_by_axis_and_not_to_a_bare_y() {
        let opts = parse_spec(
            "x1: avg(rate) by (c)\ny1: avg(read_ns) by (c)\ny2: avg(wait) by (c)\n\
             x-unit: QPS\ny1-unit: ms\ny2-unit: s\ny2-stored: ms\n",
        )
        .unwrap();
        assert_eq!(opts.x_unit.as_deref(), Some("QPS"));
        assert_eq!(opts.y_unit.as_deref(), Some("ms"));
        assert_eq!(opts.secondary_axes[0].unit.as_deref(), Some("s"));
        assert_eq!(opts.secondary_axes[0].stored, Some(TimeUnitName::Ms));

        let plural = parse_spec(
            "x: c\ny1: avg(read_ns) by (c)\ny2: avg(recall) by (c)\ny-units: [ms, fraction]\n",
        )
        .unwrap();
        assert_eq!(plural.y_unit.as_deref(), Some("ms"));
        assert_eq!(plural.secondary_axes[0].unit.as_deref(), Some("fraction"));

        let err = parse_spec("x: c\ny1: avg(read_ns) by (c)\ny-unit: ms\n").unwrap_err();
        assert!(err.contains("y1-unit"), "{err}");
        let err = parse_spec("x: c\ny1: avg(read_ns) by (c)\ny-stored: ns\n").unwrap_err();
        assert!(err.contains("y1-stored"), "{err}");
    }
}
