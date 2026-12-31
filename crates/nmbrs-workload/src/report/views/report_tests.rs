// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Views through a whole report: where they are written, how the
//! cascade adds them up, what a session stores, and the check against
//! the views a workload declares (SRD-113).

use crate::report::{Kind, Report, ViewSet, parse_persisted_item, parse_report};

fn report(yaml: &str) -> Result<Report, String> {
    let value: serde_json::Value = serde_yaml::from_str(yaml).expect("yaml");
    parse_report(&value).map(|p| p.report)
}

const MATRIX: &str = r#"
defaults:
  group_by: "@cell"
  series: "@cell"
page: |
  defaults split_by=@pass, profile palette=wong

  text intro label "Intro":
    Prose with no view.

  table tally
    group_by: conc
    query: r: max(recall_mean) by (conc)

  table keyed
    group_by: @pass, conc
    split_by: tier
    query: r: max(recall_mean) by (conc)

  plot curve
    series: k
    x: limit
    y1: avg(recall_mean) by (k, limit)
"#;

#[test]
fn views_are_read_at_each_level_and_add_up() {
    let report = report(MATRIX).unwrap();
    let group = &report.groups[0];
    assert_eq!(report.defaults.views.group_by, ["@cell"]);
    assert_eq!(group.defaults.views.split_by, ["@pass", "profile"]);
    assert_eq!(group.defaults.palette.as_deref(), Some("wong"));

    let item = |name: &str| group.items.iter().find(|i| i.name == name).unwrap();

    // A table: the workload's `group_by`, the group's `split_by`. Its
    // own keys stay in its body.
    let tally = report.effective_style(group, item("tally")).views;
    assert_eq!(tally.group_by, ["@cell"]);
    assert!(tally.series.is_empty());
    assert_eq!(tally.split_by, ["@pass", "profile"]);
    assert!(item("tally").body.contains("group_by: conc"));

    // Its own views come after the ones above it, and the labels it
    // names beside them stay in the body.
    let keyed = report.effective_style(group, item("keyed")).views;
    assert_eq!(keyed.group_by, ["@cell", "@pass"]);
    assert_eq!(keyed.split_by, ["@pass", "profile", "tier"]);
    assert!(item("keyed").body.contains("group_by: conc"));
    assert!(!item("keyed").body.contains('@'));
    assert!(!item("keyed").body.contains("split_by"));

    // A plot takes `series`, never `group_by`.
    let curve = report.effective_style(group, item("curve")).views;
    assert_eq!(curve.series, ["@cell"]);
    assert!(curve.group_by.is_empty());
    assert!(item("curve").body.contains("series: k"));

    // A text block takes none.
    assert!(
        report
            .effective_style(group, item("intro"))
            .views
            .is_empty()
    );
}

#[test]
fn an_item_is_stored_with_the_views_the_cascade_gives_it() {
    let report = report(MATRIX).unwrap();
    let stored: std::collections::HashMap<String, String> =
        report.stored_items().into_iter().collect();

    let keyed = parse_persisted_item(&stored["keyed"]).unwrap();
    assert_eq!(keyed.kind, Kind::Table);
    assert_eq!(keyed.style.views.group_by, ["@cell", "@pass"]);
    assert_eq!(keyed.style.views.split_by, ["@pass", "profile", "tier"]);
    assert_eq!(
        keyed.body,
        "group_by: conc\nquery: r: max(recall_mean) by (conc)"
    );

    let curve = parse_persisted_item(&stored["curve"]).unwrap();
    assert_eq!(curve.style.views.series, ["@cell"]);
    assert_eq!(curve.style.views.split_by, ["@pass", "profile"]);
    assert!(curve.body.contains("series: k"));

    // A text block stores no view, and its prose is its own.
    let intro = parse_persisted_item(&stored["intro"]).unwrap();
    assert!(intro.style.views.is_empty());
    assert_eq!(intro.body, "Prose with no view.");
}

#[test]
fn a_view_the_workload_does_not_declare_is_named_with_its_place() {
    let report = report(MATRIX).unwrap();
    let both = ViewSet::from([
        (
            "cell".to_string(),
            vec!["ds".to_string(), "tier".to_string()],
        ),
        ("pass".to_string(), vec!["round".to_string()]),
    ]);
    assert!(report.check_views(&both).is_ok());

    let one = ViewSet::from([("cell".to_string(), vec!["ds".to_string()])]);
    let err = report.check_views(&one).unwrap_err();
    assert!(err.starts_with("report.page: `defaults`: `@pass`"), "{err}");
    assert!(err.contains("The views are: `cell` (ds)"), "{err}");

    let err = report.check_views(&ViewSet::new()).unwrap_err();
    assert!(err.starts_with("report.defaults: `@cell`"), "{err}");
    assert!(err.contains("anchor: cell"), "{err}");
}

#[test]
fn a_defaults_line_takes_directives_and_nothing_else() {
    // A list goes on after its commas.
    let r =
        report("g: |\n  defaults to=stdout, sessiondir split_by=@a, b\n  table t\n    recall\n")
            .unwrap();
    let d = &r.groups[0].defaults;
    assert_eq!(d.destinations.as_ref().map(Vec::len), Some(2));
    assert_eq!(d.views.split_by, ["@a", "b"]);

    // A word that is no directive is refused, not dropped.
    let err = report("g: |\n  defaults palette=wong wide\n  table t\n    recall\n").unwrap_err();
    assert!(
        err.contains("`wide` in a `defaults` line is not a directive"),
        "{err}"
    );
    let err = report("g: |\n  defaults colour=red\n  table t\n    recall\n").unwrap_err();
    assert!(err.contains("unknown style directive `colour`"), "{err}");

    // A plain label is the item's to name.
    let err = report("g: |\n  defaults group_by=conc\n  table t\n    recall\n").unwrap_err();
    assert!(err.contains("`conc` is a label"), "{err}");
    let err = report("defaults:\n  series: k\n").unwrap_err();
    assert!(err.contains("report.defaults"), "{err}");
    assert!(err.contains("`k` is a label"), "{err}");
}

#[test]
fn a_view_where_no_view_is_taken_is_refused() {
    let err = report(
        "g: |\n  table t\n    group_by: conc\n    pivot: @cell\n    query: r: max(m) by (conc)\n",
    )
    .unwrap_err();
    assert!(err.contains("table 't'"), "{err}");
    assert!(err.contains("`pivot:` names the view `@cell`"), "{err}");
}

#[test]
fn a_tables_key_may_name_a_label_of_the_view_it_takes() {
    use crate::report::table_spec::under_view;
    let cell = ViewSet::from([(
        "cell".to_string(),
        vec!["ds".to_string(), "tier".to_string()],
    )]);
    let keyed = "page: |\n  table t\n    group_by: @cell, conc\n    key ds:\n      title: Dataset\n    \
                 query: r: max(m) by (conc)\n";
    // Read when the report is parsed, checked whole once the view's
    // labels are known.
    let parsed = report(keyed).unwrap();
    assert!(parsed.check_views(&cell).is_ok());

    // The same under a `defaults`, in the group or at the root.
    for under in [
        "page: |\n  defaults group_by=@cell\n  table t\n    key ds:\n      title: Dataset\n    \
         query: r: max(m)\n",
        "defaults:\n  group_by: \"@cell\"\npage: |\n  table t\n    key ds:\n      title: Dataset\n    \
         query: r: max(m)\n",
    ] {
        assert!(report(under).unwrap().check_views(&cell).is_ok(), "{under}");
    }

    // A key that names no label of the view or the table is still
    // refused, when the views are known.
    let stray = "page: |\n  table t\n    group_by: @cell\n    key shard:\n      title: Shard\n    \
                 query: r: max(m)\n";
    let err = report(stray).unwrap().check_views(&cell).unwrap_err();
    assert!(
        err.starts_with("report.page: table 't': `key shard`"),
        "{err}"
    );

    // And at once, as before, in a table no view keys.
    let err =
        report("page: |\n  table t\n    key shard:\n      title: Shard\n    query: r: max(m)\n")
            .unwrap_err();
    assert!(
        err.contains("`key shard` names a label that is in neither"),
        "{err}"
    );

    // The body a renderer reads has the view's labels ahead of its own.
    let labels = vec!["ds".to_string(), "tier".to_string()];
    assert_eq!(
        under_view("group_by: conc, tier\nquery: r: max(m)", &labels),
        "group_by: ds, tier, conc\nquery: r: max(m)"
    );
    assert_eq!(
        under_view("query: r: max(m)", &labels),
        "group_by: ds, tier\nquery: r: max(m)"
    );
    assert_eq!(under_view("query: r: max(m)", &[]), "query: r: max(m)");
}
