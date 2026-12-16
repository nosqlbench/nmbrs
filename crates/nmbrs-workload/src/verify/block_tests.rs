// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A `verify:` block says what `#@` directives say: every directive, and
//! nothing that is not one.

use crate::verify::VerifyPlan;
use crate::verify::floor::Requirement;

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
    assert_eq!(a.cases[0].again, b.cases[0].again);
    assert_eq!(
        b.cases[0].again,
        vec![vec!["cycles=3"], vec!["cycles=5", "stick_session=true"]]
    );
    assert_eq!(a.cases[0].run_args, b.cases[0].run_args);
}

#[test]
fn one_again_may_be_a_string() {
    let plan = VerifyPlan::parse("verify: { run: cycles=1, again: cycles=2 }\n").unwrap();
    assert_eq!(plan.cases[0].again, vec![vec!["cycles=2"]]);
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
