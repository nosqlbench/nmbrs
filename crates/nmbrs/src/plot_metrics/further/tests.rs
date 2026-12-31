// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A repeated axis key, and the order `y-legends` names queries in.

use super::super::parse_spec;
use super::*;

#[test]
fn a_repeated_axis_key_adds_a_query_to_the_axis() {
    let opts = parse_spec(
        "x1: avg(rate) by (conc)\n\
         y1: avg(p50) by (conc)\n\
         y1: avg(p99) by (conc)\n\
         y2: avg(recall) by (conc)\n\
         y2: min(recall) by (conc)\n",
    )
    .unwrap();
    assert_eq!(opts.query.as_deref(), Some("avg(p50) by (conc)"));
    assert_eq!(opts.secondary_axes.len(), 1);
    assert_eq!(
        opts.further_queries,
        vec![
            FurtherQuery {
                axis: 1,
                query: "avg(p99) by (conc)".into(),
                legend: None
            },
            FurtherQuery {
                axis: 2,
                query: "min(recall) by (conc)".into(),
                legend: None
            },
        ]
    );
}

#[test]
fn legends_name_the_queries_axis_by_axis_in_declaration_order() {
    // The lines are out of axis order on purpose.
    let body = "x1: avg(rate) by (conc)\n\
                y2: avg(recall) by (conc)\n\
                y1: avg(p50) by (conc)\n\
                y1: avg(p99) by (conc)\n\
                y-legends: [p50, p99, recall]\n";
    let opts = parse_spec(body).unwrap();
    assert_eq!(opts.y_legend_format.as_deref(), Some("p50"));
    assert_eq!(opts.further_queries[0].legend.as_deref(), Some("p99"));
    assert_eq!(
        opts.secondary_axes[0].legend_format.as_deref(),
        Some("recall")
    );
    assert_eq!(
        y_queries_of(body).unwrap(),
        vec![
            ("p50".to_string(), "avg(p50) by (conc)".to_string()),
            ("p99".to_string(), "avg(p99) by (conc)".to_string()),
            ("recall".to_string(), "avg(recall) by (conc)".to_string()),
        ]
    );
}

#[test]
fn one_query_to_an_axis_is_one_legend_to_an_axis() {
    let opts =
        parse_spec("x: k\ny1: avg(a) by (k)\ny2: avg(b) by (k)\ny-legends: [first, second]\n")
            .unwrap();
    assert_eq!(opts.y_legend_format.as_deref(), Some("first"));
    assert_eq!(
        opts.secondary_axes[0].legend_format.as_deref(),
        Some("second")
    );
}

#[test]
fn more_legends_than_queries_is_refused() {
    let err = parse_spec("x: k\ny1: avg(a) by (k)\ny1: avg(b) by (k)\ny-legends: [a, b, c]\n")
        .unwrap_err();
    assert!(
        err.contains("3 entries supplied but only 2 y queries"),
        "{err}"
    );
}

#[test]
fn a_query_with_no_legend_is_headed_by_its_axis() {
    assert_eq!(
        y_queries_of("x: k\ny1: avg(a) by (k)\ny1: avg(b) by (k)\n").unwrap(),
        vec![
            ("y1".to_string(), "avg(a) by (k)".to_string()),
            ("y1".to_string(), "avg(b) by (k)".to_string()),
        ]
    );
}

#[test]
fn a_repeated_compact_pair_must_name_the_plots_x() {
    let same = parse_spec(
        "y1: (rate, p50){phase=\"s\"} by (conc)\n\
         y1: (rate, p99){phase=\"s\"} by (conc)\n",
    )
    .unwrap();
    assert_eq!(
        same.x_query.as_deref(),
        Some("avg(rate{phase=\"s\"}) by (conc)")
    );
    assert_eq!(
        same.further_queries[0].query,
        "avg(p99{phase=\"s\"}) by (conc)"
    );

    let err = parse_spec(
        "y1: (rate, p50){phase=\"s\"} by (conc)\n\
         y1: (other, p99){phase=\"s\"} by (conc)\n",
    )
    .unwrap_err();
    assert!(err.contains("a plot has one x"), "{err}");
}
