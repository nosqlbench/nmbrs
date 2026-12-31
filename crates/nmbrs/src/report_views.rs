// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A report item under a view (SRD-113 §"Anchor views in explicit
//! reports"), at render time.
//!
//! Two things reach the renderers from here. [`ViewScope`] is what an
//! item's place adds to each of its queries: the labels it is keyed
//! by, for every aggregation's `by (…)` list, and the tuple one
//! rendering of a split is restricted to, as matchers on every
//! selector. It is applied where a report evaluates an expression
//! ([`ReportSource`]), so a table, a plot and a value quoted in a
//! label read through the same rewrite.
//!
//! [`renderings`] turns an item that is split into its renderings:
//! one for each tuple its own queries yield.

use std::path::Path;

use nmbrs_metrics::queryapi::sqlite::ExecutionSelection;
use nmbrs_workload::report::{Kind, ReferenceSeries};

use crate::report_cmd::ResolvedItem;
use crate::report_source::ReportSource;
use crate::table_render::order::natural_cmp_one;

/// What an item's place in the report adds to each of its queries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ViewScope {
    /// Labels added to the `by (…)` list of every aggregation: those
    /// of the views the item is keyed by.
    pub by: Vec<String>,
    /// A matcher for each, added to every selector: the tuple one
    /// rendering of a split is restricted to.
    pub only: Vec<(String, String)>,
}

/// The scope of an item that takes no view.
#[cfg(test)]
pub(crate) static NO_VIEW: ViewScope = ViewScope {
    by: Vec::new(),
    only: Vec::new(),
};

impl ViewScope {
    /// True when the scope changes no query.
    pub(crate) fn is_empty(&self) -> bool {
        self.by.is_empty() && self.only.is_empty()
    }

    /// Put a parsed query under this scope.
    pub(crate) fn apply(&self, expr: &mut nmbrs_metricsql::ast::Expr) -> Result<(), String> {
        nmbrs_metricsql::view_rewrite::group_every_aggregate(expr, &self.by)?;
        nmbrs_metricsql::view_rewrite::restrict(expr, &self.only);
        Ok(())
    }
}

/// `labels` after `first`, each label once, where it first appears.
pub(crate) fn ahead_of(first: &[String], labels: &[String]) -> Vec<String> {
    let mut out: Vec<String> = first.to_vec();
    for label in labels {
        if !out.contains(label) {
            out.push(label.clone());
        }
    }
    out
}

/// The queries of a table or a plot, and the executions they read.
fn queries_of(item: &ResolvedItem) -> Result<(Vec<String>, ExecutionSelection), String> {
    match item.kind {
        Kind::Table => {
            let cfg = nmbrs_workload::model::SummaryConfig::parse(&item.body)?;
            if cfg.table.columns.is_empty() {
                return Err(
                    "a view needs queries to find its labels in, and this table is written in \
                     the older `metric=` form. Write its columns as `query:` or `column` blocks"
                        .to_string(),
                );
            }
            let mut queries: Vec<String> =
                cfg.table.columns.iter().map(|c| c.query.clone()).collect();
            queries.extend(cfg.table.state_query.clone());
            Ok((queries, crate::summary::table_selection(&cfg.raw)?))
        }
        Kind::Plot => crate::plot_metrics::queries_of(&item.body),
        // A row of stats, whose body is its stats as columns.
        Kind::Stat => {
            let (spec, _) = nmbrs_workload::report::table_spec::TableSpec::parse(&item.body)?;
            Ok((
                spec.columns.into_iter().map(|c| c.query).collect(),
                ExecutionSelection::LatestPerInstance,
            ))
        }
        Kind::Text | Kind::File | Kind::Details => {
            Ok((Vec::new(), ExecutionSelection::LatestPerInstance))
        }
    }
}

/// The distinct tuples of `labels` over the series `queries` yield,
/// in natural order. A series with no such label has the empty value
/// for it.
fn tuples(
    source: &ReportSource,
    queries: &[String],
    labels: &[String],
) -> Result<Vec<Vec<String>>, String> {
    let mut found: Vec<Vec<String>> = Vec::new();
    for query in queries {
        for series in source.values(query)? {
            let tuple: Vec<String> = labels
                .iter()
                .map(|l| series.label(l).unwrap_or("").to_string())
                .collect();
            if !found.contains(&tuple) {
                found.push(tuple);
            }
        }
    }
    found.sort_by(|a, b| {
        a.iter()
            .zip(b)
            .map(|(x, y)| natural_cmp_one(x, y))
            .find(|o| o.is_ne())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    Ok(found)
}

/// The phases whose series, among what `queries` read, carry none of
/// `labels`: the phases that ran outside the view. `None` when every
/// series carries one.
///
/// A series that carries no `phase` either (a reference declared
/// without the labels) is outside the view and names no phase.
fn outside(
    open: &dyn Fn(ViewScope) -> Result<Option<ReportSource>, String>,
    queries: &[String],
    by: &[String],
    labels: &[String],
) -> Result<Option<Vec<String>>, String> {
    let scope = ViewScope {
        by: ahead_of(by, &["phase".to_string()]),
        only: labels.iter().map(|l| (l.clone(), String::new())).collect(),
    };
    let Some(source) = open(scope)? else {
        return Ok(None);
    };
    let mut phases: Vec<String> = Vec::new();
    let mut any = false;
    for query in queries {
        for series in source.values(query)? {
            any = true;
            if let Some(phase) = series.label("phase").filter(|p| !p.is_empty())
                && !phases.iter().any(|p| p == phase)
            {
                phases.push(phase.to_string());
            }
        }
    }
    Ok(any.then_some(phases))
}

/// Say, once for an item, that part of what it reads lies outside the
/// view it takes. `taken` is how it takes the labels (`keyed by`,
/// `split by`), and `shown` where that part is shown.
fn say_outside(
    item: &ResolvedItem,
    taken: &str,
    labels: &[String],
    phases: &[String],
    shown: &str,
) {
    let outside = if phases.is_empty() {
        "some of the series it reads carry none of them".to_string()
    } else {
        format!(
            "phase{} `{}` ran outside the view",
            if phases.len() == 1 { "" } else { "s" },
            phases.join("`, `")
        )
    };
    eprintln!(
        "nmbrs report: {} '{}' is {taken} `{}`, and {outside}: {shown}",
        item.kind.as_str(),
        item.name,
        labels.join(", "),
    );
}

/// Report, once, the part of a keyed item that lies outside its view:
/// rows or series under an empty key.
///
/// For an item that is keyed by a view and not split. A split says it
/// for itself, in [`renderings`].
pub(crate) fn note_outside(item: &ResolvedItem, db: &Path, reference: &[ReferenceSeries]) {
    if item.view_keys.is_empty() || !item.split.is_empty() {
        return;
    }
    let Ok((queries, selection)) = queries_of(item) else {
        return;
    };
    let open = |scope: ViewScope| {
        Ok(ReportSource::open(db, selection, reference)?.map(|s| s.within(scope)))
    };
    if let Ok(Some(phases)) = outside(&open, &queries, &item.view_keys, &item.view_keys) {
        say_outside(
            item,
            "keyed by",
            &item.view_keys,
            &phases,
            "that part is shown under an empty key",
        );
    }
}

/// The renderings of an item that is split (`split_by:`): one for
/// each tuple of its split labels that its own queries yield, in
/// natural order.
///
/// Each is the item restricted to its tuple, titled with the tuple
/// (`<label>: ds=small, tier=1m`), a value quoted in its label
/// computed for the tuple. Series
/// that carry none of the split labels are one more rendering, under
/// the item's label alone. An item with no data has one rendering,
/// unsplit, so that it reports no data as it would otherwise.
pub(crate) fn renderings(
    item: &ResolvedItem,
    db: &Path,
    reference: &[ReferenceSeries],
) -> Result<Vec<ResolvedItem>, String> {
    let labels = &item.split_by;
    let (queries, selection) = queries_of(item)?;
    let open = |scope: ViewScope| {
        Ok(ReportSource::open(db, selection, reference)?.map(|s| s.within(scope)))
    };

    // The tuples: the split labels kept through every aggregation.
    let found = match open(ViewScope {
        by: ahead_of(&item.view_keys, labels),
        only: Vec::new(),
    })? {
        Some(source) => tuples(&source, &queries, labels)?,
        None => Vec::new(),
    };

    let what = format!("{} '{}'", item.kind.as_str(), item.name);
    let titled = |tuple: &[(String, String)]| -> ResolvedItem {
        let mut one = item.clone();
        one.split_by.clear();
        one.split = tuple.to_vec();
        let base = item
            .label
            .clone()
            .unwrap_or_else(|| nmbrs_workload::report::heading::prettify_name(&item.name));
        let inside = tuple.iter().any(|(_, v)| !v.is_empty());
        let label = if inside {
            let values: Vec<String> = tuple
                .iter()
                .map(|(l, v)| format!("{l}={}", if v.is_empty() { "(none)" } else { v }))
                .collect();
            format!("{base}: {}", values.join(", "))
        } else {
            base
        };
        // A value quoted in the label is computed for the tuple.
        let filled = if crate::computed::has_values(&label) {
            open(ViewScope {
                by: Vec::new(),
                only: tuple.to_vec(),
            })
            .and_then(|source| crate::computed::expand(&label, source.as_ref(), &what))
        } else {
            Ok(label)
        };
        match filled {
            Ok(label) => one.label = Some(label),
            Err(e) => one.error = Some(e),
        }
        one
    };

    if found.is_empty() {
        return Ok(vec![titled(&[])]);
    }
    let all_empty = |tuple: &Vec<String>| tuple.iter().all(String::is_empty);
    if found.iter().any(|t| t.iter().any(String::is_empty)) {
        let phases = outside(&open, &queries, &item.view_keys, labels)?.unwrap_or_default();
        let shown = if found.iter().any(all_empty) {
            "that part is rendered once, under the item's own label"
        } else {
            "a rendering shows `(none)` for a label it lacks"
        };
        say_outside(item, "split by", labels, &phases, shown);
    }
    Ok(found
        .iter()
        .map(|tuple| {
            let pairs: Vec<(String, String)> =
                labels.iter().cloned().zip(tuple.iter().cloned()).collect();
            titled(&pairs)
        })
        .collect())
}

/// A split rendering's tuple as a notice names it: `depth=10, lane=a`,
/// and `no value of depth, lane` for what lies outside the split.
pub(crate) fn tuple_text(tuple: &[(String, String)]) -> String {
    if tuple.iter().all(|(_, v)| v.is_empty()) {
        let labels: Vec<&str> = tuple.iter().map(|(l, _)| l.as_str()).collect();
        return format!("no value of {}", labels.join(", "));
    }
    tuple
        .iter()
        .map(|(label, value)| format!("{label}={value}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// What a split rendering's files and sections add to the item's
/// name: `__<label>_<value>` for each label of its tuple. Nothing for
/// an item that is not split, and nothing for the rendering of what
/// lies outside the split, which has the item's own names.
pub(crate) fn tuple_suffix(tuple: &[(String, String)]) -> String {
    if tuple.iter().all(|(_, v)| v.is_empty()) {
        return String::new();
    }
    let plain = |s: &str| -> String {
        s.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    };
    tuple
        .iter()
        .map(|(label, value)| format!("__{}_{}", plain(label), plain(value)))
        .collect()
}

/// The names the renderings of a split follow, as a listing gives
/// them before any is rendered: `__<label>_*` for each split label.
pub(crate) fn pattern_suffix(labels: &[String]) -> String {
    labels
        .iter()
        .map(|label| {
            tuple_suffix(&[(label.clone(), "x".to_string())])
                .strip_suffix('x')
                .map(|head| format!("{head}*"))
                .unwrap_or_default()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(of: &[(&str, &str)]) -> Vec<(String, String)> {
        of.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn a_tuple_names_its_files_label_by_label() {
        assert_eq!(
            tuple_suffix(&pairs(&[("ds", "small"), ("tier", "1m")])),
            "__ds_small__tier_1m"
        );
        // What a file name does not take is written `_`.
        assert_eq!(
            tuple_suffix(&pairs(&[("profile", "a/b c")])),
            "__profile_a_b_c"
        );
    }

    #[test]
    fn a_split_not_yet_rendered_names_its_files_by_pattern() {
        let labels = vec!["ds".to_string(), "tier".to_string()];
        assert_eq!(pattern_suffix(&labels), "__ds_*__tier_*");
        assert_eq!(pattern_suffix(&[]), "");
    }

    #[test]
    fn what_lies_outside_the_split_has_the_items_own_names() {
        assert_eq!(tuple_suffix(&[]), "");
        assert_eq!(tuple_suffix(&pairs(&[("ds", ""), ("tier", "")])), "");
        // One label of several lacking is still a tuple.
        assert_eq!(
            tuple_suffix(&pairs(&[("ds", "small"), ("tier", "")])),
            "__ds_small__tier_"
        );
    }

    #[test]
    fn a_scope_keys_every_aggregation_and_matches_every_selector() {
        let scope = ViewScope {
            by: vec!["ds".to_string()],
            only: pairs(&[("tier", "1m")]),
        };
        let mut expr = nmbrs_metricsql::parse("max(a) / max(b) by (conc)").unwrap();
        scope.apply(&mut expr).unwrap();
        let mut want = nmbrs_metricsql::parse(
            r#"max(a{tier="1m"}) by (ds) / max(b{tier="1m"}) by (conc, ds)"#,
        )
        .unwrap();
        NO_VIEW.apply(&mut want).unwrap();
        assert_eq!(
            nmbrs_metricsql::prettifier::pretty_string(&expr),
            nmbrs_metricsql::prettifier::pretty_string(&want)
        );
        assert!(NO_VIEW.is_empty() && !scope.is_empty());
    }

    #[test]
    fn view_labels_come_ahead_and_each_once() {
        let first = vec!["ds".to_string(), "tier".to_string()];
        let own = vec!["conc".to_string(), "tier".to_string()];
        assert_eq!(ahead_of(&first, &own), ["ds", "tier", "conc"]);
    }
}
