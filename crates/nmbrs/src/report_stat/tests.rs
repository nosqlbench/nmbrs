// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The stats of a report gathered into rows.

use nmbrs_workload::report::{Kind, ReportItem, Style, parse_report};

use super::{members, names, rows};
use crate::report_cmd::ResolvedItem;

/// A report's items resolved as a render resolves them, with no
/// params and no views.
fn resolved(yaml: &str) -> Vec<ResolvedItem> {
    let value: serde_json::Value = serde_yaml::from_str(yaml).expect("yaml");
    let report = parse_report(&value).expect("report").report;
    let mut out = Vec::new();
    for group in &report.groups {
        for item in &group.items {
            let item: &ReportItem = item;
            let style: Style = report.effective_style(group, item);
            out.push(crate::report_cmd::resolve_item_for_test(item, &style));
        }
    }
    out
}

const REPORT: &str = r#"
headline: |
  stat peak label "At a glance":
    query: max(ops_total_rate)
    title: Peak
  stat p99:
    query: avg(ops_p99)
    unit: ms

  text between label "Between":
    Words.

  stat depth:
    query: sum(depth)
"#;

#[test]
fn the_stats_of_a_row_become_one_item_named_for_the_row() {
    let items = rows(resolved(REPORT));
    let shape: Vec<(Kind, &str, Option<&str>)> = items
        .iter()
        .map(|i| (i.kind, i.name.as_str(), i.label.as_deref()))
        .collect();
    assert_eq!(
        shape,
        [
            (Kind::Stat, "peak", Some("At a glance")),
            (Kind::Text, "between", Some("Between")),
            (Kind::Stat, "depth", Some("Headline")),
        ]
    );
    assert_eq!(members(&items[0]), ["peak", "p99"]);
    assert_eq!(members(&items[2]), ["depth"]);
    // The row's body is its stats as the columns of a table.
    let (spec, _) =
        nmbrs_workload::report::table_spec::TableSpec::parse(&items[0].body).expect("a table body");
    assert!(spec.group_by.is_empty());
    assert_eq!(spec.columns[0].present.title.as_deref(), Some("Peak"));
    assert_eq!(spec.columns[1].query, "avg(ops_p99)");
    assert_eq!(spec.columns[1].present.unit.as_deref(), Some("ms"));
}

#[test]
fn a_row_read_back_one_stat_at_a_time_is_the_same_row() {
    let value: serde_json::Value = serde_yaml::from_str(REPORT).expect("yaml");
    let report = parse_report(&value).expect("report").report;
    let stored: Vec<ResolvedItem> = report
        .stored_items()
        .iter()
        .map(|(_, text)| {
            let item = nmbrs_workload::report::parse_persisted_item(text).expect("stored item");
            crate::report_cmd::resolve_item_for_test(&item, &item.style)
        })
        .collect();
    let from_session = rows(stored);
    let from_workload = rows(resolved(REPORT));
    let shape = |items: &[ResolvedItem]| -> Vec<(String, Option<String>, Vec<String>)> {
        items
            .iter()
            .filter(|i| i.kind == Kind::Stat)
            .map(|i| (i.name.clone(), i.label.clone(), members(i)))
            .collect()
    };
    assert_eq!(shape(&from_session), shape(&from_workload));
}

#[test]
fn every_stat_of_a_workload_is_a_name_that_selects_its_row() {
    let dir = tempfile::tempdir().expect("a directory of this test's own");
    let path = dir.path().join("stats.yaml");
    let body: String = REPORT.lines().map(|l| format!("  {l}\n")).collect();
    std::fs::write(
        &path,
        format!(
            "phases:\n  only:\n    adapter: stdout\n    cycles: 1\n    ops:\n      one:\n        stmt: \"x\"\nreport:\n{body}"
        ),
    )
    .unwrap();
    assert_eq!(names(Some(&path), None), ["peak", "p99", "depth"]);
    // Nothing to read is nothing to offer.
    assert!(names(Some(&dir.path().join("absent.yaml")), None).is_empty());
}
