// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A host op's fields (SRD-118 §6.1).

use std::collections::HashMap;
use std::path::PathBuf;

use serde_json::Value;

/// Every op field the adapter knows (SRD-30 AD1).
pub const KNOWN_FIELDS: &[&str] = &["dir", "label", "missing", "unreadable"];

/// What an op does when the directory is not there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    /// Fail the op.
    Error,
    /// Report a directory that holds nothing. For a directory the
    /// target makes on first use, measured before that.
    Zero,
}

/// What an op does about an entry it may not examine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unreadable {
    /// Fail the op, naming the entry.
    Error,
    /// Leave it out of the totals and count it.
    Skip,
}

/// One host op, read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpSpec {
    /// The directory to measure.
    pub dir: PathBuf,
    /// The `dir` label of the op's series.
    pub label: String,
    pub missing: Missing,
    pub unreadable: Unreadable,
}

/// Read an op's fields. `op_name` is the op's own name, which is the
/// measurement's label unless `label:` gives another. `lookup` answers
/// for a `{name}` in a field.
///
/// Every field is fixed when the op is built: none varies by cycle.
pub fn read_op(
    op_name: &str,
    op: &HashMap<String, Value>,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<OpSpec, String> {
    if let Some(unknown) = op.keys().find(|k| !KNOWN_FIELDS.contains(&k.as_str())) {
        return Err(format!(
            "`{unknown}:` is not a field of the host adapter; its fields are {}",
            KNOWN_FIELDS.join(", ")
        ));
    }
    let text = |field: &str| -> Result<Option<String>, String> {
        match op.get(field) {
            None => Ok(None),
            Some(Value::String(raw)) => resolve(field, raw, lookup).map(Some),
            Some(other) => Err(format!("`{field}:` must be text, and is {other}")),
        }
    };
    let dir = text("dir")?.ok_or("holds no `dir:`, the directory to measure")?;
    if dir.trim().is_empty() {
        return Err("`dir:` is empty".to_string());
    }
    let label = text("label")?.unwrap_or_else(|| op_name.to_string());
    if label.trim().is_empty() {
        return Err("`label:` is empty".to_string());
    }
    let missing = match text("missing")?.as_deref() {
        None | Some("error") => Missing::Error,
        Some("zero") => Missing::Zero,
        Some(other) => return Err(format!("`missing: {other}` is not `error` or `zero`")),
    };
    let unreadable = match text("unreadable")?.as_deref() {
        None | Some("error") => Unreadable::Error,
        Some("skip") => Unreadable::Skip,
        Some(other) => return Err(format!("`unreadable: {other}` is not `error` or `skip`")),
    };
    Ok(OpSpec {
        dir: PathBuf::from(dir),
        label,
        missing,
        unreadable,
    })
}

/// A field's final text: each `{name}` replaced by what `lookup`
/// answers, and each `\{` and `\}` written as the brace alone
/// (`nmbrs_workload::op_text`).
fn resolve(
    field: &str,
    raw: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<String, String> {
    use nmbrs_workload::op_text::Piece;

    let mut out = String::with_capacity(raw.len());
    for piece in nmbrs_workload::op_text::pieces(raw) {
        match piece {
            Piece::Brace(brace) => out.push(brace),
            Piece::Group { body, .. } => out.push_str(&lookup(body).ok_or_else(|| {
                format!(
                    "`{field}:` reads '{{{body}}}', which is not a workload param or a name \
                     in scope; every host field is fixed when the op is built and cannot \
                     vary by cycle"
                )
            })?),
            other => other.as_written(&mut out),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn op(value: Value) -> HashMap<String, Value> {
        value.as_object().unwrap().clone().into_iter().collect()
    }

    fn lookup(name: &str) -> Option<String> {
        (name == "data_dir").then(|| "/var/lib/db".to_string())
    }

    #[test]
    fn an_op_is_read_with_its_defaults() {
        let spec = read_op("before", &op(json!({ "dir": "{data_dir}/data" })), &lookup).unwrap();
        assert_eq!(
            spec,
            OpSpec {
                dir: "/var/lib/db/data".into(),
                label: "before".into(),
                missing: Missing::Error,
                unreadable: Unreadable::Error,
            }
        );
        let spec = read_op(
            "before",
            &op(json!({
                "dir": "/x", "label": "data",
                "missing": "zero", "unreadable": "skip",
            })),
            &lookup,
        )
        .unwrap();
        assert_eq!(
            (spec.label.as_str(), spec.missing, spec.unreadable),
            ("data", Missing::Zero, Unreadable::Skip)
        );
    }

    #[test]
    fn what_is_wrong_with_an_op_is_said() {
        for (fields, says) in [
            (json!({ "label": "x" }), "holds no `dir:`"),
            (json!({ "dir": "" }), "`dir:` is empty"),
            (json!({ "dir": 7 }), "`dir:` must be text"),
            (
                json!({ "dir": "/x", "depth": "2" }),
                "`depth:` is not a field",
            ),
            (json!({ "dir": "/x", "label": "" }), "`label:` is empty"),
            (
                json!({ "dir": "/x", "missing": "skip" }),
                "is not `error` or `zero`",
            ),
            (
                json!({ "dir": "/x", "unreadable": "zero" }),
                "is not `error` or `skip`",
            ),
            (json!({ "dir": "{nowhere}/x" }), "reads '{nowhere}'"),
        ] {
            let err = read_op("m", &op(fields.clone()), &lookup).unwrap_err();
            assert!(err.contains(says), "{fields}: {err}");
        }
    }
}
