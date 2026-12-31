// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The `stat` item through a whole report: its fields, the rows its
//! stats form, and what a session stores of it (SRD-116 §4).

use super::column;
use crate::report::present::TimeUnitName;
use crate::report::{Destination, Kind, Report, parse_persisted_item, parse_report};

fn report(yaml: &str) -> Result<Report, String> {
    let value: serde_json::Value = serde_yaml::from_str(yaml).expect("yaml");
    parse_report(&value).map(|p| p.report)
}

const HEADLINE: &str = r#"
headline: |
  stat peak:
    query: max(ops_total_rate{phase="probe"})
    title: Peak throughput
    unit: ops/s
    precision: 0
    note: at the best level
  stat p99:
    query: >-
      avg(ops_servicetime_p99
          {phase="probe"})
    unit: ms
    stored: ns
    precision: 2

  text between label "Between":
    Words.

  stat hits label "Depth":
    query: sum(hits_total)
"#;

#[test]
fn a_stat_holds_the_fields_of_a_column() {
    let report = report(HEADLINE).unwrap();
    let items = &report.groups[0].items;
    assert_eq!(items[0].kind, Kind::Stat);

    let peak = column(&items[0].name, &items[0].body).unwrap();
    assert_eq!(peak.name, "peak");
    assert_eq!(peak.query, r#"max(ops_total_rate{phase="probe"})"#);
    assert_eq!(peak.present.title.as_deref(), Some("Peak throughput"));
    assert_eq!(peak.present.unit.as_deref(), Some("ops/s"));
    assert_eq!(peak.present.precision, Some(0));
    assert_eq!(peak.present.note.as_deref(), Some("at the best level"));

    // A folded query is one expression.
    let p99 = column(&items[1].name, &items[1].body).unwrap();
    assert_eq!(p99.query, r#"avg(ops_servicetime_p99 {phase="probe"})"#);
    assert_eq!(p99.present.stored, Some(TimeUnitName::Ns));
}

#[test]
fn stats_that_stand_together_are_one_row_headed_by_the_first() {
    let report = report(HEADLINE).unwrap();
    let items = &report.groups[0].items;
    let rows: Vec<(&str, Option<&str>, Option<&str>)> = items
        .iter()
        .filter(|i| i.kind == Kind::Stat)
        .map(|i| (i.name.as_str(), i.row.as_deref(), i.label.as_deref()))
        .collect();
    assert_eq!(
        rows,
        [
            // No label: the group's name heads the row.
            ("peak", Some("peak"), Some("Headline")),
            ("p99", Some("peak"), None),
            // An item between two stats ends the row.
            ("hits", Some("hits"), Some("Depth")),
        ]
    );
}

#[test]
fn a_stored_stat_reads_back_into_its_row() {
    let report = report(HEADLINE).unwrap();
    let stored = report.stored_items();
    let read = |name: &str| {
        let (_, text) = stored.iter().find(|(n, _)| n == name).unwrap();
        parse_persisted_item(text).unwrap()
    };
    let peak = read("peak");
    assert_eq!(peak.kind, Kind::Stat);
    assert_eq!(peak.row.as_deref(), Some("peak"));
    assert_eq!(peak.label.as_deref(), Some("Headline"));
    assert_eq!(
        column("peak", &peak.body).unwrap(),
        column("peak", &report.groups[0].items[0].body).unwrap()
    );
    // Read alone, the second stat is still in the first's row and has
    // taken no heading of its own.
    let p99 = read("p99");
    assert_eq!(p99.row.as_deref(), Some("peak"));
    assert_eq!(p99.label, None);
    assert_eq!(
        column("p99", &p99.body).unwrap().query,
        r#"avg(ops_servicetime_p99 {phase="probe"})"#
    );
}

#[test]
fn a_row_is_routed_and_split_as_its_first_stat_is() {
    let report = report(
        r#"
defaults:
  group_by: "@sweep"
headline: |
  defaults split_by=@sweep
  stat a:
    to: html, sessiondir
    split_by: tier
    query: max(x)
  stat b:
    query: max(y)
"#,
    )
    .unwrap();
    let group = &report.groups[0];
    for item in &group.items {
        let style = report.effective_style(group, item);
        assert_eq!(
            style.destinations.as_deref(),
            Some(&[Destination::Html, Destination::SessionDir][..]),
            "{}",
            item.name
        );
        // The cascade's `split_by` reaches a stat; its `group_by` does
        // not, since a stat has nothing to key.
        assert_eq!(style.views.split_by, ["@sweep", "tier"], "{}", item.name);
        assert!(style.views.group_by.is_empty());
    }
    // And that is what is stored for each.
    let stored = report.stored_items();
    let b = parse_persisted_item(&stored[1].1).unwrap();
    assert_eq!(b.style.views.split_by, ["@sweep", "tier"]);
    assert_eq!(
        b.style.destinations,
        Some(vec![Destination::Html, Destination::SessionDir])
    );
}

#[test]
fn what_a_stat_cannot_be_is_refused_with_what_it_can() {
    let refused = |body: &str| {
        report(&format!("headline: |\n{body}"))
            .err()
            .unwrap_or_else(|| panic!("accepted:\n{body}"))
    };

    let e = refused("  stat a:\n    title: No query\n");
    assert!(
        e.contains("stat 'a'") && e.contains("has no `query:`"),
        "{e}"
    );

    let e = refused("  stat a:\n    query: max(x)\n    palette: wong\n");
    assert!(
        e.contains("`palette` is not a field") && e.contains("query, title, unit"),
        "{e}"
    );

    // One number has no rows.
    let e = refused("  stat a:\n    query: max(x)\n    group_by: @sweep\n");
    assert!(
        e.contains("a stat is one number") && e.contains("`split_by:`") && e.contains("`table`"),
        "{e}"
    );

    let e = refused("  stat a:\n    query: max(x)\n    query: max(y)\n");
    assert!(e.contains("two `query:` lines"), "{e}");

    // A later stat of a row heads nothing, and routes nothing.
    let e = refused("  stat a:\n    query: max(x)\n  stat b label \"B\":\n    query: max(y)\n");
    assert!(
        e.contains("stat 'b'") && e.contains("the row that 'a' begins"),
        "{e}"
    );
    let e = refused("  stat a:\n    query: max(x)\n  stat b:\n    to: stdout\n    query: max(y)\n");
    assert!(e.contains("`to` routes a row of stats"), "{e}");
    let e =
        refused("  stat a:\n    query: max(x)\n  stat b:\n    split_by: tier\n    query: max(y)\n");
    assert!(e.contains("`split_by:` splits a row of stats"), "{e}");

    let e = refused("  stat\n    query: max(x)\n");
    assert!(e.contains("`stat` must be followed by a name"), "{e}");
}

#[test]
fn a_stat_takes_exactly_the_fields_of_a_column_and_help_lists_them() {
    use crate::report::grammar_help::{COLUMN_FIELDS, STAT_FIELDS};
    let fields = |forms: &[crate::report::grammar_help::Form]| -> Vec<String> {
        forms
            .iter()
            .map(|f| f.form.split(':').next().unwrap().to_string())
            .collect()
    };
    assert_eq!(fields(STAT_FIELDS), fields(COLUMN_FIELDS));
    // Every one of them is read by a stat.
    let mut expected: Vec<&str> = vec!["query"];
    expected.extend(crate::report::present::PRESENTATION_FIELDS);
    let mut listed = fields(STAT_FIELDS);
    listed.dedup();
    assert_eq!(listed, expected);
    let stat = column(
        "s",
        "query: max(x)\ntitle: T\nunit: ms\nstored: ns\nprecision: 1\nscale: none\nnote: N",
    )
    .unwrap();
    assert_eq!(stat.present.title.as_deref(), Some("T"));
    assert_eq!(stat.present.note.as_deref(), Some("N"));
}
