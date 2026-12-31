// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The refusals of [`super::check`], through the loader that calls it.

use std::collections::HashMap;

/// A workload with the phases `a` and `b` and the scenarios given.
fn load(scenarios: &str) -> Result<crate::model::Workload, String> {
    let yaml = format!(
        r#"
scenarios:
{scenarios}
phases:
  a:
    cycles: 1
    ops:
      step:
        stmt: "a"
  b:
    cycles: 1
    ops:
      step:
        stmt: "b"
"#
    );
    crate::parse::parse_workload(&yaml, &HashMap::new())
}

#[test]
fn a_loop_with_no_counter_may_not_run_a_phase() {
    let err = load(
        r#"  default:
    - do_until: "true"
      phases:
        - a"#,
    )
    .expect_err("a loop that runs a phase needs a counter");
    assert!(err.contains("do_until"), "names the loop: {err}");
    assert!(err.contains("'a'"), "names the phase: {err}");
    assert!(err.contains("counter:"), "says what to add: {err}");
}

#[test]
fn a_phase_deep_in_a_loop_with_no_counter_is_found() {
    let err = load(
        r#"  default:
    - do_while: "true"
      phases:
        - for_each: "x in 1,2"
          phases:
            - b"#,
    )
    .expect_err("every pass of the loop would run the same iterations");
    assert!(err.contains("'b'") && err.contains("counter:"), "{err}");
}

#[test]
fn a_loop_with_a_counter_runs_a_phase() {
    load(
        r#"  default:
    - do_until: "{pass} >= 2"
      counter: pass
      phases:
        - a"#,
    )
    .expect("the counter is the pass's coordinate");
}

#[test]
fn a_phase_named_twice_in_one_list_is_refused() {
    let err = load(
        r#"  default:
    - a
    - b
    - a"#,
    )
    .expect_err("the second `a` has the first's identity");
    assert!(err.contains("'a'"), "names the phase: {err}");
    assert!(err.contains("named twice"), "{err}");
    assert!(err.contains("'default'"), "names the scenario: {err}");
}

#[test]
fn a_phase_in_a_list_and_in_a_scenario_it_includes_is_refused() {
    let err = load(
        r#"  parts:
    - a
  default:
    - scenario: parts
    - a"#,
    )
    .expect_err("an included scenario binds no coordinate");
    assert!(err.contains("'a'") && err.contains("named twice"), "{err}");
}

#[test]
fn a_phase_under_two_iterations_is_two_identities() {
    load(
        r#"  default:
    - a
    - for_each: "x in 1,2"
      phases:
        - a
        - b
    - b"#,
    )
    .expect("an iteration's values tell its phases from the ones outside it");
}
