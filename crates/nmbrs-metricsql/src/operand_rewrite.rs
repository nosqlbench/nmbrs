// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Rewrites that apply one selector and one grouping to every part of
//! an arithmetic expression.
//!
//! A plot's compact pair writes a selector and a grouping once, after
//! the parentheses: `(rate_metric, time_metric / 1000000){…} by (…)`.
//! They apply to every metric selector inside. When an element is
//! arithmetic, that cannot be done to its text; it is done here, to
//! its parsed form, and the result is printed back.
//!
//! The functions work on the operands of the arithmetic: what is left
//! when binary operators and parentheses are taken away. A number is
//! an operand that reads no series and is left as it is.

use crate::ast::{AggrModifier, Expr, FuncExpr, LabelFilter, LabelFilterOp};
use crate::query_rewrite::each_selector;

/// True when `expr` is arithmetic at its top: a binary operation,
/// through any parentheses around it.
pub fn is_arithmetic(expr: &Expr) -> bool {
    match expr {
        Expr::Binary(_) => true,
        Expr::Paren(p) if p.exprs.len() == 1 => is_arithmetic(&p.exprs[0]),
        _ => false,
    }
}

/// The matchers written in `text`, a selector's braces with what is
/// between them: `{phase="probe", k=~"1|10"}`. Empty text is no
/// matchers.
pub fn parse_matchers(text: &str) -> Result<Vec<LabelFilter>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let parsed = crate::parse(&format!("m{text}")).map_err(|e| format!("`{text}`: {e}"))?;
    let Expr::Metric(metric) = parsed else {
        return Err(format!("`{text}` is not a selector's matchers"));
    };
    let [conjunction] = metric.label_filterss.as_slice() else {
        return Err(format!(
            "`{text}`: matchers joined by `or` cannot be applied to several selectors"
        ));
    };
    Ok(conjunction
        .iter()
        .filter(|f| f.label != "__name__")
        .cloned()
        .collect())
}

/// The grouping written in `text`: `by (a, b)`, `without (a)`, or
/// nothing.
pub fn parse_grouping(text: &str) -> Result<Option<AggrModifier>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let parsed = crate::parse(&format!("count(m) {text}")).map_err(|e| format!("`{text}`: {e}"))?;
    match parsed {
        Expr::Func(FuncExpr {
            modifier: Some(modifier),
            ..
        }) => Ok(Some(modifier)),
        _ => Err(format!(
            "`{text}` is not a `by (…)` or `without (…)` grouping"
        )),
    }
}

/// Add `matchers` to every vector selector of `expr`, beside the
/// matchers the selector already has.
pub fn add_matchers(expr: &mut Expr, matchers: &[LabelFilter]) {
    if matchers.is_empty() {
        return;
    }
    each_selector(expr, &mut |metric| {
        if metric.label_filterss.is_empty() {
            metric.label_filterss.push(Vec::new());
        }
        for conjunction in metric.label_filterss.iter_mut() {
            conjunction.extend(matchers.iter().cloned());
        }
    });
}

/// Aggregate each operand of `expr` that reads a series: the operand
/// becomes `func(<operand>)` with `grouping`. `a / 1000` becomes
/// `func(a) by (…) / 1000`, and `a / b` divides one aggregate by
/// another.
pub fn aggregate_operands(expr: &mut Expr, func: &str, grouping: Option<&AggrModifier>) {
    each_operand(expr, &mut |operand| {
        if !reads_series(operand) {
            return;
        }
        let inner = std::mem::replace(
            operand,
            Expr::Paren(crate::ast::ParensExpr { exprs: Vec::new() }),
        );
        *operand = Expr::Func(FuncExpr {
            name: func.to_string(),
            args: vec![inner],
            keep_metric_names: false,
            modifier: grouping.cloned(),
            limit: None,
        });
    });
}

/// Give `grouping` to each operand of `expr` that is an aggregate with
/// no grouping of its own. An operand that reads a series and is not
/// an aggregate cannot take one, and is named in the error.
pub fn group_aggregates(expr: &mut Expr, grouping: Option<&AggrModifier>) -> Result<(), String> {
    let Some(grouping) = grouping else {
        return Ok(());
    };
    let mut refused: Option<String> = None;
    each_operand(expr, &mut |operand| {
        if !reads_series(operand) {
            return;
        }
        match operand {
            Expr::Func(f) if crate::parser::is_aggr_func(&f.name) => {
                if f.modifier.is_none() {
                    f.modifier = Some(grouping.clone());
                }
            }
            other => {
                refused.get_or_insert_with(|| crate::prettifier::pretty_string(other));
            }
        }
    });
    match refused {
        Some(operand) => Err(format!(
            "`{operand}` is not an aggregate, so the grouping after the parentheses cannot apply \
             to it"
        )),
        None => Ok(()),
    }
}

/// The metric families `expr` reads: the name of each vector selector,
/// in the order written, each once. A selector with no name (`{a="b"}`)
/// has none to give.
pub fn metric_names(expr: &mut Expr) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    each_selector(expr, &mut |metric| {
        let name = metric
            .label_filterss
            .iter()
            .flatten()
            .find(|f| f.label == "__name__" && f.op == LabelFilterOp::Eq)
            .map(|f| f.value.clone());
        if let Some(name) = name
            && !names.contains(&name)
        {
            names.push(name);
        }
    });
    names
}

/// Visit each operand of the arithmetic in `expr`.
fn each_operand(expr: &mut Expr, visit: &mut dyn FnMut(&mut Expr)) {
    match expr {
        Expr::Binary(b) => {
            each_operand(&mut b.left, visit);
            each_operand(&mut b.right, visit);
        }
        Expr::Paren(p) if p.exprs.len() == 1 => each_operand(&mut p.exprs[0], visit),
        operand => visit(operand),
    }
}

/// True when `expr` has a vector selector anywhere in it.
fn reads_series(expr: &mut Expr) -> bool {
    let mut found = false;
    each_selector(expr, &mut |_| found = true);
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prettifier::pretty_string;

    fn rewritten(text: &str, func: &str, matchers: &str, grouping: &str) -> String {
        let mut expr = crate::parse(text).unwrap();
        add_matchers(&mut expr, &parse_matchers(matchers).unwrap());
        aggregate_operands(&mut expr, func, parse_grouping(grouping).unwrap().as_ref());
        pretty_string(&expr)
    }

    #[test]
    fn a_series_over_a_number_is_one_aggregate_over_the_number() {
        assert_eq!(
            rewritten(
                "service_ns / 1000000",
                "avg",
                "{phase=\"probe\"}",
                "by (conc)"
            ),
            "avg(service_ns{phase=\"probe\"}) by(conc) / 1000000"
        );
    }

    #[test]
    fn two_series_are_two_aggregates() {
        assert_eq!(
            rewritten(
                "(errors / total) * 100",
                "sum",
                "{phase=\"probe\"}",
                "by (conc)"
            ),
            "(sum(errors{phase=\"probe\"}) by(conc) / sum(total{phase=\"probe\"}) by(conc)) * 100"
        );
    }

    #[test]
    fn a_rollup_is_aggregated_whole_and_its_selector_takes_the_matchers() {
        assert_eq!(
            rewritten("rate(ops_total[1m]) / 2", "avg", "{k=~\"1|10\"}", ""),
            "avg(rate(ops_total{k=~\"1|10\"}[1m])) / 2"
        );
    }

    #[test]
    fn a_selectors_own_matchers_stay() {
        assert_eq!(
            rewritten(
                "ops{kind=\"read\"} / 2",
                "avg",
                "{phase=\"probe\"}",
                "by (conc)"
            ),
            "avg(ops{kind=\"read\",phase=\"probe\"}) by(conc) / 2"
        );
    }

    #[test]
    fn written_aggregates_take_the_grouping_they_lack() {
        let mut expr = crate::parse("max(a) / max(b) by (k) / 1000").unwrap();
        add_matchers(&mut expr, &parse_matchers("{phase=\"probe\"}").unwrap());
        group_aggregates(&mut expr, parse_grouping("by (conc)").unwrap().as_ref()).unwrap();
        assert_eq!(
            pretty_string(&expr),
            "(max(a{phase=\"probe\"}) by(conc) / max(b{phase=\"probe\"}) by(k)) / 1000"
        );
    }

    #[test]
    fn a_bare_series_cannot_take_a_grouping() {
        let mut expr = crate::parse("max(a) / b").unwrap();
        let err =
            group_aggregates(&mut expr, parse_grouping("by (conc)").unwrap().as_ref()).unwrap_err();
        assert!(err.contains("`b` is not an aggregate"), "{err}");
    }

    #[test]
    fn arithmetic_is_told_from_a_call() {
        assert!(is_arithmetic(&crate::parse("a / 1000").unwrap()));
        assert!(is_arithmetic(&crate::parse("(a / 1000)").unwrap()));
        assert!(!is_arithmetic(&crate::parse("avg(a / 1000)").unwrap()));
        assert!(!is_arithmetic(&crate::parse("a").unwrap()));
    }

    #[test]
    fn the_families_an_expression_reads_are_its_selectors_names() {
        let mut expr = crate::parse(
            "max(max_over_time(ops_total{phase=\"p\"}[30d])) by (k) / avg(ops_total + errors)",
        )
        .unwrap();
        assert_eq!(metric_names(&mut expr), vec!["ops_total", "errors"]);
        assert!(metric_names(&mut crate::parse("1 + 1").unwrap()).is_empty());
    }

    #[test]
    fn matchers_joined_by_or_are_refused() {
        let err = parse_matchers("{a=\"1\" or b=\"2\"}").unwrap_err();
        assert!(err.contains("joined by `or`"), "{err}");
    }
}
