// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Arithmetic in a plot's compact pair (SRD-116 §5).
//!
//! `(rate_metric, time_metric / 1000000){…} by (…)`: the selector and
//! the grouping after the parentheses apply to every metric selector
//! inside them. An element with no arithmetic is expanded as text, as
//! it always has been, so the queries of plots already written do not
//! change. An element that is arithmetic is read by the MetricsQL
//! parser and rewritten operand by operand.

use nmbrs_metricsql::operand_rewrite::{
    add_matchers, aggregate_operands, group_aggregates, is_arithmetic, parse_grouping,
    parse_matchers,
};
use nmbrs_metricsql::prettifier::pretty_string;

/// Expand an arithmetic element of a pair whose aggregation is implied
/// or named once (`(x, y){…} by (…)`, `max(x, y){…} by (…)`): each
/// operand that reads a series becomes `func(operand{matchers})` with
/// the grouping.
///
/// `None` when the element is not arithmetic, or cannot be read: the
/// caller expands it as text, and a malformed element fails where the
/// query is evaluated, with the parser's own message.
pub(super) fn aggregate_each(
    func: &str,
    element: &str,
    matchers: &str,
    grouping: &str,
) -> Option<String> {
    let mut expr = nmbrs_metricsql::parse(element).ok()?;
    if !is_arithmetic(&expr) {
        return None;
    }
    add_matchers(&mut expr, &parse_matchers(matchers).ok()?);
    aggregate_operands(&mut expr, func, parse_grouping(grouping).ok()?.as_ref());
    Some(pretty_string(&expr))
}

/// Expand an arithmetic element of a pair whose elements carry their
/// own aggregation (`(max(x), max(y) / 1000, {…}) by (…)`): each
/// selector takes the matchers, and each aggregate the grouping.
///
/// `None` when the element is not arithmetic, cannot be read, or has
/// an operand the grouping cannot apply to.
pub(super) fn qualify_each(element: &str, matchers: &str, grouping: &str) -> Option<String> {
    let mut expr = nmbrs_metricsql::parse(element).ok()?;
    if !is_arithmetic(&expr) {
        return None;
    }
    add_matchers(&mut expr, &parse_matchers(matchers).ok()?);
    group_aggregates(&mut expr, parse_grouping(grouping).ok()?.as_ref()).ok()?;
    Some(pretty_string(&expr))
}

#[cfg(test)]
mod tests {
    use super::super::try_decompose_compact_pair;

    #[test]
    fn an_implied_average_is_taken_of_each_operand() {
        let pair = try_decompose_compact_pair(
            "(cycles_total_rate, cycles_servicetime_p50 / 1000000){phase=\"sweep\"} by (conc)",
        )
        .unwrap();
        // The plain element expands as it always has.
        assert_eq!(
            pair.x_query,
            "avg(cycles_total_rate{phase=\"sweep\"}) by (conc)"
        );
        assert_eq!(
            pair.y_query,
            "avg(cycles_servicetime_p50{phase=\"sweep\"}) by(conc) / 1000000"
        );
    }

    #[test]
    fn a_named_aggregation_is_taken_of_each_operand() {
        let pair = try_decompose_compact_pair("max(ops, errors / ops){phase=\"sweep\"} by (conc)")
            .unwrap();
        assert_eq!(pair.x_query, "max(ops{phase=\"sweep\"}) by (conc)");
        assert_eq!(
            pair.y_query,
            "max(errors{phase=\"sweep\"}) by(conc) / max(ops{phase=\"sweep\"}) by(conc)"
        );
    }

    #[test]
    fn elements_with_their_own_aggregation_take_the_grouping_each() {
        let pair = try_decompose_compact_pair(
            "(max(ops), max(service_ns) / 1000000, {phase=\"sweep\"}) by (conc)",
        )
        .unwrap();
        assert_eq!(
            pair.y_query,
            "max(service_ns{phase=\"sweep\"}) by(conc) / 1000000"
        );
    }
}
