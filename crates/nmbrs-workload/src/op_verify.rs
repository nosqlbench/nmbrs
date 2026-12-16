// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The grammar of an op's `verify:` block (SRD-124 §2).
//!
//! One walker reads the block in both places it is checked. When the
//! workload is parsed, [`check_shape`] refuses a block that is not a
//! list of well-formed checks, and accepts a bound that is still a
//! `{placeholder}`. When the phase sets the op up, after placeholders
//! resolve, [`parse`] returns the checks and refuses a bound that is
//! not a number.

use serde_json::Value as JVal;

/// One check of a `verify:` block.
#[derive(Debug, Clone, PartialEq)]
pub enum Check {
    /// The field's value, as text, equals this.
    Eq(String),
    /// The field's value, as text, contains this.
    Contains(String),
    /// The field is a number `>=` this.
    Gte(f64),
    /// The field is a number `<=` this.
    Lte(f64),
    /// The field is present.
    NotNull,
    /// The field is absent.
    IsNull,
    /// The response has at least this many rows (`>= 1`).
    MinRows(u64),
}

/// A check and the field it reads; `field` is `None` for `min_rows`,
/// which reads the response's row count.
#[derive(Debug, Clone, PartialEq)]
pub struct VerifyClause {
    /// The response field the check reads.
    pub field: Option<String>,
    /// The check.
    pub check: Check,
}

/// The keys a check item may have.
const ITEM_KEYS: &[&str] = &["field", "eq", "contains", "gte", "lte", "is", "min_rows"];

/// The keys that name a check; an item has exactly one.
const CHECK_KEYS: &[&str] = &["eq", "contains", "gte", "lte", "is", "min_rows"];

/// Whether a bound may still be an unresolved `{placeholder}`.
#[derive(Clone, Copy, PartialEq)]
enum Bounds {
    /// When the workload is parsed: a `{placeholder}` is checked later.
    MayBePlaceholders,
    /// When the phase sets the op up: every bound is a number.
    Resolved,
}

/// Refuse a `verify:` block that is not a list of well-formed checks.
/// A bound that is a `{placeholder}` is accepted here and checked by
/// [`parse`] once it resolves.
pub fn check_shape(op: &str, value: &JVal) -> Result<(), String> {
    walk(op, value, Bounds::MayBePlaceholders).map(|_| ())
}

/// The checks of a `verify:` block whose placeholders have resolved,
/// or why the block is refused.
pub fn parse(op: &str, value: &JVal) -> Result<Vec<VerifyClause>, String> {
    walk(op, value, Bounds::Resolved)
}

fn walk(op: &str, value: &JVal, bounds: Bounds) -> Result<Vec<VerifyClause>, String> {
    let items = value.as_array().ok_or_else(|| {
        format!(
            "op '{op}': `verify:` must be a list of checks, such as \
             `verify: [{{field: status, eq: \"200\"}}, {{min_rows: 1}}]`; got {}",
            kind(value)
        )
    })?;
    if items.is_empty() {
        return Err(format!(
            "op '{op}': `verify: []` lists no checks, so it checks nothing; \
             remove it or add a check"
        ));
    }
    let mut clauses = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let at = format!("op '{op}': `verify:` item {}", i + 1);
        if let Some(clause) = item_clause(&at, item, bounds)? {
            clauses.push(clause);
        }
    }
    Ok(clauses)
}

/// One item's check; `None` only for a bound left to resolve
/// ([`Bounds::MayBePlaceholders`]).
fn item_clause(at: &str, item: &JVal, bounds: Bounds) -> Result<Option<VerifyClause>, String> {
    let obj = item
        .as_object()
        .ok_or_else(|| format!("{at} must be a mapping with one check; got {}", kind(item)))?;
    if let Some(key) = obj.keys().find(|k| !ITEM_KEYS.contains(&k.as_str())) {
        return Err(format!(
            "{at} has the key `{key}`, which is not a check; an item has \
             `field:` and one of: {}",
            CHECK_KEYS.join(", ")
        ));
    }
    let named: Vec<&str> = CHECK_KEYS
        .iter()
        .copied()
        .filter(|k| obj.contains_key(*k))
        .collect();
    let key = match named.as_slice() {
        [key] => *key,
        [] => {
            return Err(format!(
                "{at} names no check; give it one of: {}",
                CHECK_KEYS.join(", ")
            ));
        }
        many => {
            return Err(format!(
                "{at} names {} checks ({}); write each as its own item",
                many.len(),
                many.join(", ")
            ));
        }
    };
    let raw = &obj[key];
    let field = match (key, obj.get("field")) {
        ("min_rows", None) => None,
        ("min_rows", Some(_)) => {
            return Err(format!(
                "{at}: `min_rows:` counts the response's rows and reads no \
                 field; remove `field:`"
            ));
        }
        (_, Some(JVal::String(f))) if !f.trim().is_empty() => Some(f.clone()),
        (_, Some(other)) => {
            return Err(format!(
                "{at}: `field:` must name a response field; got {}",
                kind(other)
            ));
        }
        (_, None) => {
            return Err(format!(
                "{at}: `{key}:` reads a response field; add `field: <name>`"
            ));
        }
    };
    let check = match key {
        "eq" => Check::Eq(scalar_text(at, key, raw)?),
        "contains" => Check::Contains(scalar_text(at, key, raw)?),
        "gte" => match number(at, key, raw, bounds)? {
            Some(n) => Check::Gte(n),
            None => return Ok(None),
        },
        "lte" => match number(at, key, raw, bounds)? {
            Some(n) => Check::Lte(n),
            None => return Ok(None),
        },
        "is" => match raw.as_str() {
            Some("not_null") => Check::NotNull,
            Some("null") => Check::IsNull,
            _ => {
                return Err(format!(
                    "{at}: `is:` takes `not_null` or `null`; got {}",
                    shown(raw)
                ));
            }
        },
        "min_rows" => match row_count(at, raw, bounds)? {
            Some(n) => Check::MinRows(n),
            None => return Ok(None),
        },
        _ => unreachable!("CHECK_KEYS holds every check key matched above"),
    };
    Ok(Some(VerifyClause { field, check }))
}

/// The text an `eq:` or `contains:` compares against.
fn scalar_text(at: &str, key: &str, raw: &JVal) -> Result<String, String> {
    match raw {
        JVal::String(s) => Ok(s.clone()),
        JVal::Number(_) | JVal::Bool(_) => Ok(raw.to_string()),
        other => Err(format!(
            "{at}: `{key}:` compares against a single value; got {}",
            kind(other)
        )),
    }
}

/// A `gte:` / `lte:` bound: a number, or a string holding one. `None`
/// for a placeholder left to resolve.
fn number(at: &str, key: &str, raw: &JVal, bounds: Bounds) -> Result<Option<f64>, String> {
    let parsed = raw
        .as_f64()
        .or_else(|| raw.as_str().and_then(|s| s.trim().parse::<f64>().ok()));
    match parsed {
        Some(n) => Ok(Some(n)),
        None if deferred(raw, bounds) => Ok(None),
        None => Err(format!(
            "{at}: `{key}: {}` is not a number; a bound is a number \
             (`{key}: 5`) or a string holding one (`{key}: \"5\"`){}",
            shown(raw),
            unresolved_hint(raw)
        )),
    }
}

/// A `min_rows:` count: an integer of at least 1, or a string holding
/// one. `None` for a placeholder left to resolve.
fn row_count(at: &str, raw: &JVal, bounds: Bounds) -> Result<Option<u64>, String> {
    let parsed = raw
        .as_u64()
        .or_else(|| raw.as_str().and_then(|s| s.trim().parse::<u64>().ok()));
    match parsed {
        Some(0) => Err(format!(
            "{at}: `min_rows: 0` holds for every response, so it checks \
             nothing; use `min_rows: 1` or more"
        )),
        Some(n) => Ok(Some(n)),
        None if deferred(raw, bounds) => Ok(None),
        None => Err(format!(
            "{at}: `min_rows: {}` is not a whole number of rows; write \
             `min_rows: 1` or more{}",
            shown(raw),
            unresolved_hint(raw)
        )),
    }
}

/// Whether `raw` is a `{placeholder}` that is checked once it resolves.
fn deferred(raw: &JVal, bounds: Bounds) -> bool {
    bounds == Bounds::MayBePlaceholders && raw.as_str().is_some_and(|s| s.contains('{'))
}

fn unresolved_hint(raw: &JVal) -> &'static str {
    if raw.as_str().is_some_and(|s| s.contains('{')) {
        "; the `{placeholder}` did not resolve"
    } else {
        ""
    }
}

fn shown(raw: &JVal) -> String {
    match raw {
        JVal::String(s) => format!("\"{s}\""),
        other => other.to_string(),
    }
}

fn kind(v: &JVal) -> &'static str {
    match v {
        JVal::Null => "nothing",
        JVal::Bool(_) => "a boolean",
        JVal::Number(_) => "a number",
        JVal::String(_) => "a string",
        JVal::Array(_) => "a list",
        JVal::Object(_) => "a mapping",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_list_of_checks_parses() {
        let clauses = parse(
            "op",
            &json!([
                {"field": "name", "is": "not_null"},
                {"field": "gone", "is": "null"},
                {"field": "balance", "gte": 0},
                {"field": "value", "lte": " 5 "},
                {"field": "status", "eq": 200},
                {"field": "msg", "contains": "ok"},
                {"min_rows": "2"},
            ]),
        )
        .expect("parse");
        let checks: Vec<Check> = clauses.iter().map(|c| c.check.clone()).collect();
        assert_eq!(
            checks,
            vec![
                Check::NotNull,
                Check::IsNull,
                Check::Gte(0.0),
                Check::Lte(5.0),
                Check::Eq("200".into()),
                Check::Contains("ok".into()),
                Check::MinRows(2),
            ]
        );
        assert_eq!(clauses[0].field.as_deref(), Some("name"));
        assert_eq!(clauses[6].field, None);
    }

    #[test]
    fn a_block_that_is_not_a_list_is_refused() {
        for block in [json!("min_rows >= 1"), json!({"min_rows": 1}), json!([])] {
            let err = check_shape("op", &block).expect_err("refused");
            assert!(err.contains("op 'op'"), "{err}");
        }
    }

    #[test]
    fn a_malformed_item_is_refused_naming_it() {
        for (item, says) in [
            (json!({"eq": "1"}), "add `field: <name>`"),
            (json!({"field": "x"}), "names no check"),
            (json!({"field": "x", "ne": 1}), "`ne`"),
            (json!({"field": "x", "gt": 1}), "`gt`"),
            (
                json!({"field": "x", "is": "notnull"}),
                "`not_null` or `null`",
            ),
            (json!({"field": "x", "eq": 1, "gte": 0}), "2 checks"),
            (json!({"field": "x", "min_rows": 1}), "remove `field:`"),
            (json!("field: x"), "must be a mapping"),
        ] {
            let err = check_shape("op", &json!([{"min_rows": 1}, item])).expect_err("refused");
            assert!(err.contains("item 2"), "{err}");
            assert!(err.contains(says), "expected `{says}` in: {err}");
        }
    }

    #[test]
    fn min_rows_is_a_whole_number_of_at_least_one() {
        for bad in [
            json!(0),
            json!("0"),
            json!(1.5),
            json!("1.5"),
            json!("many"),
        ] {
            assert!(
                parse("op", &json!([{"min_rows": bad}])).is_err(),
                "min_rows {bad} must be refused"
            );
        }
        assert_eq!(
            parse("op", &json!([{"min_rows": 3}])).unwrap()[0].check,
            Check::MinRows(3)
        );
    }

    #[test]
    fn a_placeholder_bound_waits_for_setup_then_must_be_a_number() {
        let block = json!([{"field": "v", "lte": "{limit}"}, {"min_rows": "{n}"}]);
        check_shape("op", &block).expect("a placeholder is checked once it resolves");
        let err = parse("op", &block).expect_err("unresolved at setup");
        assert!(err.contains("did not resolve"), "{err}");
        let err = check_shape("op", &json!([{"field": "v", "gte": "abc"}])).expect_err("text");
        assert!(err.contains("is not a number"), "{err}");
    }
}
