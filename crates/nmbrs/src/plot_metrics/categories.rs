// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A label as a categorical x axis, and bars on it (SRD-116 §5).
//!
//! `x: <label>` plots against a label the y series carry. When the
//! label's values are all numbers the axis is numeric. When they are
//! not, each distinct value is a category: a place on the axis, in
//! natural order of the values, or in the order `x-order` lists.
//!
//! The rest of the plot works in numbers, so a category is given one.
//! While the queries are still being read the number is the order the
//! value was first seen in ([`Categories::encode`]); once every query
//! is read the order is decided, and each point moves to its
//! category's place ([`Placed::place`]).

use std::collections::BTreeMap;

use super::{DbRow, PlotMetricsOpts, PlotPoint, TickSpec, natural_str_cmp};

/// How a plot's series are drawn (`kind:`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum PlotKind {
    /// A line with markers. The default.
    #[default]
    Line,
    /// Grouped bars: one bar per series at each category.
    Bar,
}

impl PlotKind {
    /// Read the value of a `kind:` line.
    pub(super) fn parse(value: &str) -> Result<Self, String> {
        match value {
            "line" => Ok(Self::Line),
            "bar" => Ok(Self::Bar),
            other => Err(format!("kind: expected `line` or `bar`, got `{other}`")),
        }
    }
}

/// The categories of a plot's x label, in the order first seen.
#[derive(Debug, Default)]
pub(super) struct Categories {
    seen: Vec<String>,
}

impl Categories {
    /// `Some` when the values of `x_label` in `rows` are not all
    /// numbers: the axis is categorical. Rows that do not carry the
    /// label are not on the plot, and say nothing.
    pub(super) fn detect(rows: &[DbRow], x_label: &str) -> Option<Self> {
        rows.iter()
            .filter_map(|row| row.labels.get(x_label))
            .any(|value| value.parse::<f64>().is_err())
            .then(Self::default)
    }

    /// Give each row's x value the number of its category, so that
    /// the rows bucket as rows with a numeric label do.
    pub(super) fn encode(&mut self, rows: &mut [DbRow], x_label: &str) {
        for row in rows {
            let Some(value) = row.labels.get_mut(x_label) else {
                continue;
            };
            let id = match self.seen.iter().position(|seen| seen == value) {
                Some(id) => id,
                None => {
                    self.seen.push(value.clone());
                    self.seen.len() - 1
                }
            };
            *value = id.to_string();
        }
    }

    /// Decide the order of the categories: those `order` lists come
    /// first, in the order listed, and the rest follow in natural
    /// order. A listed value no series carries has no place.
    pub(super) fn finish(self, order: Option<&[String]>) -> Placed {
        let mut names: Vec<String> = Vec::new();
        for listed in order.unwrap_or_default() {
            if self.seen.contains(listed) && !names.contains(listed) {
                names.push(listed.clone());
            }
        }
        let mut rest: Vec<String> = self
            .seen
            .iter()
            .filter(|value| !names.contains(value))
            .cloned()
            .collect();
        rest.sort_by(|a, b| natural_str_cmp(a, b));
        names.extend(rest);
        let position = self
            .seen
            .iter()
            .map(|value| names.iter().position(|n| n == value).unwrap_or(0))
            .collect();
        Placed { names, position }
    }
}

/// The categories of an axis in their decided order.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Placed {
    /// The categories, by place.
    pub(super) names: Vec<String>,
    /// The place of the category that was given each number.
    position: Vec<usize>,
}

impl Placed {
    /// Move every point from the number its category was given to
    /// the category's place, and give it back the label's value.
    pub(super) fn place(&self, series: &mut BTreeMap<String, Vec<PlotPoint>>, x_label: &str) {
        for points in series.values_mut() {
            for point in points.iter_mut() {
                let Some(place) = self.position.get(point.x.round() as usize).copied() else {
                    continue;
                };
                point.x = place as f64;
                point
                    .labels
                    .insert(x_label.to_string(), self.names[place].clone());
            }
            points.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
        }
    }
}

/// What the chart is told about its x axis.
#[derive(Debug, Clone, Copy)]
pub(super) struct XShape<'a> {
    /// The categories by place. Empty on a numeric axis.
    pub(super) categories: &'a [String],
    /// How the series are drawn.
    pub(super) kind: PlotKind,
}

impl XShape<'_> {
    /// A numeric axis with lines on it.
    #[cfg(test)]
    pub(super) fn numeric() -> Self {
        XShape {
            categories: &[],
            kind: PlotKind::Line,
        }
    }
}

/// Refuse what a plot writes for the other kind of x axis: an order
/// for a numeric one; ticks, bounds or a scale for a categorical one,
/// whose categories are its ticks; bars on a numeric one.
pub(super) fn check_axis(
    opts: &PlotMetricsOpts,
    placed: Option<&Placed>,
    x_label: &str,
) -> Result<(), String> {
    let Some(placed) = placed else {
        let numeric = if opts.x_query.is_some() {
            "its positions come from the `x1:` query".to_string()
        } else {
            format!("every value of `{x_label}` is a number")
        };
        if opts.x_order.is_some() {
            return Err(format!(
                "`x-order:` orders the values of a categorical x axis, and this plot's x axis is \
                 numeric: {numeric}. Numbers stand in their own order"
            ));
        }
        if opts.kind == PlotKind::Bar {
            return Err(format!(
                "`kind: bar` draws a bar at each value of a categorical x axis, and this plot's x \
                 axis is numeric: {numeric}"
            ));
        }
        return Ok(());
    };
    let written = if !matches!(opts.x_ticks, TickSpec::None) {
        Some("x-ticks")
    } else if opts.x_min.is_some() || opts.x_max.is_some() {
        Some("x-range")
    } else if !matches!(opts.xscale.as_str(), "" | "auto" | "linear") {
        Some("x-scale")
    } else {
        None
    };
    match written {
        Some(directive) => Err(format!(
            "`{directive}:` is for a numeric x axis, and this plot's is categorical: the values \
             of `{x_label}` are not all numbers ({}). The categories are the ticks; `x-order:` \
             sets their order",
            placed.names.join(", ")
        )),
        None => Ok(()),
    }
}

/// Refuse what the plot's own text rules out, before any query runs:
/// an `x1:` query makes the x axis numeric whatever it returns, and a
/// y axis written `log` is logarithmic whatever its values.
pub(super) fn check_written(opts: &PlotMetricsOpts) -> Result<(), String> {
    if opts.x_query.is_some() {
        check_axis(opts, None, "")?;
    }
    if opts.kind == PlotKind::Bar {
        refuse_log_bars("y1", opts.yscale == "log")?;
        for axis in &opts.secondary_axes {
            refuse_log_bars(&axis.name, axis.scale == "log")?;
        }
    }
    Ok(())
}

/// Refuse bars on a logarithmic axis, which has no zero for a bar to
/// stand on.
pub(super) fn refuse_log_bars(axis: &str, is_log: bool) -> Result<(), String> {
    if is_log {
        return Err(format!(
            "`kind: bar` draws each bar from zero, and the {axis} axis is logarithmic, which has \
             no zero. Write `{axis}-scale: linear`, or draw lines"
        ));
    }
    Ok(())
}

/// An x position as text: the category at that place, or the number.
pub(super) fn x_text(x: f64, categories: &[String]) -> String {
    match categories.get(x.round() as usize) {
        Some(name) if x >= -0.5 => name.clone(),
        _ => super::format_x(x),
    }
}

/// Where series `slot` of `total` draws its bar at the category at
/// `x`: the left and right edges. The bars of one category stand side
/// by side in four fifths of the category's width, with a sliver
/// between neighbours so two bars of one height read as two.
pub(super) fn bar_span(x: f64, slot: usize, total: usize) -> (f64, f64) {
    const GROUP: f64 = 0.8;
    let width = GROUP / total.max(1) as f64;
    let left = x - GROUP / 2.0 + slot as f64 * width;
    (left + width * 0.05, left + width * 0.95)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(values: &[&str]) -> Vec<DbRow> {
        values
            .iter()
            .map(|v| DbRow {
                spec: "m".into(),
                mean: Some(1.0),
                labels: [("tier".to_string(), v.to_string())].into_iter().collect(),
            })
            .collect()
    }

    fn placed(values: &[&str], order: Option<&[&str]>) -> Placed {
        let mut rows = rows(values);
        let mut categories = Categories::detect(&rows, "tier").expect("categorical");
        categories.encode(&mut rows, "tier");
        let order: Option<Vec<String>> = order.map(|o| o.iter().map(|s| s.to_string()).collect());
        categories.finish(order.as_deref())
    }

    #[test]
    fn numbers_are_not_categories() {
        assert!(Categories::detect(&rows(&["1", "16", "2.5"]), "tier").is_none());
        assert!(Categories::detect(&rows(&["1", "16", "many"]), "tier").is_some());
        // A label no row carries decides nothing.
        assert!(Categories::detect(&rows(&["small"]), "other").is_none());
    }

    #[test]
    fn categories_stand_in_natural_order() {
        let p = placed(&["tier10", "tier2", "tier1", "tier2"], None);
        assert_eq!(p.names, vec!["tier1", "tier2", "tier10"]);
    }

    #[test]
    fn listed_values_come_first_and_the_rest_follow() {
        let p = placed(
            &["small", "large", "medium", "huge"],
            Some(&["small", "medium", "absent"]),
        );
        assert_eq!(p.names, vec!["small", "medium", "huge", "large"]);
    }

    #[test]
    fn a_point_moves_to_its_categorys_place_and_keeps_the_labels_value() {
        // First seen: large (0), small (1). Natural order: large, small;
        // listed order: small, large.
        let p = placed(&["large", "small"], Some(&["small", "large"]));
        let point = |x: f64, y: f64| PlotPoint {
            x,
            y,
            count: 1,
            labels: Default::default(),
        };
        let mut series: BTreeMap<String, Vec<PlotPoint>> =
            [(String::new(), vec![point(0.0, 9.0), point(1.0, 3.0)])]
                .into_iter()
                .collect();
        p.place(&mut series, "tier");
        let points = &series[""];
        assert_eq!((points[0].x, points[0].y), (0.0, 3.0));
        assert_eq!(points[0].labels["tier"], "small");
        assert_eq!((points[1].x, points[1].y), (1.0, 9.0));
        assert_eq!(x_text(points[1].x, &p.names), "large");
    }

    #[test]
    fn the_bars_of_a_category_stand_side_by_side_inside_it() {
        let (l0, r0) = bar_span(2.0, 0, 2);
        let (l1, r1) = bar_span(2.0, 1, 2);
        assert!(1.6 <= l0 && l0 < r0 && r0 < l1 && l1 < r1 && r1 <= 2.4);
        let (l, r) = bar_span(0.0, 0, 1);
        assert!(l > -0.4 && r < 0.4);
    }

    #[test]
    fn what_is_written_for_the_other_kind_of_axis_is_refused() {
        use super::super::parse_spec;
        let categorical = placed(&["small", "large"], None);

        // A numeric axis takes no order and no bars.
        let ordered = parse_spec("x: size\ny1: avg(m) by (size)\nx-order: [2, 1]\n").unwrap();
        let err = check_axis(&ordered, None, "size").unwrap_err();
        assert!(
            err.contains("`x-order:`") && err.contains("numeric"),
            "{err}"
        );
        check_axis(&ordered, Some(&categorical), "size").unwrap();
        let bars = parse_spec("x: size\ny1: avg(m) by (size)\nkind: bar\n").unwrap();
        let err = check_axis(&bars, None, "size").unwrap_err();
        assert!(
            err.contains("`kind: bar`") && err.contains("every value of `size`"),
            "{err}"
        );
        check_axis(&bars, Some(&categorical), "size").unwrap();

        // A categorical axis takes no ticks, bounds or scale.
        for (line, directive) in [
            ("x-ticks: 1, 2", "`x-ticks:`"),
            ("x-range: [0, 4]", "`x-range:`"),
            ("x-scale: log", "`x-scale:`"),
            ("x-scale: bin", "`x-scale:`"),
        ] {
            let opts = parse_spec(&format!("x: tier\ny1: avg(m) by (tier)\n{line}\n")).unwrap();
            let err = check_axis(&opts, Some(&categorical), "tier").unwrap_err();
            assert!(
                err.contains(directive) && err.contains("large, small"),
                "{line}: {err}"
            );
            check_axis(&opts, None, "tier").unwrap();
        }
    }

    #[test]
    fn the_plots_own_text_is_checked_before_any_query_runs() {
        use super::super::parse_spec;
        let paired = parse_spec("x1: avg(a) by (k)\ny1: avg(b) by (k)\nkind: bar\n").unwrap();
        let err = check_written(&paired).unwrap_err();
        assert!(err.contains("come from the `x1:` query"), "{err}");
        let log = parse_spec("x: tier\ny1: avg(b) by (tier)\nkind: bar\ny1-scale: log\n").unwrap();
        let err = check_written(&log).unwrap_err();
        assert!(err.contains("y1 axis is logarithmic"), "{err}");
        let log2 = parse_spec(
            "x: tier\ny1: avg(b) by (tier)\ny2: avg(c) by (tier)\nkind: bar\ny2-scale: log\n",
        )
        .unwrap();
        assert!(check_written(&log2).unwrap_err().contains("y2 axis"));
        let fine = parse_spec("x: tier\ny1: avg(b) by (tier)\nkind: bar\n").unwrap();
        check_written(&fine).unwrap();
    }

    #[test]
    fn a_kind_is_line_or_bar() {
        assert_eq!(PlotKind::parse("bar").unwrap(), PlotKind::Bar);
        assert_eq!(PlotKind::parse("line").unwrap(), PlotKind::Line);
        assert!(
            PlotKind::parse("pie")
                .unwrap_err()
                .contains("`line` or `bar`")
        );
    }
}
