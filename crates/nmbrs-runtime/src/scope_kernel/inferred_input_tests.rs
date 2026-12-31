// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! What [`ScopeKernel::inferred_input`] reports, and that an input a
//! scope declares is taken as written (SRD-10 §"Names a Scope Reads").

use super::*;

fn root_with_no_input() -> ScopeKernel {
    ScopeKernel::compile("extern seed: u64 = 0\nx := seed + 1\n").expect("root")
}

fn under(parent: &ScopeKernel, source: &str) -> ScopeKernel {
    ScopeKernel::synthesize_under(
        parent,
        SourceMatter::source("child", source, Default::default()),
    )
    .expect("child")
}

#[test]
fn a_scope_reports_the_input_it_inferred_whatever_its_name() {
    let root = root_with_no_input();
    for name in ["turn", "cycle", "lane"] {
        let child = under(&root, &format!("y := {name} + 1\n"));
        assert_eq!(child.inferred_input().as_deref(), Some(name));
        // Another instance of the scope reports the same.
        assert_eq!(child.fork().inferred_input().as_deref(), Some(name));
    }
}

#[test]
fn a_scope_that_reads_no_undeclared_name_inferred_none() {
    let root = root_with_no_input();
    assert_eq!(under(&root, "y := seed + 1\n").inferred_input(), None);
}

#[test]
fn a_declared_input_is_not_an_inferred_one() {
    let root = root_with_no_input();
    let child = under(&root, "input turn: u64\ny := turn + 1\n");
    assert_eq!(child.kernel().coord_count(), 1);
    assert_eq!(child.inferred_input(), None);
}

#[test]
fn a_parents_input_is_not_an_inferred_one() {
    let root = ScopeKernel::compile("input turn: u64\nx := turn + 1\n").expect("root");
    let child = under(&root, "y := turn + 1\n");
    assert_eq!(child.kernel().coord_count(), 1);
    assert_eq!(child.inferred_input(), None);
}

#[test]
fn a_second_declared_input_is_taken_as_written() {
    let root = root_with_no_input();
    let child = under(&root, "input (turn: u64, lane: u64)\ny := turn + lane\n");
    assert_eq!(
        child.kernel().input_names()[..child.kernel().coord_count()],
        ["turn".to_string(), "lane".to_string()]
    );
    assert_eq!(child.inferred_input(), None);
}

#[test]
fn a_second_inferred_input_is_refused() {
    let root = root_with_no_input();
    let refused = ScopeKernel::synthesize_under(
        &root,
        SourceMatter::source("child", "y := turn + lane\n", Default::default()),
    )
    .expect_err("two inferred inputs");
    assert!(
        refused.contains("its source reads `lane` and `turn`"),
        "{refused}"
    );
}
