// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Several y queries on one plot (SRD-116 §5).
//!
//! An axis key repeated in a plot's body adds a query to that axis:
//! its series share the axis's range, side, scale and unit. In paired
//! mode every y query, on whichever axis, pairs with `x1:`.
//!
//! This module holds the body lines that declare a y query, the order
//! `y-legends` names the queries in, and the step that turns every
//! query after the first into series.

use std::collections::BTreeMap;
use std::path::Path;

use super::categories::Categories;
use super::reading::Reading;
use super::{
    AxisOpts, DbRow, PlotMetricsOpts, PlotPoint, ReduceOp, ResolvedSecondaryAxis, TickAxis,
    TickSource, aggregate, auto_detect_series_labels, bucket_rows, collect_bucket_labels,
    pair_xy_coordinates, resolve_tick_spec, split_array_value, strip_quotes,
    try_decompose_compact_pair,
};

/// A further query on an axis that already has one: a repeated `yN:`.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct FurtherQuery {
    /// The axis it joins, `1..=4`.
    pub(super) axis: usize,
    /// Its MetricsQL.
    pub(super) query: String,
    /// Its legend template, from `y-legends`.
    pub(super) legend: Option<String>,
}

/// Which drawn axis a resolved y query's series belong to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Joined {
    /// An axis of its own: `y2:` … `y4:`.
    #[default]
    No,
    /// A further query of axis 1.
    Primary,
    /// A further query of the secondary axis at this index of the
    /// resolved list.
    Secondary(usize),
}

/// A `y:` or `y1:` line of a plot body: the plot's first query, or,
/// when it has one, a further query on axis 1.
///
/// The value may be a compact pair, which also names the x. A plot has
/// one x, so a pair on a repeated line must name the one the plot has.
pub(super) fn primary_query_line(opts: &mut PlotMetricsOpts, value: &str) -> Result<(), String> {
    let pair = try_decompose_compact_pair(value);
    if opts.query.is_none() {
        match pair {
            Some(pair) => {
                opts.x_query = Some(pair.x_query);
                opts.query = Some(pair.y_query);
                if let Some(spec) = pair.point_label {
                    opts.point_label1 = Some(spec);
                }
            }
            None => opts.query = Some(value.to_string()),
        }
        return Ok(());
    }
    let query = match pair {
        Some(pair) => {
            if opts.x_query.as_deref() != Some(pair.x_query.as_str()) {
                return Err(format!(
                    "a repeated `y1:` pairs its query with `{}`, and the plot's x is {}: a plot \
                     has one x",
                    pair.x_query,
                    match (&opts.x_query, &opts.x_label) {
                        (Some(x), _) => format!("`{x}`"),
                        (None, Some(label)) => format!("the label `{label}`"),
                        (None, None) => "not yet given".to_string(),
                    }
                ));
            }
            if pair.point_label.is_some() {
                return Err(
                    "a repeated `y1:` names a point label; it is given once, on the first `y1:` \
                     or with `point-label1:`"
                        .to_string(),
                );
            }
            pair.y_query
        }
        None => value.to_string(),
    };
    opts.further_queries.push(FurtherQuery {
        axis: 1,
        query,
        legend: None,
    });
    Ok(())
}

/// A `y2:` … `y4:` line of a plot body that names an axis which has
/// its query already: a further query on that axis. Returns `false`
/// when the axis has no query yet, and the line is its first.
pub(super) fn repeated_secondary_line(
    opts: &mut PlotMetricsOpts,
    axis: usize,
    value: &str,
) -> bool {
    let has_query = axis >= 2
        && opts
            .secondary_axes
            .get(axis - 2)
            .is_some_and(|a| a.query.is_some());
    if has_query {
        opts.further_queries.push(FurtherQuery {
            axis,
            query: value.to_string(),
            legend: None,
        });
    }
    has_query
}

/// Apply `y-legends: [t1, t2, …]`. The entries name the plot's y
/// queries axis by axis, and within an axis in declaration order. With
/// one query to an axis that is one entry to an axis.
pub(super) fn apply_legends(opts: &mut PlotMetricsOpts, value: &str) -> Result<(), String> {
    let items = split_array_value(value).map_err(|e| format!("y-legends: {e}"))?;
    let axes = 1 + opts.secondary_axes.len();
    let queries = axes + opts.further_queries.len();
    if items.len() > queries {
        return Err(format!(
            "y-legends: {} entries supplied but only {queries} y quer{} declared",
            items.len(),
            if queries == 1 { "y" } else { "ies" },
        ));
    }
    let mut templates = items.iter().map(|item| strip_quotes(item).to_string());
    for axis in 1..=axes {
        let Some(first) = templates.next() else {
            return Ok(());
        };
        if axis == 1 {
            opts.y_legend_format = Some(first);
        } else {
            opts.ensure_secondary_axis(axis)?.legend_format = Some(first);
        }
        for further in opts.further_queries.iter_mut().filter(|f| f.axis == axis) {
            let Some(next) = templates.next() else {
                return Ok(());
            };
            further.legend = Some(next);
        }
    }
    Ok(())
}

/// Every y query of a plot in the order `y-legends` names them, each
/// with the heading a table of the plot gives it: its legend, or its
/// axis (`y1`, `y2`, …) when it has none.
pub(crate) fn y_queries_of(body: &str) -> Result<Vec<(String, String)>, String> {
    let opts = super::parse_spec(body)?;
    let mut out = Vec::new();
    let axes = 1 + opts.secondary_axes.len();
    for axis in 1..=axes {
        let (query, legend) = if axis == 1 {
            (opts.query.clone(), opts.y_legend_format.clone())
        } else {
            let cfg = &opts.secondary_axes[axis - 2];
            (cfg.query.clone(), cfg.legend_format.clone())
        };
        let tag = format!("y{axis}");
        if let Some(query) = query {
            out.push((legend.unwrap_or_else(|| tag.clone()), query));
        }
        for further in opts.further_queries.iter().filter(|f| f.axis == axis) {
            out.push((
                further.legend.clone().unwrap_or_else(|| tag.clone()),
                further.query.clone(),
            ));
        }
    }
    Ok(out)
}

/// Where a plot's x positions come from.
pub(super) struct XSource<'a> {
    /// The db the queries run against.
    pub(super) db: &'a Path,
    /// The x label of a classic plot, or the placeholder a paired one
    /// threads through.
    pub(super) x_label: &'a str,
    /// The plot.
    pub(super) opts: &'a PlotMetricsOpts,
    /// The reference series the queries read beside the session's.
    pub(super) reference: &'a [nmbrs_workload::report::ReferenceSeries],
}

impl<'a> XSource<'a> {
    /// What the plot's queries read.
    fn reading(&self) -> Reading<'a> {
        Reading {
            db: self.db,
            selection: self.opts.execution_selection,
            reference: self.reference,
            view: &self.opts.view,
        }
    }
}

/// What one y query yielded.
enum Yielded {
    /// Series, and for a classic plot the rows they were bucketed from.
    Series(BTreeMap<String, Vec<PlotPoint>>, Vec<DbRow>),
    /// Nothing yet, on a classic plot: the axis is drawn as pending.
    Pending,
}

/// Run one y query after the first against the plot's x.
///
/// A paired plot pairs it with `x1:`. A classic one buckets its rows
/// on the x label, and a query with no rows yet is pending: a plot of
/// a run in progress shows the axis as wired and waiting.
fn yield_of(
    src: &XSource<'_>,
    axis: &str,
    query: &str,
    categories: &mut Option<Categories>,
) -> Result<Yielded, String> {
    let opts = src.opts;
    if let Some(x_query) = opts.x_query.as_deref() {
        let series_labels: Vec<String> = opts
            .series_labels
            .iter()
            .filter(|s| s.as_str() != "*")
            .cloned()
            .collect();
        let series = pair_xy_coordinates(
            src.reading(),
            x_query,
            query,
            axis,
            &series_labels,
            opts.reduce.unwrap_or(ReduceOp::Avg),
        )?;
        if series.is_empty() {
            return Err(format!(
                "{}{axis} paired with no x1 series in '{}': `{query}`",
                super::PLOT_NO_DATA_PREFIX,
                src.db.display(),
            ));
        }
        return Ok(Yielded::Series(series, Vec::new()));
    }
    let mut rows = src.reading().rows(query).map_err(|e| {
        format!(
            "{axis} metricsql failed against '{}': {e}",
            src.db.display()
        )
    })?;
    eprintln!(
        "plot: {axis} query against '{}': `{query}` → {} row(s)",
        src.db.display(),
        rows.len()
    );
    if rows.is_empty() {
        eprintln!("plot: {axis} → no data yet — marking pending");
        return Ok(Yielded::Pending);
    }
    // One axis is numeric or categorical for every query on it
    // (SRD-116 §5): the plot's first query decided which.
    match categories.as_mut() {
        Some(found) => found.encode(&mut rows, src.x_label),
        None if Categories::detect(&rows, src.x_label).is_some() => {
            return Err(format!(
                "{axis}: the values of `{}` are not all numbers in `{query}`, and they are in \
                 the plot's first query, so the x axis is numeric. One axis is numeric or \
                 categorical for every query on it",
                src.x_label
            ));
        }
        None => {}
    }
    // "*" (wildcard) or no labels both mean auto-detect.
    let series_labels: Vec<String> =
        if opts.series_labels.is_empty() || opts.series_labels.iter().any(|s| s == "*") {
            auto_detect_series_labels(&rows, src.x_label)
        } else {
            opts.series_labels.clone()
        };
    let buckets = bucket_rows(&rows, src.x_label, &series_labels);
    if buckets.is_empty() {
        eprintln!(
            "plot: {axis} rows matched but none yielded a usable ({}, value) pair — marking \
             pending",
            src.x_label
        );
        return Ok(Yielded::Pending);
    }
    let bucket_labels = collect_bucket_labels(&rows, src.x_label, &series_labels);
    let series: BTreeMap<String, Vec<PlotPoint>> = buckets
        .iter()
        .map(|(name, by_x)| {
            let labels_for_series = bucket_labels.get(name);
            let mut points: Vec<PlotPoint> = by_x
                .iter()
                .map(|(x, ys)| PlotPoint {
                    x: x.0,
                    y: aggregate(&opts.agg, ys),
                    count: ys.len(),
                    labels: labels_for_series
                        .and_then(|m| m.get(x))
                        .cloned()
                        .unwrap_or_default(),
                })
                .collect();
            points.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
            (name.clone(), points)
        })
        .collect();
    let points: usize = series.values().map(Vec::len).sum();
    eprintln!("plot: {axis} → {} series, {points} point(s)", series.len());
    Ok(Yielded::Series(series, rows))
}

/// Resolve every y query after the plot's first: each secondary axis,
/// then each further query. A further query follows the axes, so the
/// axis it joins is at a known index of the list.
pub(super) fn resolve(
    src: &XSource<'_>,
    categories: &mut Option<Categories>,
) -> Result<Vec<ResolvedSecondaryAxis>, String> {
    let opts = src.opts;
    let mut resolved: Vec<ResolvedSecondaryAxis> = Vec::new();
    for axis in &opts.secondary_axes {
        let Some(query) = axis.query.as_deref() else {
            continue;
        };
        resolved.push(match yield_of(src, &axis.name, query, categories)? {
            Yielded::Pending => ResolvedSecondaryAxis {
                name: axis.name.clone(),
                cfg: axis.clone(),
                series: BTreeMap::new(),
                ticks: Vec::new(),
                pending: true,
                joined: Joined::No,
            },
            Yielded::Series(series, rows) => {
                // A paired plot's y values are the series' own.
                let ticks = if rows.is_empty() {
                    resolve_tick_spec(
                        &axis.ticks,
                        &TickSource::Aggregated { agg: &series },
                        src.reading(),
                        TickAxis::YValue,
                    )?
                } else {
                    resolve_tick_spec(
                        &axis.ticks,
                        &TickSource::Rows {
                            rows: &rows,
                            x_label: src.x_label,
                        },
                        src.reading(),
                        TickAxis::YValue,
                    )?
                };
                ResolvedSecondaryAxis {
                    name: axis.name.clone(),
                    cfg: axis.clone(),
                    series,
                    ticks,
                    pending: false,
                    joined: Joined::No,
                }
            }
        });
    }
    let axes = resolved.len();
    for further in &opts.further_queries {
        let (name, joined, owner) = if further.axis == 1 {
            ("y1".to_string(), Joined::Primary, None)
        } else {
            let index = further.axis - 2;
            let owner = resolved
                .get(index)
                .filter(|_| index < axes)
                .ok_or_else(|| {
                    format!(
                        "y{}: a further query on an axis with no query",
                        further.axis
                    )
                })?;
            (
                owner.name.clone(),
                Joined::Secondary(index),
                Some(owner.cfg.clone()),
            )
        };
        // The axis's own settings, with this query and its legend.
        let cfg = AxisOpts {
            name: name.clone(),
            query: Some(further.query.clone()),
            legend_format: further.legend.clone(),
            label: None,
            ..owner.unwrap_or_default()
        };
        let (series, pending) = match yield_of(src, &name, &further.query, categories)? {
            Yielded::Pending => (BTreeMap::new(), true),
            Yielded::Series(series, _) => (series, false),
        };
        resolved.push(ResolvedSecondaryAxis {
            name,
            cfg,
            series,
            ticks: Vec::new(),
            pending,
            joined,
        });
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests;
