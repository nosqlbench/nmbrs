// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Tests of the table body grammar.

use super::super::present::{Scale, TimeUnitName};
use super::*;

fn spec(body: &str) -> TableSpec {
    TableSpec::parse(body).expect("parses").0
}

#[test]
fn short_and_block_columns_interleave_in_declaration_order() {
    let s = spec(
        "group_by: conc\n\
         column p99:\n  query: avg(lat_p99) by (conc)\n  title: Serial p99\n  unit: ms\n  precision: 2\n\
         query: qps: max(rate) by (conc)\n\
         column rows:\n  query: max(rows_total) by (conc)\n  scale: none\n",
    );
    let names: Vec<&str> = s.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["p99", "qps", "rows"]);
    assert_eq!(s.columns[0].present.title.as_deref(), Some("Serial p99"));
    assert_eq!(s.columns[0].present.time_unit(), Some(TimeUnitName::Ms));
    assert_eq!(s.columns[0].present.precision, Some(2));
    assert_eq!(s.columns[1].present, Presentation::default());
    assert_eq!(s.columns[2].present.scale, Scale::None);
    assert_eq!(s.group_by, ["conc"]);
}

#[test]
fn a_query_line_after_a_complete_block_is_a_column_of_its_own() {
    let s = spec("column a:\n  query: max(x)\n  title: A\nquery: b: max(y)\nquery: max(z)\n");
    assert_eq!(s.columns.len(), 3);
    assert_eq!(s.columns[1].name, "b");
    assert_eq!(s.columns[2].name, "value");
}

#[test]
fn a_block_query_keeps_colons_that_are_part_of_the_expression() {
    let s = spec("column a:\n  query: max(x{phase=\"load\"}) by (k)\n");
    assert_eq!(s.columns[0].query, "max(x{phase=\"load\"}) by (k)");
}

#[test]
fn a_column_without_a_query_is_refused() {
    let err = TableSpec::parse("column a:\n  title: A\n").unwrap_err();
    assert!(err.contains("column 'a' has no `query:`"), "{err}");
}

#[test]
fn an_unknown_block_field_lists_the_fields() {
    let err = TableSpec::parse("column a:\n  query: max(x)\n  colour: red\n").unwrap_err();
    assert!(err.contains("`colour` is not a field"), "{err}");
    assert!(
        err.contains("title, unit, stored, precision, scale, note"),
        "{err}"
    );
}

#[test]
fn the_removed_header_line_names_its_replacements() {
    let err = TableSpec::parse("query: a: max(x)\nheader a: last(x)\n").unwrap_err();
    assert!(err.contains("`note:`") && err.contains("`title:`"), "{err}");
}

#[test]
fn keys_carry_titles_and_the_order_of_their_values() {
    let s = spec(
        "group_by: table_state, trace_point\n\
         key trace_point:\n  title: When traced\n  value 2_after: After the sweep\n  value 1_before: Before the sweep\n\
         key table_state:\n  title: \"Table state\"\n  value \"as found\": As it stood\n\
         query: n: max(x) by (table_state, trace_point)\n",
    );
    let k = s.key("trace_point").unwrap();
    assert_eq!(k.title.as_deref(), Some("When traced"));
    assert_eq!(k.shown("1_before"), "Before the sweep");
    assert_eq!(k.shown("3_other"), "3_other");
    assert!(k.rank("2_after") < k.rank("1_before"));
    assert_eq!(k.rank("3_other"), usize::MAX);
    assert_eq!(
        s.key("table_state").unwrap().shown("as found"),
        "As it stood"
    );
}

#[test]
fn a_key_for_a_label_the_table_does_not_use_is_refused() {
    let err =
        TableSpec::parse("group_by: a\nkey b:\n  title: B\nquery: max(x) by (a)\n").unwrap_err();
    assert!(err.contains("neither `group_by` nor `pivot`"), "{err}");
}

#[test]
fn a_label_is_down_or_across_never_both() {
    let err = TableSpec::parse("group_by: a, s\npivot: s\nquery: max(x) by (a, s)\n").unwrap_err();
    assert!(err.contains("both `group_by` and `pivot`"), "{err}");
}

#[test]
fn transpose_refuses_pivot_and_state() {
    let err = TableSpec::parse("transpose: true\npivot: s\nquery: max(x) by (s)\n").unwrap_err();
    assert!(err.contains("`transpose` and `pivot`"), "{err}");
    let err = TableSpec::parse("transpose: true\nstate: max(d)\nquery: max(x)\n").unwrap_err();
    assert!(err.contains("`transpose` and `state`"), "{err}");
    assert!(TableSpec::parse("transpose: sideways\n").is_err());
}

#[test]
fn lines_the_table_grammar_does_not_own_are_handed_back() {
    let (s, rest) =
        TableSpec::parse("executions: all\nrecall; mean(recall) over profile~label\n").unwrap();
    assert!(s.columns.is_empty());
    assert_eq!(
        rest,
        ["executions: all", "recall; mean(recall) over profile~label"]
    );
}

#[test]
fn the_older_named_query_form_still_reads() {
    let s = spec("query qps: max(rate)\n");
    assert_eq!(s.columns[0].name, "qps");
    assert_eq!(s.columns[0].query, "max(rate)");
}

#[test]
fn a_duplicate_column_or_value_is_refused() {
    assert!(TableSpec::parse("query: a: max(x)\nquery: a: max(y)\n").is_err());
    assert!(
        TableSpec::parse("group_by: k\nkey k:\n  value a: A\n  value a: B\nquery: max(x)\n")
            .is_err()
    );
}

fn report(yaml: &str) -> Result<crate::report::Report, String> {
    let value: serde_json::Value = serde_yaml::from_str(yaml).unwrap();
    crate::report::parse_report(&value).map(|p| p.report)
}

/// The expression of each column of the report's one table.
fn queries(report: &crate::report::Report) -> Vec<(String, String)> {
    let item = report.items().next().expect("one item");
    TableSpec::parse(&item.body)
        .expect("parses")
        .0
        .columns
        .into_iter()
        .map(|c| (c.name, c.query))
        .collect()
}

#[test]
fn a_query_written_folded_is_the_lines_indented_under_it() {
    let parsed = report(
        "page: |\n  table t:\n    group_by: a\n    column both:\n      query: >-\n        \
         max(x) by (a)\n        and on (a) max(y) by (a)   # a comment\n      title: Both\n    \
         query: short: >-\n      sum(z)\n        by (a)\n    query: plain: max(w) by (a)\n",
    )
    .unwrap();
    assert_eq!(
        queries(&parsed),
        [
            (
                "both".to_string(),
                "max(x) by (a) and on (a) max(y) by (a)".to_string()
            ),
            ("short".to_string(), "sum(z) by (a)".to_string()),
            ("plain".to_string(), "max(w) by (a)".to_string()),
        ]
    );
    // Stored with the session, it is one line, and reads back the same.
    let stored = parsed.stored_items();
    let again = crate::report::parse_persisted_item(&stored[0].1).unwrap();
    let spec = TableSpec::parse(&again.body).unwrap().0;
    assert_eq!(
        spec.columns[0].query,
        "max(x) by (a) and on (a) max(y) by (a)"
    );
    assert_eq!(spec.columns[0].present.title.as_deref(), Some("Both"));
}

#[test]
fn a_folded_query_with_nothing_under_it_has_no_expression() {
    let err = report("page: |\n  table t:\n    column a:\n      query: >-\n      title: A\n")
        .unwrap_err();
    assert!(err.contains("`query:` has no expression"), "{err}");
}

#[test]
fn only_a_query_line_folds() {
    assert_eq!(folded_query_head("query: >-"), Some("query:"));
    assert_eq!(folded_query_head("query: rate: >-"), Some("query: rate:"));
    assert_eq!(folded_query_head("query: max(x) >-"), None);
    assert_eq!(folded_query_head("title: >-"), None);
}
