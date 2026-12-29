// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Where a CQL op's universal fields are read from (SRD 73).
//!
//! A universal field is written on the op, beside its statement:
//!
//! ```yaml
//! select:
//!   prepared: "SELECT ... FROM {keyspace}.{table} ..."
//!   consistency: "{read_consistency}"
//!   cql_trace: true
//! ```
//!
//! The workload parser keeps every key of an op that is not one of the
//! core op keys as one of the op's fields
//! ([`nmbrs_workload::model::ParsedOp::op`]), so that is where a
//! universal field is. [`op_field_value`] is the one reader of it: the
//! modifier chain, the request-timeout resolver and the trace policy
//! all go through it, so a field an op sets is either applied or
//! refused, never passed over.
//!
//! A string value is op text like any other: `{name}` is resolved
//! through the op's own kernel, as a statement's placeholders are. A
//! per-op field is read once, when the op is built, so every name in it
//! must have a value that is fixed for the phase activation (a workload
//! param, an iteration variable, a `const`). A name that varies by
//! cycle is refused.
//!
//! An op that does not set the field takes the value its scope has for
//! the field's own name, if it has one: a workload param or a binding
//! named `consistency` is the consistency of every op beneath it that
//! says nothing else. What the op states outranks it.

use std::collections::HashMap;

use polydat::Kernel;
use polydat::ast::Value;

use crate::common::statement_text::{resolve_structural_and_mark_remaining, structural_value};

/// The value the universal field `field` has for an op, or `None` when
/// neither the op nor its scope sets it.
///
/// `fields` is the op's own fields ([`nmbrs_workload::model::ParsedOp::op`])
/// and `kernel` the kernel the op is bound against. What the op states
/// is read first: a YAML bool or number is that value; a string that is
/// one `{name}` and nothing else is the value the scope holds for the
/// name, with its type; any other string is text, with its placeholders
/// filled in. An op that does not state the field has the value its
/// scope holds for the name `field`, if any.
pub fn op_field_value(
    fields: &HashMap<String, serde_json::Value>,
    kernel: &dyn Kernel,
    field: &str,
) -> Result<Option<Value>, String> {
    let Some(raw) = fields.get(field) else {
        use nmbrs_runtime::adapter::Lookup as _;
        return Ok(nmbrs_runtime::adapter::KernelLookup::new(kernel).lookup(field));
    };
    field_value(raw, |name| structural_value(kernel, name))
        .map(Some)
        .map_err(|e| format!("CQL universal field '{field}': {e}"))
}

/// [`op_field_value`] on the field's YAML value, with the scope given
/// as a lookup.
fn field_value(
    raw: &serde_json::Value,
    mut lookup: impl FnMut(&str) -> Option<Value>,
) -> Result<Value, String> {
    match raw {
        serde_json::Value::Bool(b) => Ok(Value::Bool(*b)),
        serde_json::Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                Ok(Value::U64(u))
            } else if let Some(i) = n.as_i64() {
                Ok(Value::I64(i))
            } else if let Some(f) = n.as_f64() {
                Ok(Value::F64(f))
            } else {
                Err(format!("{n} is not a number this field can hold"))
            }
        }
        serde_json::Value::String(text) => {
            let text = text.trim();
            if let Some(name) = sole_placeholder(text) {
                return lookup(name).ok_or_else(|| not_fixed(&[name.to_string()]));
            }
            let (resolved, per_cycle) = resolve_structural_and_mark_remaining(text, &mut lookup)?;
            if !per_cycle.is_empty() {
                return Err(not_fixed(&per_cycle));
            }
            Ok(Value::Str(resolved.into()))
        }
        other => Err(format!(
            "expected a bool, a number or a string, got {other}"
        )),
    }
}

/// The name inside `text` when `text` is exactly one `{name}`.
fn sole_placeholder(text: &str) -> Option<&str> {
    let name = text.strip_prefix('{')?.strip_suffix('}')?;
    let is_name = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    is_name.then_some(name)
}

/// The error for names with no value that is fixed for the op.
fn not_fixed(names: &[String]) -> String {
    let list = names
        .iter()
        .map(|n| format!("`{{{n}}}`"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{list} has no value that is fixed for the op. A per-op field is read once, \
         when the op is built: give it a workload param, an iteration variable or a \
         `const`, not a value that varies by cycle"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scope(name: &str) -> Option<Value> {
        match name {
            "read_consistency" => Some(Value::Str("LOCAL_ONE".into())),
            "page" => Some(Value::U64(500)),
            _ => None,
        }
    }

    #[test]
    fn a_yaml_bool_or_number_is_that_value() {
        assert!(matches!(
            field_value(&json!(true), scope).unwrap(),
            Value::Bool(true)
        ));
        assert!(matches!(
            field_value(&json!(300000), scope).unwrap(),
            Value::U64(300_000)
        ));
        assert!(matches!(
            field_value(&json!(-1), scope).unwrap(),
            Value::I64(-1)
        ));
        assert!(matches!(
            field_value(&json!(0.5), scope).unwrap(),
            Value::F64(f) if f == 0.5
        ));
    }

    #[test]
    fn a_lone_placeholder_keeps_the_type_the_scope_gives_it() {
        assert!(matches!(
            field_value(&json!("{read_consistency}"), scope).unwrap(),
            Value::Str(s) if &*s == "LOCAL_ONE"
        ));
        assert!(matches!(
            field_value(&json!("{page}"), scope).unwrap(),
            Value::U64(500)
        ));
    }

    #[test]
    fn plain_text_is_text_and_its_placeholders_are_filled_in() {
        assert!(matches!(
            field_value(&json!("LOCAL_QUORUM"), scope).unwrap(),
            Value::Str(s) if &*s == "LOCAL_QUORUM"
        ));
        assert!(matches!(
            field_value(&json!("{page}ms"), scope).unwrap(),
            Value::Str(s) if &*s == "500ms"
        ));
    }

    #[test]
    fn a_name_with_no_fixed_value_is_refused() {
        let err = field_value(&json!("{per_cycle}"), scope).unwrap_err();
        assert!(
            err.contains("`{per_cycle}`") && err.contains("fixed for the op"),
            "{err}"
        );
    }

    #[test]
    fn a_list_or_map_is_refused() {
        assert!(field_value(&json!(["LOCAL_ONE"]), scope).is_err());
        assert!(field_value(&json!({"level": "LOCAL_ONE"}), scope).is_err());
    }
}
