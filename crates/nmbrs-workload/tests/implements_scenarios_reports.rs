// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! SRD-108: what an implementation may declare beside its op bodies.
//! Its scenarios are added and may include the blueprint's; its report
//! merges by group name; a block that binding does not take is refused.

use nmbrs_workload::implements::bind_implementation;
use nmbrs_workload::model::{ScenarioNode, Workload};
use std::collections::HashMap;

fn parse(yaml: &str) -> Workload {
    nmbrs_workload::parse::parse_workload(yaml, &HashMap::new()).expect("parse test workload")
}

const BLUEPRINT: &str = r#"
scenarios:
  default:
    - probe
  search_perf:
    - probe
phases:
  probe:
    cycles: 4
    ops:
      search:
        abstract:
          yields:
            key: str
report:
  defaults:
    palette: wong
    width: 800
  suite_section: |
    table by_phase:
      query: ops: sum(cycles_total) by (phase)
  key_section: |
    table headline:
      query: ops: sum(cycles_total)
"#;

fn implementation(extra: &str) -> Workload {
    parse(&format!(
        r#"
implements: blueprint
phases:
  probe:
    ops:
      search:
        stmt: "SEARCH"
        captures: "[key]"
{extra}"#
    ))
}

fn bound(extra: &str) -> Result<Workload, String> {
    let mut blueprint = parse(BLUEPRINT);
    bind_implementation(&mut blueprint, implementation(extra))?;
    Ok(blueprint)
}

/// An implementation scenario is added beside the blueprint's, and its
/// include of a blueprint scenario resolves to that scenario's nodes.
#[test]
fn an_implementation_scenario_includes_a_blueprint_scenario() {
    let workload = bound(
        r#"
scenarios:
  matrix:
    - for: 'tier in ["1m", "10m"]'
      phases:
        - scenario: search_perf
"#,
    )
    .expect("bind");
    assert!(workload.scenarios.contains_key("default"));
    assert!(workload.scenarios.contains_key("search_perf"));
    let matrix = &workload.scenarios["matrix"];
    let ScenarioNode::Comprehension { children, .. } = &matrix[0] else {
        panic!("matrix[0] is not a comprehension: {:?}", matrix[0]);
    };
    let ScenarioNode::IncludedScenario { name, children } = &children[0] else {
        panic!("not an include: {:?}", children[0]);
    };
    assert_eq!(name, "search_perf");
    assert!(
        matches!(&children[0], ScenarioNode::Phase(p) if p == "probe"),
        "include resolved to {children:?}"
    );
}

/// An implementation does not redefine a blueprint scenario, `default`
/// included.
#[test]
fn an_implementation_scenario_may_not_redefine_a_blueprints() {
    for name in ["default", "search_perf"] {
        let err = bound(&format!("scenarios:\n  {name}:\n    - probe\n")).unwrap_err();
        assert!(
            err.contains(name) && err.contains("already"),
            "{name}: {err}"
        );
    }
}

/// An include of a scenario neither document declares is refused when
/// the implementation binds.
#[test]
fn an_unknown_include_is_refused_at_binding() {
    let err = bound("scenarios:\n  matrix:\n    - scenario: nowhere\n").unwrap_err();
    assert!(err.contains("nowhere"), "{err}");
}

/// A new group is appended, a group of the same name replaces the
/// blueprint's in place, and `none` removes one.
#[test]
fn an_implementation_report_merges_by_group_name() {
    let workload = bound(
        r#"
report:
  defaults:
    width: 1024
  key_section: none
  suite_section: |
    table by_tier:
      query: ops: sum(cycles_total) by (tier)
  campaign_section: |
    table cells:
      query: ops: sum(cycles_total) by (ds)
"#,
    )
    .expect("bind");
    let groups: Vec<&str> = workload
        .report
        .groups
        .iter()
        .map(|g| g.name.as_str())
        .collect();
    assert_eq!(groups, ["suite_section", "campaign_section"]);
    let items: Vec<&str> = workload.report.items().map(|i| i.name.as_str()).collect();
    assert_eq!(items, ["by_tier", "cells"]);
    // Ordinals are restamped across the merged report.
    let orders: Vec<Option<usize>> = workload.report.items().map(|i| i.order).collect();
    assert_eq!(orders, [Some(0), Some(1)]);
    assert!(
        workload.report_warnings.is_empty(),
        "{:?}",
        workload.report_warnings
    );
}

/// `none` for a group the blueprint does not have removes nothing, and
/// says so.
#[test]
fn removing_a_group_that_is_not_inherited_warns() {
    let workload = bound("report:\n  no_such_section: none\n").expect("bind");
    assert_eq!(workload.report.groups.len(), 2);
    assert!(
        workload
            .report_warnings
            .iter()
            .any(|w| w.contains("no_such_section") && w.contains("none is inherited")),
        "{:?}",
        workload.report_warnings
    );
}

/// The same holds for a document that binds to nothing.
#[test]
fn none_in_a_standalone_report_warns_and_is_dropped() {
    let workload = parse(
        r#"
phases:
  p:
    ops:
      o:
        stmt: "x"
report:
  gone: none
  kept: |
    table t:
      query: ops: sum(cycles_total)
"#,
    );
    let groups: Vec<&str> = workload
        .report
        .groups
        .iter()
        .map(|g| g.name.as_str())
        .collect();
    assert_eq!(groups, ["kept"]);
    assert!(
        workload.report_warnings.iter().any(|w| w.contains("gone")),
        "{:?}",
        workload.report_warnings
    );
}

/// An item name declared by an added group and by a kept blueprint
/// group is a duplicate, as within one document.
#[test]
fn a_merged_report_keeps_item_names_unique() {
    let err = bound(
        r#"
report:
  campaign_section: |
    table headline:
      query: ops: sum(cycles_total) by (ds)
"#,
    )
    .unwrap_err();
    assert!(
        err.contains("duplicate") && err.contains("headline"),
        "{err}"
    );
}

/// Two groups may write to one file: a `file` directive is a scope,
/// not a named item.
#[test]
fn two_groups_may_name_the_same_file() {
    let workload = parse(
        r#"
phases:
  p:
    ops:
      o:
        stmt: "x"
report:
  first: |
    file out.md label 'Title'
    table a:
      query: ops: sum(cycles_total)
  second: |
    file out.md
    table b:
      query: ops: sum(cycles_total)
"#,
    );
    let targets: Vec<Option<&str>> = workload
        .report
        .items()
        .filter(|i| i.name == "a" || i.name == "b")
        .map(|i| i.target_file.as_deref())
        .collect();
    assert_eq!(targets, [Some("out.md"), Some("out.md")]);
}

/// One file has one label.
#[test]
fn one_file_two_labels_is_refused() {
    let err = nmbrs_workload::parse::parse_workload(
        r#"
phases:
  p:
    ops:
      o:
        stmt: "x"
report:
  first: |
    file out.md label 'One'
    table a:
      query: ops: sum(cycles_total)
  second: |
    file out.md label 'Two'
    table b:
      query: ops: sum(cycles_total)
"#,
        &HashMap::new(),
    )
    .unwrap_err();
    assert!(err.contains("out.md") && err.contains("one label"), "{err}");
}

/// A block binding does not take is refused, by name.
#[test]
fn an_untaken_block_is_refused() {
    let err = bound("status_metrics:\n  - \"recall*\"\n").unwrap_err();
    assert!(err.contains("status_metrics"), "{err}");
}

/// A label whose name is also a style word is a label where a label is
/// written: in `group_by:`, in a query's `by (...)`, and in a matcher.
#[test]
fn a_label_named_like_a_style_word_is_a_label() {
    let workload = parse(
        r#"
phases:
  p:
    ops:
      o:
        stmt: "x"
report:
  cells: |
    table by_size:
      group_by: ds, size
      query: ops: sum(cycles_total{color="red"}) by (ds, size, width)
"#,
    );
    let item = workload.report.find("by_size").expect("item");
    assert!(item.body.contains("group_by: ds, size"), "{}", item.body);
    assert!(item.body.contains("by (ds, size, width)"), "{}", item.body);
}

/// A line that opens with a bare style word is still a directive
/// missing its value.
#[test]
fn a_bare_style_word_opening_a_line_is_refused() {
    let err = nmbrs_workload::parse::parse_workload(
        r#"
phases:
  p:
    ops:
      o:
        stmt: "x"
report:
  cells: |
    table t:
      size
      query: ops: sum(cycles_total)
"#,
        &HashMap::new(),
    )
    .unwrap_err();
    assert!(err.contains("`size` requires a value"), "{err}");
}
