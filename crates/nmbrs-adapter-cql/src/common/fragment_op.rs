// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! An op with fragment bind points, as every engine builds it
//! (SRD-115 §4.3).
//!
//! The rules for such an op do not depend on the driver: which of its
//! bind points are fragments, what it may not be (`raw:`, typed by
//! assertion, batched across forms), and the plan of its statements.
//! Each engine calls [`plan`] at dispenser construction and prepares
//! what the plan holds.

use nmbrs_runtime::wires::WireSource;
use nmbrs_workload::bindpoints::LvalueSpec;
use polydat::ast::Value;

use super::fragment_plan::{Placeholder, Plan};
use super::fragment_sources;
use super::statement_text::{resolve_structural_and_mark_remaining, structural_value};

/// The op's bind points that are fragments, each once, in the order
/// first written.
pub fn fragment_wires(kernel: &dyn polydat::Kernel, bind_names: &[String]) -> Vec<String> {
    let mut wires: Vec<String> = Vec::new();
    for name in bind_names {
        if fragment_sources::is_fragment(kernel, name) && !wires.contains(name) {
            wires.push(name.clone());
        }
    }
    wires
}

/// What an engine tells [`plan`] about the op being built.
pub struct OpShape<'a> {
    /// The op's name, for errors.
    pub op: &'a str,
    /// The statement field when it sends text unprepared (`raw`,
    /// `simple`), else `None`.
    pub text_field: Option<&'a str>,
    /// Whether the op is batched.
    pub batched: bool,
    /// The statement template as the workload wrote it.
    pub statement: &'a str,
    /// The op's per-cycle bind points in the order written, fragments
    /// included, and the type assertion written on each.
    pub bind_names: &'a [String],
    /// Aligned with `bind_names`.
    pub lvalue_specs: &'a [Option<LvalueSpec>],
}

/// Plan an op whose bind points include `fragment_wires`.
///
/// Refused, each naming the op and the wire: a statement sent as text;
/// a type asserted on a fragment; any form the plan refuses
/// ([`Plan::build`]); and a batched op whose fragments give it more
/// than one statement, since a batch binds one.
pub fn plan(
    shape: &OpShape<'_>,
    kernel: &dyn polydat::Kernel,
    fragment_wires: &[String],
) -> Result<Plan, String> {
    let op = shape.op;
    let named = fragment_wires.join(", ");
    if let Some(field) = shape.text_field {
        return Err(format!(
            "op '{op}': `{named}` is a fragment, which stands for part of a prepared \
             statement; a `{field}:` statement is sent as text. Use `prepared:`, or bind \
             the text with `predicate_text_at` / `record_text_at`"
        ));
    }
    for (name, spec) in shape.bind_names.iter().zip(shape.lvalue_specs) {
        if spec.is_some() && fragment_wires.contains(name) {
            return Err(format!(
                "op '{op}': `{{{name}:…}}` asserts a type on a fragment; a fragment's \
                 parameters take the types of the fields they bind"
            ));
        }
    }
    let inventories = fragment_sources::inventories(kernel, fragment_wires)
        .map_err(|e| format!("op '{op}': {e}"))?;
    let plan = Plan::build(inventories, |syntax| {
        let mut placeholders: Vec<Placeholder> = Vec::new();
        let (text, _) = resolve_structural_and_mark_remaining(shape.statement, |name| {
            if let Some(text) = syntax(name) {
                placeholders.push(Placeholder::Fragment(name.to_string()));
                return Some(Value::Str(text.into()));
            }
            let structural = structural_value(kernel, name);
            if structural.is_none() {
                placeholders.push(Placeholder::Wire(name.to_string()));
            }
            structural
        })?;
        Ok((text, placeholders))
    })
    .map_err(|e| format!("op '{op}': {e}"))?;
    if shape.batched && plan.statements().len() > 1 {
        return Err(format!(
            "op '{op}': `{named}` gives this op {} statements, one per form, and a batch \
             binds one; remove `batch:` / `max_batch_size:` from this op",
            plan.statements().len()
        ));
    }
    Ok(plan)
}

/// One gathered row of a batch, read as wires: the values a batch
/// dispenser pulled for one cursor position, by bind-point name.
///
/// A fragment's value carries its own record, so a row gathered at one
/// position binds that position's values after the kernel has moved on.
pub struct RowWires<'a> {
    names: &'a [String],
    values: RowValues<'a>,
}

/// How an engine holds a gathered row.
enum RowValues<'a> {
    /// `None` where the wire had no value.
    Optional(&'a [Option<Value>]),
    /// Every wire has a value.
    Present(&'a [Value]),
}

impl<'a> RowWires<'a> {
    /// A row whose values are aligned with `names`, `None` where the
    /// wire had no value.
    pub fn optional(names: &'a [String], values: &'a [Option<Value>]) -> Self {
        Self {
            names,
            values: RowValues::Optional(values),
        }
    }

    /// A row whose values are aligned with `names`.
    pub fn present(names: &'a [String], values: &'a [Value]) -> Self {
        Self {
            names,
            values: RowValues::Present(values),
        }
    }
}

impl WireSource for RowWires<'_> {
    fn get(&self, name: &str) -> Option<Value> {
        let at = self.names.iter().position(|n| n == name)?;
        match self.values {
            RowValues::Optional(values) => values.get(at)?.clone(),
            RowValues::Present(values) => values.get(at).cloned(),
        }
    }

    fn names(&self) -> Box<dyn Iterator<Item = String> + '_> {
        Box::new(self.names.iter().cloned())
    }
}
