// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! An iteration clause that does not parse is the workload's error.
//!
//! The node it would have made is not in the scenario, so a run of the
//! rest would be without the phases under it. The loader puts the
//! error with the workload's fatal scenario errors, which the runner
//! refuses to run with.

use std::collections::HashMap;

use nmbrs_workload::parse::parse_workload;

fn errors_of(scenario: &str) -> Vec<String> {
    let yaml = format!(
        r#"
scenarios:
  default:
{scenario}
    - after
phases:
  inside:
    ops:
      one: "x"
  after:
    ops:
      one: "y"
"#
    );
    parse_workload(&yaml, &HashMap::new())
        .expect("the workload's text is read")
        .scenario_parse_errors
}

#[test]
fn a_for_clause_that_does_not_parse_is_an_error() {
    let errors = errors_of(
        r#"    - for: "n in"
      phases: [inside]"#,
    );
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("iteration `for`"), "{errors:?}");
    assert!(errors[0].contains("n in"), "{errors:?}");
}

/// `for_combinations` is a map of name to source (the construction
/// model admits no other form). A name with no source makes no
/// clause, and is an error.
#[test]
fn a_for_combinations_name_with_no_source_is_an_error() {
    let errors = errors_of(
        r#"    - for_combinations:
        n: ""
      phases: [inside]"#,
    );
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("`for_combinations`"), "{errors:?}");
}

/// Clauses as text are what `for:` takes. `for_combinations` given
/// them, in one string or in a list, is refused when the workload is
/// read.
#[test]
fn for_combinations_takes_the_map_and_no_other_form() {
    for scenario in [
        r#"    - for_combinations: "n in 1..=3, m in 1..=2"
      phases: [inside]"#,
        r#"    - for_combinations: ["n in 1..=3", "m in 1..=2"]
      phases: [inside]"#,
    ] {
        let yaml = format!(
            "scenarios:\n  default:\n{scenario}\nphases:\n  inside:\n    ops:\n      one: \"x\"\n"
        );
        let refused = parse_workload(&yaml, &HashMap::new())
            .err()
            .unwrap_or_else(|| panic!("read with no error: {scenario}"));
        assert!(refused.contains("for_combinations"), "{refused}");
    }
}

/// A source that is a number is the one value, as its text is.
#[test]
fn a_for_combinations_source_that_is_a_number_is_that_value() {
    let errors = errors_of(
        r#"    - for_combinations:
        n: 3
        m: "1..=2"
      phases: [inside]"#,
    );
    assert!(errors.is_empty(), "{errors:?}");
}

/// A list is no source: the values of a variable are written as text.
#[test]
fn a_for_combinations_source_that_is_a_list_is_an_error() {
    let errors = errors_of(
        r#"    - for_combinations:
        n: [1, 2, 3]
      phases: [inside]"#,
    );
    assert!(
        errors.iter().any(|e| e.contains("the source of 'n'")),
        "{errors:?}"
    );
}

#[test]
fn a_clause_that_parses_is_no_error() {
    let errors = errors_of(
        r#"    - for: "n in 1..=3"
      phases: [inside]"#,
    );
    assert!(errors.is_empty(), "{errors:?}");
}
