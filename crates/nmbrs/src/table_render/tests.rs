// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Tables rendered from a session db, end to end: the declaration is
//! parsed as a workload's is, the values are read through the same
//! source a report reads, and the markdown is what the file gets.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use nmbrs_metrics::labels::Labels;
use nmbrs_metrics::queryapi::sqlite::ExecutionSelection;
use nmbrs_metrics::reporters::sqlite::SqliteReporter;
use nmbrs_metrics::scheduler::Reporter;
use nmbrs_metrics::snapshot::MetricSet;
use nmbrs_workload::report::reference::parse_reference;
use nmbrs_workload::report::table_spec::TableSpec;

use super::grid::Grid;
use crate::report_source::ReportSource;

/// One gauge sample: its family, its labels and its value.
type Gauge<'a> = (&'a str, &'a [(&'a str, &'a str)], f64);

/// A session that measured two table states: recall at two re-rank
/// depths, and a p99 (in nanoseconds) and a rate at two levels of
/// requests in flight.
fn session(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nmbrs_table_render_{name}"));
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("metrics.db");
    // Each test owns its db by name; a rerun starts it over.
    let _ = std::fs::remove_file(&db);
    let mut reporter = SqliteReporter::new(&db).unwrap();
    reporter.insert_execution_start("s", 1, "run", None, 0, "", "");
    let gauges: &[Gauge] = &[
        (
            "recall_mean",
            &[("table_state", "live"), ("rerank_k", "100")],
            0.91,
        ),
        (
            "recall_mean",
            &[("table_state", "live"), ("rerank_k", "400")],
            0.95,
        ),
        (
            "recall_mean",
            &[("table_state", "compacted"), ("rerank_k", "100")],
            0.97,
        ),
        (
            "recall_mean",
            &[("table_state", "compacted"), ("rerank_k", "400")],
            0.99,
        ),
        (
            "search_p99_ns",
            &[("table_state", "live"), ("conc", "1")],
            6_460_000.0,
        ),
        (
            "search_p99_ns",
            &[("table_state", "live"), ("conc", "16")],
            21_300_000.0,
        ),
        (
            "search_p99_ns",
            &[("table_state", "compacted"), ("conc", "1")],
            5_200_000.0,
        ),
        (
            "search_p99_ns",
            &[("table_state", "compacted"), ("conc", "16")],
            9_870_000.0,
        ),
        (
            "search_rate",
            &[("table_state", "live"), ("conc", "1")],
            148.2,
        ),
        (
            "search_rate",
            &[("table_state", "live"), ("conc", "16")],
            1204.6,
        ),
        (
            "search_rate",
            &[("table_state", "compacted"), ("conc", "1")],
            190.4,
        ),
        (
            "search_rate",
            &[("table_state", "compacted"), ("conc", "16")],
            7141.3,
        ),
    ];
    for (family, labels, value) in gauges {
        let mut set = MetricSet::new(Duration::from_secs(1));
        let mut l = Labels::of("session", "s").with("exec_id", "1");
        for (k, v) in *labels {
            l = l.with(*k, *v);
        }
        set.insert_gauge(*family, l, *value, Instant::now());
        reporter.report(&set);
    }
    reporter.flush();
    db
}

fn source(db: &Path, reference: &str) -> ReportSource {
    ReportSource::open(
        db,
        ExecutionSelection::LatestPerInstance,
        &parse_reference(reference).unwrap(),
    )
    .unwrap()
    .expect("the session has samples")
}

fn markdown(db: &Path, reference: &str, body: &str) -> String {
    let spec = TableSpec::parse(body).unwrap().0;
    super::render(&source(db, reference), &spec, "md", "t")
        .unwrap()
        .markdown
}

/// The cells of each line of a markdown table, trimmed.
fn cells(table: &str) -> Vec<Vec<String>> {
    table
        .lines()
        .map(|l| {
            l.trim_matches('|')
                .split(" | ")
                .map(|c| c.trim().to_string())
                .collect()
        })
        .collect()
}

#[test]
fn a_pivot_lays_a_labels_values_across_and_a_reference_sits_beside_them() {
    let db = session("pivot");
    let out = markdown(
        &db,
        "published_recall{rerank_k=\"100\"} 0.9800\npublished_recall{rerank_k=\"400\"} 0.9929\n",
        r#"
        group_by: rerank_k
        pivot: table_state
        key rerank_k:
          title: Re-rank depth
          unit: rows
        key table_state:
          value live: Live
          value compacted: Compacted
        column recall:
          query: max(recall_mean) by (table_state, rerank_k)
          title: "[table_state]: recall@10"
          unit: fraction
          precision: 4
        column published:
          query: max(published_recall) by (rerank_k)
          title: "Published: recall@10"
          unit: fraction
          precision: 4
        "#,
    );
    let got = cells(&out);
    assert_eq!(
        got[0],
        [
            "Re-rank depth (rows)",
            "Live: recall@10 (fraction)",
            "Compacted: recall@10 (fraction)",
            "Published: recall@10 (fraction)"
        ],
        "{out}"
    );
    assert_eq!(got[2], ["100", "0.9100", "0.9700", "0.9800"], "{out}");
    assert_eq!(got[3], ["400", "0.9500", "0.9900", "0.9929"], "{out}");
    assert_eq!(got.len(), 4, "{out}");
}

#[test]
fn a_spread_column_without_a_placeholder_is_headed_by_the_value() {
    let db = session("pivot_default_heading");
    let out = markdown(
        &db,
        "",
        "group_by: conc\npivot: table_state\nquery: p99: max(search_p99_ns) by (table_state, conc)\n",
    );
    let got = cells(&out);
    // Natural order where no `key` names one, and the unit the values
    // reach: every cell of the declared column shares it.
    assert_eq!(
        got[0],
        ["conc", "compacted: p99 (ms)", "live: p99 (ms)"],
        "{out}"
    );
    assert_eq!(got[2], ["1", "5.2", "6.46"], "{out}");
    assert_eq!(got[3], ["16", "9.87", "21.3"], "{out}");
}

#[test]
fn a_turned_table_has_a_row_for_each_measure() {
    let db = session("turned");
    let out = markdown(
        &db,
        "",
        r#"
        group_by: table_state
        transpose: true
        key table_state:
          value live: Live
          value compacted: Compacted
        column recall_400:
          query: max(recall_mean{rerank_k="400"}) by (table_state)
          title: Recall@10 at re-rank depth 400
          precision: 4
        column p99:
          query: max(search_p99_ns{conc="1"}) by (table_state)
          title: p99 at 1 in flight
          unit: ms
          precision: 2
          note: one search at a time
        column peak:
          query: max(search_rate) by (table_state)
          title: Peak throughput
          unit: QPS
          scale: none
          precision: 0
        "#,
    );
    let got = cells(&out);
    assert_eq!(got[0], ["Measure", "Live", "Compacted"], "{out}");
    assert_eq!(
        got[2],
        ["Recall@10 at re-rank depth 400", "0.9500", "0.9900"],
        "{out}"
    );
    assert_eq!(
        got[3],
        [
            "p99 at 1 in flight (ms)<br>one search at a time",
            "6.46",
            "5.20"
        ],
        "{out}"
    );
    assert_eq!(got[4], ["Peak throughput (QPS)", "1,205", "7,141"], "{out}");
}

#[test]
fn a_turned_table_with_no_rows_has_one_column_of_values() {
    let db = session("turned_lone");
    let out = markdown(
        &db,
        "",
        "transpose: true\nvalue_title: This run\n\
         column best:\n  query: max(recall_mean)\n  title: Best recall@10\n  precision: 2\n",
    );
    let got = cells(&out);
    assert_eq!(got[0], ["Measure", "This run"], "{out}");
    assert_eq!(got[2], ["Best recall@10", "0.99"], "{out}");
}

#[test]
fn csv_cells_are_data_and_take_no_digit_grouping() {
    let db = session("csv");
    let spec = TableSpec::parse(
        "group_by: conc\ncolumn peak:\n  query: max(search_rate) by (conc)\n  title: Peak, all states\n  unit: QPS\n  scale: none\n  precision: 0\n",
    )
    .unwrap()
    .0;
    let out = super::render(&source(&db, ""), &spec, "csv", "t")
        .unwrap()
        .markdown;
    assert_eq!(out, "conc,\"Peak, all states (QPS)\"\n1,190\n16,7141\n");
}

#[test]
fn a_reference_named_as_a_recorded_metric_is_refused() {
    let db = session("collision");
    let err = ReportSource::open(
        &db,
        ExecutionSelection::LatestPerInstance,
        &parse_reference("recall_mean{rerank_k=\"100\"} 0.5\n").unwrap(),
    )
    .err()
    .expect("a reference never stands in for a recorded value");
    assert!(err.contains("`recall_mean`"), "{err}");
}

#[test]
fn a_ratio_to_a_reference_is_arithmetic() {
    let db = session("ratio");
    let out = markdown(
        &db,
        "published_rate{conc=\"1\"} 100\npublished_rate{conc=\"16\"} 1000\n",
        "group_by: conc\n\
         column ratio:\n  query: max(search_rate{table_state=\"compacted\"}) by (conc) / max(published_rate) by (conc)\n  title: Compacted over published\n  unit: x\n  precision: 2\n",
    );
    let got = cells(&out);
    assert_eq!(got[2], ["1", "1.90"], "{out}");
    assert_eq!(got[3], ["16", "7.14"], "{out}");
}

#[test]
fn what_a_table_cannot_lay_out_is_said() {
    let db = session("warnings");
    let src = source(&db, "");
    // A label no result carries.
    let spec = TableSpec::parse("group_by: depth\nquery: r: max(recall_mean) by (rerank_k)\n")
        .unwrap()
        .0;
    let grid = Grid::build(&src, &spec, "t").unwrap();
    assert!(
        grid.warnings
            .iter()
            .any(|w| w.contains("groups by `depth`") && w.contains("rerank_k")),
        "{:?}",
        grid.warnings
    );
    // A label the expression keeps and the table does not lay out.
    let spec = TableSpec::parse("group_by: rerank_k\nquery: r: recall_mean\n")
        .unwrap()
        .0;
    let grid = Grid::build(&src, &spec, "t").unwrap();
    assert!(
        grid.warnings.iter().any(|w| w.contains("already filled")),
        "{:?}",
        grid.warnings
    );
    // A pivot label no result carries.
    let spec = TableSpec::parse(
        "group_by: rerank_k\npivot: state\nquery: r: max(recall_mean) by (rerank_k)\n",
    )
    .unwrap()
    .0;
    let grid = Grid::build(&src, &spec, "t").unwrap();
    assert!(
        grid.warnings
            .iter()
            .any(|w| w.contains("no column is spread")),
        "{:?}",
        grid.warnings
    );
}

#[test]
fn a_time_unit_that_cannot_be_converted_fails_the_table_and_names_the_column() {
    let db = session("unit_error");
    let spec = TableSpec::parse(
        "group_by: conc\ncolumn rate:\n  query: max(search_rate) by (conc)\n  unit: ms\n",
    )
    .unwrap()
    .0;
    let err = super::render(&source(&db, ""), &spec, "md", "t")
        .err()
        .unwrap();
    assert!(
        err.contains("column `rate`") && err.contains("`stored:`"),
        "{err}"
    );
}

#[test]
fn a_table_with_no_series_renders_as_nothing() {
    let db = session("empty");
    let spec = TableSpec::parse("query: n: max(never_recorded)\n")
        .unwrap()
        .0;
    assert!(
        super::render(&source(&db, ""), &spec, "md", "t")
            .unwrap()
            .is_empty()
    );
}
