// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Evaluating an op's `verify:` checks against its response (SRD-124).
//!
//! The checks are parsed by [`nmbrs_workload::op_verify`]. Here they are
//! read against a response body; with no response there is nothing to
//! read, and [`no_response`] says so for every check.

use nmbrs_workload::op_verify::{Check, VerifyClause};

use crate::adapter::ResultBody;

/// Whether `clause` holds for `body`.
pub(crate) fn holds(clause: &VerifyClause, body: &dyn ResultBody) -> bool {
    if let Check::MinRows(n) = clause.check {
        return body.element_count() >= n;
    }
    let json = body.to_json();
    // A field check reads a row. A body of zero rows has none, so no
    // field check holds on it, `is: null` included (SRD-125 §2).
    if matches!(&json, serde_json::Value::Array(rows) if rows.is_empty()) {
        return false;
    }
    let value = clause
        .field
        .as_deref()
        .and_then(|f| extract_field_from_json(&json, f));
    match &clause.check {
        Check::NotNull => value.is_some(),
        Check::IsNull => value.is_none(),
        Check::Eq(expected) => value.is_some_and(|v| json_value_as_string(v) == *expected),
        Check::Contains(sub) => {
            value.is_some_and(|v| json_value_as_string(v).contains(sub.as_str()))
        }
        Check::Gte(t) => value.and_then(|v| v.as_f64()).is_some_and(|v| v >= *t),
        Check::Lte(t) => value.and_then(|v| v.as_f64()).is_some_and(|v| v <= *t),
        Check::MinRows(_) => unreachable!("min_rows returns above"),
    }
}

/// The check as the workload wrote it, for messages.
pub(crate) fn render(clause: &VerifyClause) -> String {
    let field = clause.field.as_deref().unwrap_or("");
    match &clause.check {
        Check::Eq(v) => format!("field '{field}' eq '{v}'"),
        Check::Contains(v) => format!("field '{field}' contains '{v}'"),
        Check::Gte(t) => format!("field '{field}' >= {t}"),
        Check::Lte(t) => format!("field '{field}' <= {t}"),
        Check::NotNull => format!("field '{field}' is not_null"),
        Check::IsNull => format!("field '{field}' is null"),
        Check::MinRows(n) => format!("min_rows >= {n}"),
    }
}

/// Why `clause` failed against `body`: the check, what was observed
/// (or why the field could not be read), and an excerpt of the body.
pub(crate) fn describe_failure(clause: &VerifyClause, body: &dyn ResultBody) -> String {
    let excerpt = truncate_for_message(&body.to_text(), 512);
    let observed = match (&clause.check, clause.field.as_deref()) {
        (Check::MinRows(_), _) | (_, None) => format!("{} rows", body.element_count()),
        (_, Some(field)) => observed_field_repr(field, body),
    };
    format!(
        "{} failed (observed: {observed}); body: {excerpt}",
        render(clause)
    )
}

/// The failure of a cycle whose op returned no response: every check
/// had nothing to read.
pub(crate) fn no_response(clauses: &[VerifyClause]) -> String {
    let checks: Vec<String> = clauses.iter().map(render).collect();
    format!(
        "the op returned no response, so `verify:` had nothing to check \
         ({}); a check never passes on a missing response",
        checks.join("; ")
    )
}

/// The observed value of `field`, or why it could not be read: the
/// keys the body has, or that the body is not a JSON object.
fn observed_field_repr(field: &str, body: &dyn ResultBody) -> String {
    let json = body.to_json();
    if let Some(v) = extract_field_from_json(&json, field) {
        let repr = match v {
            serde_json::Value::String(s) => format!("\"{s}\""),
            other => other.to_string(),
        };
        return truncate_for_message(&repr, 160);
    }
    match &json {
        serde_json::Value::Object(map) => {
            let keys: Vec<&str> = map.keys().map(|s| s.as_str()).collect();
            if keys.is_empty() {
                "<field absent; body is an empty JSON object>".to_string()
            } else {
                format!("<field absent; body keys: {keys:?}>")
            }
        }
        serde_json::Value::Array(arr) if arr.is_empty() => {
            "<no row to read; the response has 0 rows>".to_string()
        }
        serde_json::Value::Array(arr) => format!(
            "<field absent; body is a JSON array of {} element{}>",
            arr.len(),
            if arr.len() == 1 { "" } else { "s" },
        ),
        serde_json::Value::Null => "<field absent; body is JSON null>".to_string(),
        other => {
            let short = truncate_for_message(&other.to_string(), 80);
            format!("<not-json: {short}>")
        }
    }
}

/// `s` cut to `max` characters with an ellipsis, on a character
/// boundary.
fn truncate_for_message(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max.saturating_sub(1)).collect();
    format!("{cut}…")
}

/// A field of `json` by name: a top-level key, or a key of the first
/// row of a `rows` array or of a top-level array.
fn extract_field_from_json<'a>(
    json: &'a serde_json::Value,
    field: &str,
) -> Option<&'a serde_json::Value> {
    match json {
        serde_json::Value::Object(obj) => obj.get(field).or_else(|| {
            obj.get("rows")
                .and_then(|r| r.as_array())
                .and_then(|rows| rows.first())
                .and_then(|row| row.get(field))
        }),
        serde_json::Value::Array(rows) => rows.first().and_then(|row| row.get(field)),
        _ => None,
    }
}

/// A JSON value as the text an `eq:` / `contains:` compares.
fn json_value_as_string(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::any::Any;

    #[derive(Debug)]
    struct JsonBody(serde_json::Value);
    impl ResultBody for JsonBody {
        fn to_json(&self) -> serde_json::Value {
            self.0.clone()
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn element_count(&self) -> u64 {
            self.0.as_array().map_or(1, |a| a.len() as u64)
        }
    }

    #[derive(Debug)]
    struct PlainBody(String);
    impl ResultBody for PlainBody {
        fn to_json(&self) -> serde_json::Value {
            serde_json::Value::String(self.0.clone())
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn to_text(&self) -> String {
            self.0.clone()
        }
    }

    fn clause(field: Option<&str>, check: Check) -> VerifyClause {
        VerifyClause {
            field: field.map(str::to_string),
            check,
        }
    }

    #[test]
    fn each_check_reads_its_field() {
        let body = JsonBody(json!({"name": "alice", "status": 200, "balance": 42.5}));
        for (c, expect) in [
            (clause(Some("name"), Check::NotNull), true),
            (clause(Some("age"), Check::NotNull), false),
            (clause(Some("age"), Check::IsNull), true),
            (clause(Some("status"), Check::Eq("200".into())), true),
            (clause(Some("status"), Check::Eq("500".into())), false),
            (clause(Some("name"), Check::Contains("lic".into())), true),
            (clause(Some("balance"), Check::Gte(0.0)), true),
            (clause(Some("balance"), Check::Gte(100.0)), false),
            (clause(Some("balance"), Check::Lte(50.0)), true),
            (clause(Some("name"), Check::Gte(0.0)), false),
        ] {
            assert_eq!(holds(&c, &body), expect, "{}", render(&c));
        }
    }

    #[test]
    fn min_rows_counts_the_rows() {
        let two = JsonBody(json!([{"k": 1}, {"k": 2}]));
        let none = JsonBody(json!([]));
        assert!(holds(&clause(None, Check::MinRows(2)), &two));
        assert!(!holds(&clause(None, Check::MinRows(3)), &two));
        assert!(!holds(&clause(None, Check::MinRows(1)), &none));
    }

    /// A zero-row response has no row to read a field from, so no field
    /// check holds on it, `is: null` included (SRD-125 §2).
    #[test]
    fn no_field_check_holds_on_zero_rows() {
        let none = JsonBody(json!([]));
        for check in [
            Check::IsNull,
            Check::NotNull,
            Check::Eq("1".into()),
            Check::Gte(0.0),
        ] {
            let c = clause(Some("k"), check);
            assert!(!holds(&c, &none), "{}", render(&c));
        }
        let msg = describe_failure(&clause(Some("k"), Check::IsNull), &none);
        assert!(msg.contains("no row to read"), "{msg}");
    }

    #[test]
    fn a_failure_shows_what_was_there() {
        let body = JsonBody(json!({"value": null, "request": {"type": "exec"}}));
        let msg = describe_failure(&clause(Some("status"), Check::Eq("200".into())), &body);
        assert!(msg.contains("field 'status' eq '200' failed"), "{msg}");
        assert!(msg.contains("body keys"), "{msg}");
        assert!(msg.contains("\"request\""), "{msg}");

        let text = PlainBody("<html>404 Not Found</html>".into());
        let msg = describe_failure(&clause(Some("status"), Check::Eq("200".into())), &text);
        assert!(msg.contains("not-json"), "{msg}");
        assert!(msg.contains("404 Not Found"), "{msg}");

        let empty = JsonBody(json!([]));
        let msg = describe_failure(&clause(None, Check::MinRows(1)), &empty);
        assert!(
            msg.contains("min_rows >= 1 failed (observed: 0 rows)"),
            "{msg}"
        );
    }

    #[test]
    fn no_response_names_every_check() {
        let msg = no_response(&[
            clause(Some("status"), Check::Eq("200".into())),
            clause(None, Check::MinRows(1)),
        ]);
        assert!(msg.contains("returned no response"), "{msg}");
        assert!(msg.contains("field 'status' eq '200'"), "{msg}");
        assert!(msg.contains("min_rows >= 1"), "{msg}");
    }
}
