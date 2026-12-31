// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Tests of report synthesis.

use super::*;

fn wl(yaml: &str) -> Workload {
    crate::parse::parse_workload(yaml, &std::collections::HashMap::new()).expect("workload parses")
}

const BASE: &str = r#"
params: { adapter: testkit }
phases:
  tick:
    key_metrics:
      rows: last(result_success)
      spd: rate(result_success)
    ops: { t: { stmt: "X" } }
  plain:
    ops: { t: { stmt: "Y" } }
"#;

#[test]
fn synthesizes_spine_and_anchored_view() {
    let y = format!(
        "{BASE}
scenarios:
  default:
    - plain
    - for: \"k in 1,2\"
      anchor: sweep
      phases: [tick]
"
    );
    let v = synthesize(&wl(&y))
        .expect("well-formed")
        .expect("synthesized");
    let m = v.as_object().unwrap();
    assert!(m.contains_key("phases"));
    let sweep = m.get("view_sweep").unwrap().as_str().unwrap();
    assert!(
        sweep.contains("group_by: k"),
        "anchor coordinate keys the view"
    );
    assert!(sweep.contains("last_over_time(result_success{phase=\"tick\"}"));
    assert!(
        sweep.contains("column spd:"),
        "rate designation synthesized"
    );
    let spine = m.get("phases").unwrap().as_str().unwrap();
    assert!(spine.contains("plain"), "un-looped phase rows the spine");
    assert!(
        !spine.contains("|tick") && !spine.contains("\"tick"),
        "anchored phase stays out of the spine selector"
    );
    // Affinity: the synthesized mapping parses through the SAME
    // grammar entry the YAML path uses.
    crate::report::parse_report(&v).expect("synthesized section parses");
}

#[test]
fn designated_phase_under_unanchored_sweep_is_an_error() {
    let y = format!(
        "{BASE}
scenarios:
  default:
    - for: \"k in 1,2\"
      phases: [tick]
"
    );
    let e = synthesize(&wl(&y)).unwrap_err();
    assert!(e.contains("non-anchored sweep"), "{e}");
    assert!(
        e.contains("no implied") || e.contains("Anchor that sweep"),
        "{e}"
    );
}

#[test]
fn unknown_family_is_an_error_with_provenance() {
    let y = "
params: { adapter: testkit }
phases:
  tick:
    key_metrics: { bogus: avg(no_such_family) }
    ops: { t: { stmt: \"X\" } }
scenarios:
  default: [tick]
";
    let e = synthesize(&wl(y)).unwrap_err();
    assert!(e.contains("no_such_family") && e.contains("tick"), "{e}");
}

#[test]
fn explicit_report_block_suppresses_synthesis() {
    let y = "
params: { adapter: testkit }
report:
  g: |
    text t label \"T\":
     body
phases:
  tick: { ops: { t: { stmt: \"X\" } } }
scenarios:
  default: [tick]
";
    assert!(synthesize(&wl(y)).expect("ok").is_none());
}

#[test]
fn unqualified_designation_is_a_parse_error_with_vocabulary() {
    let y = "
params: { adapter: testkit }
phases:
  tick:
    key_metrics: { rows: result_success }
    ops: { t: { stmt: \"X\" } }
scenarios:
  default: [tick]
";
    let e = crate::parse::parse_workload(y, &std::collections::HashMap::new())
        .expect_err("must reject unqualified aggregate");
    assert!(
        e.contains("aggregate qualification required") && e.contains("min, max, avg"),
        "{e}"
    );
}

/// The views an explicit report's `@<view>` stands for are the ones
/// the synthesized report keys its tables by (SRD-113).
#[test]
fn the_views_of_a_workload_are_its_anchors_with_their_labels() {
    let y = format!(
        "{BASE}
scenarios:
  default:
    - plain
    - for: \"ds in a,b\"
      anchor: cell
      phases:
        - for: \"round in 1,2\"
          anchor: pass
          phases: [tick]
  other:
    - for: \"ds in a,b\"
      anchor: cell
      phases: [tick]
"
    );
    let views = anchor_views(&wl(&y)).expect("views agree");
    assert_eq!(views.len(), 2);
    assert_eq!(views["cell"], ["ds"]);
    assert_eq!(views["pass"], ["round"]);

    // A workload with no anchor has no view.
    let none = format!("{BASE}\nscenarios:\n  default:\n    - plain\n");
    assert!(anchor_views(&wl(&none)).unwrap().is_empty());

    // Two anchors of one name that disagree about its labels.
    let split = format!(
        "{BASE}
scenarios:
  default:
    - for: \"ds in a,b\"
      anchor: cell
      phases: [tick]
  other:
    - for: \"tier in a,b\"
      anchor: cell
      phases: [tick]
"
    );
    let err = anchor_views(&wl(&split)).unwrap_err();
    assert!(err.contains("anchor view 'cell'"), "{err}");
}
