// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The names a workload's polydat source reads, for the checks of
//! `{name}` placeholders at load and at phase activation.
//!
//! A name polydat source reads and nothing declares is an input its
//! scope may infer (SRD-10 §"Names a Scope Reads"), so a `{name}` that
//! refers to one names something that can exist. Polydat source is a
//! `bindings:` body, an inline expression in op text (`{{expr}}`), an
//! op's `if:` and its `delay:`. A bare `{name}` is none of these: it reads nothing into
//! being. The names are read with polydat's own grammar
//! (`polydat::dsl::refs`), never by scanning text. Which scope a name
//! belongs to is settled where the scope is built; this only says the
//! name is read somewhere.

use std::collections::BTreeSet;

use polydat::dsl::ast::Statement;
use polydat::dsl::refs;

/// The names the bindings and cursors of `source` read. A source that
/// does not parse reads none here; its scope's build refuses it with the
/// parser's reason.
pub(crate) fn of_source(source: &str) -> BTreeSet<String> {
    let mut reads = BTreeSet::new();
    if let Ok(file) = polydat::dsl::parse_polydat(source) {
        of_statements(&file.statements, &mut reads);
    }
    reads
}

fn of_statements(statements: &[Statement], reads: &mut BTreeSet<String>) {
    for statement in statements {
        match statement {
            Statement::Binding(binding) => refs::collect_expr_refs(&binding.value, reads),
            Statement::Cursor(cursor) => {
                refs::collect_expr_refs(&cursor.constructor, reads);
                if let Some(over) = &cursor.over {
                    refs::collect_expr_refs(over, reads);
                }
            }
            Statement::For(for_each) => of_statements(&for_each.body, reads),
            Statement::InputDecl(_)
            | Statement::ModuleDef(_)
            | Statement::ExternPort(_)
            | Statement::Pragma { .. }
            | Statement::Tile(_)
            | Statement::TypeDef(_) => {}
        }
    }
}

/// The names the inline expressions of `op`'s fields, its `if:` and its
/// `delay:` read.
pub(crate) fn of_op(op: &nmbrs_workload::model::ParsedOp) -> BTreeSet<String> {
    let mut reads = BTreeSet::new();
    for value in op.op.values() {
        of_json(value, &mut reads);
    }
    if let Some(condition) = &op.condition {
        of_expression_or_text(condition, &mut reads);
    }
    if let Some(delay) = &op.delay {
        for name in delay.names() {
            of_text(name, &mut reads);
        }
    }
    reads
}

/// The names every piece of `op`'s own polydat source reads: its
/// `bindings:` body with [`of_op`]. One that resolves in no scope above
/// the op's is an input the op's scope infers.
pub(crate) fn of_op_scope(op: &nmbrs_workload::model::ParsedOp) -> BTreeSet<String> {
    let mut reads = of_op(op);
    if let nmbrs_workload::model::BindingsDef::PolydatSource(source) = &op.bindings {
        reads.extend(of_source(source));
    }
    reads
}

/// The names an `if:` reads: those of its inline expressions when it
/// has any, and otherwise those of the whole value, which is then one
/// expression.
fn of_expression_or_text(condition: &str, reads: &mut BTreeSet<String>) {
    let before = reads.len();
    let inline = of_text(condition, reads);
    if !inline && reads.len() == before {
        reads.extend(refs::referenced_names(condition));
    }
}

/// Add the names the inline expressions of `text` read; whether it has
/// an inline expression.
fn of_text(text: &str, reads: &mut BTreeSet<String>) -> bool {
    let Ok(points) = nmbrs_workload::bindpoints::extract_bind_points(text) else {
        return false;
    };
    let mut inline = false;
    for point in points {
        if let nmbrs_workload::bindpoints::BindPoint::InlineDefinition(expr) = point {
            inline = true;
            reads.extend(refs::referenced_names(&expr));
        }
    }
    inline
}

fn of_json(value: &serde_json::Value, reads: &mut BTreeSet<String>) {
    match value {
        serde_json::Value::String(text) => {
            of_text(text, reads);
        }
        serde_json::Value::Array(items) => items.iter().for_each(|item| of_json(item, reads)),
        serde_json::Value::Object(members) => {
            members.values().for_each(|member| of_json(member, reads))
        }
        serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(reads: BTreeSet<String>) -> Vec<String> {
        reads.into_iter().collect()
    }

    #[test]
    fn a_source_reads_the_names_its_bindings_and_cursors_read() {
        let reads = of_source("h := hash(turn) + seed\ncursor rows = range(0, count)\n");
        assert_eq!(names(reads), ["count", "seed", "turn"]);
    }

    #[test]
    fn a_declaration_and_a_callee_are_not_reads() {
        let reads = of_source("input turn: u64\nextern seed: u64 = 0\nh := hash(7)\n");
        assert!(reads.is_empty(), "{reads:?}");
    }

    #[test]
    fn a_source_that_does_not_parse_reads_none() {
        assert!(of_source("h := := (").is_empty());
    }

    #[test]
    fn an_op_reads_what_its_inline_expressions_and_its_condition_read() {
        let mut op = nmbrs_workload::model::ParsedOp::simple("a", "row {{turn + 1}} of {table}");
        op.condition = Some("lane > 0".to_string());
        assert_eq!(names(of_op(&op)), ["lane", "turn"]);
    }

    #[test]
    fn an_ops_scope_reads_what_its_bindings_read_too() {
        let mut op = nmbrs_workload::model::ParsedOp::simple("a", "row {h}");
        op.bindings = nmbrs_workload::model::BindingsDef::PolydatSource("h := hash(turn)".into());
        assert_eq!(names(of_op_scope(&op)), ["turn"]);
        assert!(of_op(&op).is_empty());
    }

    #[test]
    fn a_bare_reference_reads_nothing_into_being() {
        let op = nmbrs_workload::model::ParsedOp::simple("a", "row {turn}");
        assert!(of_op(&op).is_empty());
    }
}
