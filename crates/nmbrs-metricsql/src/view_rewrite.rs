// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Rewrites that put a query under a report's view (SRD-113
//! §"Anchor views in explicit reports").
//!
//! A report item that takes a view is keyed by the view's labels, and
//! its queries were written without them. Two things are done to a
//! query's parsed form, and nothing else in it changes:
//!
//! - [`group_every_aggregate`] adds the labels to the `by (…)` list of
//!   every aggregation, so `max(x)` keeps one value for each of them.
//! - [`restrict`] adds a matcher for each label of a tuple to every
//!   selector, so one rendering of a split reads its tuple alone.

use crate::ast::{AggrModifier, AggrModifierOp, Expr, FuncExpr, LabelFilter, LabelFilterOp};
use crate::query_rewrite::each_selector;

/// Add `labels` to the `by (…)` list of every aggregation in `expr`.
///
/// An aggregation with no grouping takes `by (labels)`. One written
/// `by (…)` takes the labels it lacks, after its own. One written
/// `without (…)` is left alone: it already keeps every label it does
/// not list. It must not list one of `labels`, and one that does is
/// the error, since what it drops cannot be grouped by.
pub fn group_every_aggregate(expr: &mut Expr, labels: &[String]) -> Result<(), String> {
    if labels.is_empty() {
        return Ok(());
    }
    let mut refused: Option<String> = None;
    each_aggregate(expr, &mut |aggregate| match &mut aggregate.modifier {
        None => {
            aggregate.modifier = Some(AggrModifier {
                op: AggrModifierOp::By,
                args: labels.to_vec(),
            });
        }
        Some(modifier) if modifier.op == AggrModifierOp::By => {
            for label in labels {
                if !modifier.args.contains(label) {
                    modifier.args.push(label.clone());
                }
            }
        }
        Some(modifier) => {
            if let Some(label) = labels.iter().find(|l| modifier.args.contains(l)) {
                refused.get_or_insert_with(|| {
                    format!(
                        "`{}(…) without ({})` drops `{label}`, which the item is keyed by. An \
                         aggregation `without` a label cannot be grouped by it: take `{label}` \
                         out of the list",
                        aggregate.name,
                        modifier.args.join(", ")
                    )
                });
            }
        }
    });
    match refused {
        Some(why) => Err(why),
        None => Ok(()),
    }
}

/// Add `label="value"` for each of `tuple` to every vector selector of
/// `expr`, beside the matchers the selector already has.
///
/// A selector that already matches the label on another value then
/// selects nothing, which is what a rendering restricted to this tuple
/// shows of it. An empty value matches a series that has no such
/// label.
pub fn restrict(expr: &mut Expr, tuple: &[(String, String)]) {
    if tuple.is_empty() {
        return;
    }
    each_selector(expr, &mut |metric| {
        if metric.label_filterss.is_empty() {
            metric.label_filterss.push(Vec::new());
        }
        for conjunction in metric.label_filterss.iter_mut() {
            for (label, value) in tuple {
                conjunction.push(LabelFilter {
                    label: label.clone(),
                    op: LabelFilterOp::Eq,
                    value: value.clone(),
                    is_template_ref: false,
                    was_quoted: false,
                    value_expr: None,
                });
            }
        }
    });
}

/// Visit every aggregation of `expr`, innermost first.
fn each_aggregate(expr: &mut Expr, visit: &mut dyn FnMut(&mut FuncExpr)) {
    match expr {
        Expr::Func(f) => {
            for arg in f.args.iter_mut() {
                each_aggregate(arg, visit);
            }
            if crate::parser::is_aggr_func(&f.name) {
                visit(f);
            }
        }
        Expr::Binary(b) => {
            each_aggregate(&mut b.left, visit);
            each_aggregate(&mut b.right, visit);
        }
        Expr::Paren(p) => {
            for e in p.exprs.iter_mut() {
                each_aggregate(e, visit);
            }
        }
        Expr::Rollup(r) => each_aggregate(&mut r.expr, visit),
        Expr::With(w) => {
            for binding in w.bindings.iter_mut() {
                each_aggregate(&mut binding.expr, visit);
            }
            each_aggregate(&mut w.body, visit);
        }
        Expr::Metric(_) | Expr::Number(_) | Expr::String(_) | Expr::Duration(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    fn grouped(query: &str, by: &[&str]) -> Result<String, String> {
        let mut expr = crate::parse(query).expect("parse");
        group_every_aggregate(&mut expr, &labels(by))?;
        Ok(crate::prettifier::pretty_string(&expr))
    }

    /// `query` as the printer writes it, to compare a rewrite with.
    fn printed(query: &str) -> String {
        crate::prettifier::pretty_string(&crate::parse(query).expect("parse"))
    }

    #[test]
    fn an_aggregation_with_no_grouping_takes_the_labels() {
        assert_eq!(
            grouped(r#"max(phase_duration{phase="load"})"#, &["ds", "tier"]).unwrap(),
            printed(r#"max(phase_duration{phase="load"}) by (ds, tier)"#)
        );
    }

    #[test]
    fn a_by_list_takes_the_labels_it_lacks_after_its_own() {
        assert_eq!(
            grouped("max(a) by (conc, ds)", &["ds", "tier"]).unwrap(),
            printed("max(a) by (conc, ds, tier)")
        );
    }

    #[test]
    fn every_aggregation_is_grouped_however_deep() {
        assert_eq!(
            grouped("max(avg(a) by (conc)) / sum(rate(b[1m]))", &["ds"]).unwrap(),
            printed("max(avg(a) by (conc, ds)) by (ds) / sum(rate(b[1m])) by (ds)")
        );
    }

    #[test]
    fn what_is_not_an_aggregation_is_left_as_written() {
        for query in ["a", "rate(a[5m])", "max_over_time(a[30d]) / 1000"] {
            assert_eq!(grouped(query, &["ds"]).unwrap(), printed(query));
        }
    }

    #[test]
    fn a_without_list_is_left_alone_unless_it_drops_a_view_label() {
        assert_eq!(
            grouped("sum(a) without (instance)", &["ds"]).unwrap(),
            printed("sum(a) without (instance)")
        );
        let err = grouped("sum(a) without (instance, ds)", &["ds"]).unwrap_err();
        assert!(
            err.contains("`sum(…) without (instance, ds)` drops `ds`"),
            "{err}"
        );
    }

    #[test]
    fn no_labels_change_nothing() {
        assert_eq!(grouped("max(a)", &[]).unwrap(), printed("max(a)"));
    }

    #[test]
    fn a_tuple_is_matched_on_every_selector_beside_its_own_matchers() {
        let mut expr = crate::parse(r#"max(a{phase="x"}) / max_over_time(b[30d])"#).expect("parse");
        restrict(
            &mut expr,
            &[
                ("ds".to_string(), "small".to_string()),
                ("tier".to_string(), String::new()),
            ],
        );
        let out = crate::prettifier::pretty_string(&expr);
        assert_eq!(out.matches(r#"ds="small""#).count(), 2, "{out}");
        assert_eq!(out.matches(r#"tier="""#).count(), 2, "{out}");
        assert_eq!(out.matches(r#"phase="x""#).count(), 1, "{out}");
        // What is printed is a query that parses.
        crate::parse(&out).expect("the rewritten query parses");
    }

    #[test]
    fn a_selector_that_already_matches_the_label_keeps_both() {
        let mut expr = crate::parse(r#"a{ds="large"}"#).expect("parse");
        restrict(&mut expr, &[("ds".to_string(), "small".to_string())]);
        let out = crate::prettifier::pretty_string(&expr);
        assert!(
            out.contains(r#"ds="large""#) && out.contains(r#"ds="small""#),
            "{out}"
        );
    }
}
