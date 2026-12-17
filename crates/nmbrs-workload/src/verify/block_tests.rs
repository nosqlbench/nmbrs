// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A `verify:` block says what `#@` directives say: every directive, and
//! nothing that is not one.

use crate::verify::floor::Requirement;
use crate::verify::{After, Step, VerifyPlan, step_fault};

#[test]
fn a_block_case_takes_again_and_session() {
    let comments = "\
#@ case resumed
#@   session cwd
#@   run cycles=3
#@   again cycles=3
#@   again cycles=5 stick_session=true
#@   expect 0 failed
";
    let block = "\
verify:
  resumed:
    session: cwd
    run: cycles=3
    again:
      - cycles=3
      - cycles=5 stick_session=true
    expect: 0 failed
";
    let a = VerifyPlan::parse(comments).unwrap();
    let b = VerifyPlan::parse(block).unwrap();
    assert_eq!(a.cases.len(), 1);
    assert_eq!(b.cases.len(), 1);
    assert!(b.cases[0].session_cwd);
    assert_eq!(a.cases[0].steps, b.cases[0].steps);
    assert_eq!(
        b.cases[0].steps,
        vec![
            Step::of(After::Success, "cycles=3"),
            Step::of(After::Success, "cycles=5 stick_session=true")
        ]
    );
    assert_eq!(a.cases[0].run_args, b.cases[0].run_args);
}

#[test]
fn one_again_may_be_a_string() {
    let plan = VerifyPlan::parse("verify: { run: cycles=1, again: cycles=2 }\n").unwrap();
    assert_eq!(
        plan.cases[0].steps,
        vec![Step::of(After::Success, "cycles=2")]
    );
}

/// `retry` and `again` steps keep the order they are written in, in
/// comments and in a block, and each says what it continues from.
#[test]
fn retry_and_again_steps_keep_their_order() {
    let comments = "\
#@ case staircase
#@   session cwd
#@   run
#@   retry resume=sessions/latest
#@   retry resume=sessions/latest cycles=2
#@   again phases=probe
#@   expect 0 failed
";
    let block = "\
verify:
  staircase:
    session: cwd
    retry:
      - resume=sessions/latest
      - resume=sessions/latest cycles=2
    again: phases=probe
    expect: 0 failed
";
    let a = VerifyPlan::parse(comments).unwrap();
    let b = VerifyPlan::parse(block).unwrap();
    let steps = vec![
        Step::of(After::Failure, "resume=sessions/latest"),
        Step::of(After::Failure, "resume=sessions/latest cycles=2"),
        Step::of(After::Success, "phases=probe"),
    ];
    assert_eq!(a.cases[0].steps, steps);
    assert_eq!(b.cases[0].steps, steps);
    let nexts: Vec<Option<After>> = a.cases[0]
        .invocations()
        .into_iter()
        .map(|(_, next)| next)
        .collect();
    assert_eq!(
        nexts,
        [
            Some(After::Failure),
            Some(After::Failure),
            Some(After::Success),
            None
        ]
    );
}

/// An invocation is held to the step after it: a success before an
/// `again`, a failure before a `retry`. Either the other way stops the
/// case, naming the invocation and both directives.
#[test]
fn an_invocation_is_held_to_the_step_after_it() {
    assert_eq!(step_fault(0, 3, true, After::Success), None);
    assert_eq!(step_fault(0, 3, false, After::Failure), None);
    let failed = step_fault(0, 3, false, After::Success).unwrap();
    assert!(
        failed.contains("invocation 1 of 3 failed") && failed.contains("`retry` continues"),
        "{failed}"
    );
    let succeeded = step_fault(1, 3, true, After::Failure).unwrap();
    assert!(
        succeeded.contains("invocation 2 of 3 succeeded")
            && succeeded.contains("`again` continues"),
        "{succeeded}"
    );
}

#[test]
fn a_key_that_is_not_a_directive_is_refused() {
    for (src, said) in [
        (
            "verify: { c: { run: cycles=1, expects: done } }\n",
            "case 'c': `expects` is not a directive",
        ),
        (
            "verify:\n  - { case: c, agian: cycles=1 }\n",
            "case 'c': `agian` is not a directive",
        ),
        (
            // Meant as a single case; one key misspelt makes it read as
            // a map of cases, none of which is a map.
            "verify: { run: cycles=1, expects: done }\n",
            "is not a directive",
        ),
        (
            "verify: { c: { expect_fail: boom } }\n",
            "write `expect-fail`",
        ),
    ] {
        let refusal = match VerifyPlan::parse(src) {
            Ok(_) => panic!("accepted: {src}"),
            Err(refusal) => refusal,
        };
        assert!(refusal.contains(said), "{src}\n{refusal}");
    }
}

#[test]
fn a_value_of_the_wrong_kind_is_refused() {
    for (src, said) in [
        ("verify: { c: { run: [a, b] } }\n", "`run` takes"),
        ("verify: { c: { timeout: soon } }\n", "`timeout` takes"),
        ("verify: { c: { expect: { a: b } } }\n", "`expect` takes"),
        ("verify: { c: { expect: [ok, 3] } }\n", "`expect` takes"),
        ("verify: { c: { again: 3 } }\n", "`again` takes"),
        ("verify: { c: { retry: 3 } }\n", "`retry` takes"),
        ("verify: { c: { session: here } }\n", "only `cwd`"),
        (
            "verify: { c: { requires: a database, run: cycles=1 } }\n",
            "`requires` is said once for the file",
        ),
    ] {
        let refusal = match VerifyPlan::parse(src) {
            Ok(_) => panic!("accepted: {src}"),
            Err(refusal) => refusal,
        };
        assert!(refusal.contains(said), "{src}\n{refusal}");
    }
}

#[test]
fn requires_beside_a_case_keeps_the_case() {
    let plan = VerifyPlan::parse("verify: { requires: a database, run: cycles=1 }\n").unwrap();
    let a_database = vec![Requirement::Infrastructure("a database".into())];
    assert_eq!(plan.requires, a_database);
    assert_eq!(plan.cases.len(), 1);
    assert_eq!(plan.cases[0].run_args, vec!["cycles=1"]);
    let alone = VerifyPlan::parse("verify: { requires: a database }\n").unwrap();
    assert_eq!(alone.requires, a_database);
    assert!(alone.cases.is_empty());
}

#[test]
fn a_check_case_in_a_block_still_takes_no_run() {
    let refusal = match VerifyPlan::parse("verify: { c: { check: f.txt, again: cycles=1 } }\n") {
        Ok(_) => panic!("accepted"),
        Err(refusal) => refusal,
    };
    assert!(refusal.contains("check"), "{refusal}");
}
