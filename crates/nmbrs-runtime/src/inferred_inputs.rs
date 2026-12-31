// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Which scopes infer their coordinates from the names their bodies read.
//!
//! A scope nmbrs builds under a parent reads the parent's names, and
//! polydat refuses a name the body reads that neither it nor the parent
//! declares (polydat_grammar.md §4), unless the build infers coordinates
//! (`SubcontextBuilder::infer_coordinates`, subcontext_construction.md
//! §2.5). polydat applies that inference whatever the parent has, so
//! nmbrs chooses where it applies: only the first scope to take
//! coordinates, which is a body that declares no `input` under a parent
//! with no coordinates (a workload root, or a phase or a `for_each`
//! scope under one that read none). There the names the body reads that
//! nothing declares are its coordinates, as a top-level program's are.
//! Anywhere else such a name is refused, so a typo is never read as a
//! coordinate that reads 0.
//!
//! No name is a coordinate by default, and the rule knows no name: what a
//! scope infers is whatever its source reads (SRD-10 §"Names a Scope
//! Reads"). A scope has at most one input of its own, inferred
//! ([`one_inferred_input`]) or declared ([`one_declared_input`]), because
//! nmbrs supplies one value per op, the op's ordinal.

use polydat::Kernel;
use polydat::dsl::ast::Statement;
use polydat::kernel::subcontext::BodyFragment;

/// Whether `body`, built under `parent`, infers its coordinates: the
/// parent has no coordinates and the body declares no `input`. A source
/// that does not parse infers none; the build refuses it with the
/// parser's reason.
pub(crate) fn infers_coordinates(parent: &dyn Kernel, body: &BodyFragment) -> bool {
    if parent.coord_count() > 0 {
        return false;
    }
    let declares_input = |statements: &[Statement]| {
        statements
            .iter()
            .any(|s| matches!(s, Statement::InputDecl(_)))
    };
    match body {
        BodyFragment::PolydatSource(source) => {
            polydat::dsl::parse_polydat(source).is_ok_and(|file| !declares_input(&file.statements))
        }
        BodyFragment::Statements(statements) => !declares_input(statements),
    }
}

/// Refuse `scope`, built with inferred coordinates, when it inferred
/// more than one. nmbrs writes one value to a scope's coordinates for
/// each op, the op's ordinal, and polydat's rule for a host is that an
/// inferred slot it does not supply is a reported mismatch, never a
/// default (polydat_grammar.md §4): a second inferred coordinate would
/// read 0 on every op. The caller's error names the scope.
pub(crate) fn one_inferred_input(scope: &dyn Kernel) -> Result<(), String> {
    let inferred = scope.coord_count();
    if inferred <= 1 {
        return Ok(());
    }
    let names: Vec<String> = scope.input_names()[..inferred]
        .iter()
        .map(|name| format!("`{name}`"))
        .collect();
    Err(format!(
        "its source reads {}, which nothing declares. A scope infers one input, the one \
         that takes each op's ordinal, so the others would read 0 on every op. Declare \
         the one that is the input (`input <name>: u64`), then bind or correct the rest.",
        names.join(" and ")
    ))
}

/// Refuse `body` when it declares more than one `input`. A run writes
/// one value to a scope's inputs for each op, the op's ordinal, so a
/// second declared input is a slot nothing fills: left alone it would
/// read 0 on every op. A source that does not parse declares none here;
/// the build refuses it with the parser's reason. The caller's error
/// names the scope.
pub(crate) fn one_declared_input(body: &BodyFragment) -> Result<(), String> {
    let declared = |statements: &[Statement]| -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for statement in statements {
            if let Statement::InputDecl(input) = statement
                && !names.contains(&input.name)
            {
                names.push(input.name.clone());
            }
        }
        names
    };
    let names = match body {
        BodyFragment::PolydatSource(source) => polydat::dsl::parse_polydat(source)
            .map(|file| declared(&file.statements))
            .unwrap_or_default(),
        BodyFragment::Statements(statements) => declared(statements),
    };
    if names.len() <= 1 {
        return Ok(());
    }
    let listed: Vec<String> = names.iter().map(|name| format!("`{name}`")).collect();
    Err(format!(
        "it declares the inputs {}. A run supplies one value to a scope's inputs for each \
         op, the op's ordinal, so only `{}` would take it and the others would read 0 on \
         every op. Keep the one input, and bind the others or declare them `extern` if \
         something else writes them.",
        listed.join(" and "),
        names[0]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile(source: &str) -> Box<dyn Kernel> {
        polydat::dsl::compile(source, &polydat::dsl::CompileOptions::default()).expect("compile")
    }

    fn body(source: &str) -> BodyFragment {
        BodyFragment::PolydatSource(source.to_string())
    }

    #[test]
    fn a_body_under_a_parent_with_no_coordinates_infers_its_own() {
        let parent = compile("extern seed: u64 = 0\nx := seed + 1\n");
        assert!(infers_coordinates(
            parent.as_ref(),
            &body("y := lane + seed\n")
        ));
    }

    #[test]
    fn a_parent_with_coordinates_gives_them_and_the_body_infers_none() {
        let parent = compile("input cycle: u64\nx := cycle + 1\n");
        assert!(!infers_coordinates(
            parent.as_ref(),
            &body("y := cycle + sede\n")
        ));
    }

    #[test]
    fn one_inferred_input_is_taken_whatever_its_name() {
        for name in ["turn", "cycle", "lane"] {
            let scope = compile(&format!("y := {name} + 1\n"));
            assert_eq!(scope.input_names(), vec![name.to_string()]);
            assert!(one_inferred_input(scope.as_ref()).is_ok());
        }
    }

    #[test]
    fn a_second_inferred_input_is_refused_naming_both() {
        let scope = compile("y := turn + lane\n");
        let refusal = one_inferred_input(scope.as_ref()).unwrap_err();
        assert!(
            refusal.starts_with("its source reads `lane` and `turn`, which nothing declares"),
            "{refusal}"
        );
    }

    #[test]
    fn a_scope_that_reads_no_input_has_none() {
        let scope = compile("y := 1 + 2\n");
        assert_eq!(scope.coord_count(), 0);
        assert!(one_inferred_input(scope.as_ref()).is_ok());
    }

    #[test]
    fn one_declared_input_is_taken_whatever_its_name() {
        for name in ["turn", "cycle", "lane"] {
            assert!(
                one_declared_input(&body(&format!("input {name}: u64\ny := {name} + 1\n"))).is_ok()
            );
        }
        assert!(one_declared_input(&body("y := 1 + 2\n")).is_ok());
    }

    #[test]
    fn a_second_declared_input_is_refused_in_either_form() {
        for source in [
            "input (turn: u64, lane: u64)\ny := turn + lane\n",
            "input turn: u64\ninput lane: u64\ny := turn + lane\n",
        ] {
            let refusal = one_declared_input(&body(source)).unwrap_err();
            assert!(
                refusal.starts_with("it declares the inputs `turn` and `lane`"),
                "{refusal}"
            );
        }
    }

    #[test]
    fn a_body_that_declares_an_input_infers_none() {
        let parent = compile("extern seed: u64 = 0\nx := seed + 1\n");
        assert!(!infers_coordinates(
            parent.as_ref(),
            &body("input lane: u64\ny := lane + row\n")
        ));
    }
}
