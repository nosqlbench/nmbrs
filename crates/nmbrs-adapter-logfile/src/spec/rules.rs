// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Reading an op's `rules:` (SRD-117 §5).

use serde_json::Value;

use super::{Fields, SpecError};
use crate::pattern::FieldType;
use crate::rule::{RecordKind, RuleForm, RuleSpec};

/// Read `rules:`: a mapping of rule name to rule.
pub(super) fn read_rules(fields: &Fields<'_>) -> Result<Vec<RuleSpec>, SpecError> {
    let invalid = |m: String| SpecError::Invalid(m);
    let Some(value) = fields.op.get("rules") else {
        return Ok(Vec::new());
    };
    let Value::Object(map) = value else {
        return Err(invalid(
            "`rules:` must be a mapping of rule name to rule".into(),
        ));
    };
    let mut rules = Vec::new();
    for (name, body) in map {
        let Value::Object(body) = body else {
            return Err(invalid(format!(
                "rule '{name}' must be a mapping holding one of contains, pattern, regex"
            )));
        };
        if let Some(unknown) = body.keys().find(|k| {
            ![
                "contains",
                "pattern",
                "regex",
                "fields",
                "record",
                "keep_line",
            ]
            .contains(&k.as_str())
        }) {
            return Err(invalid(format!(
                "rule '{name}': `{unknown}:` is not a rule field; they are contains, pattern, regex, fields, record, keep_line"
            )));
        }
        let text = |key: &str| -> Result<Option<String>, SpecError> {
            match body.get(key) {
                None => Ok(None),
                Some(Value::String(s)) => {
                    fields.resolve(&format!("rules.{name}.{key}"), s).map(Some)
                }
                Some(other) => Err(SpecError::Invalid(format!(
                    "rule '{name}': `{key}:` must be text, and is {other}"
                ))),
            }
        };
        let typed_map = |key: &str| -> Result<Vec<(String, String)>, SpecError> {
            match body.get(key) {
                None => Ok(Vec::new()),
                Some(Value::Object(entries)) => entries
                    .iter()
                    .map(|(k, v)| match v {
                        Value::String(s) => Ok((k.clone(), s.clone())),
                        other => Err(SpecError::Invalid(format!(
                            "rule '{name}': `{key}.{k}:` must be a name, and is {other}"
                        ))),
                    })
                    .collect(),
                Some(other) => Err(SpecError::Invalid(format!(
                    "rule '{name}': `{key}:` must be a mapping, and is {other}"
                ))),
            }
        };

        let forms = (text("contains")?, text("pattern")?, text("regex")?);
        let field_types = typed_map("fields")?;
        let form = match forms {
            (Some(literal), None, None) => RuleForm::Contains(literal),
            (None, Some(pattern), None) => RuleForm::Pattern(pattern),
            (None, None, Some(source)) => RuleForm::Regex {
                source,
                fields: field_types
                    .iter()
                    .map(|(field, ty)| {
                        FieldType::parse(ty)
                            .map(|ty| (field.clone(), ty))
                            .map_err(|e| {
                                SpecError::Invalid(format!("rule '{name}': `fields.{field}`: {e}"))
                            })
                    })
                    .collect::<Result<_, _>>()?,
            },
            _ => {
                return Err(invalid(format!(
                    "rule '{name}' must hold exactly one of contains, pattern, regex"
                )));
            }
        };
        if !field_types.is_empty() && !matches!(form, RuleForm::Regex { .. }) {
            return Err(invalid(format!(
                "rule '{name}': `fields:` types the named groups of a `regex:`; a `pattern:` types its fields in place"
            )));
        }
        let record = typed_map("record")?
            .into_iter()
            .map(|(field, kind)| {
                RecordKind::parse(&kind)
                    .map(|kind| (field.clone(), kind))
                    .map_err(|e| {
                        SpecError::Invalid(format!("rule '{name}': `record.{field}`: {e}"))
                    })
            })
            .collect::<Result<_, _>>()?;
        let keep_line = match body.get("keep_line") {
            None => false,
            Some(Value::Bool(b)) => *b,
            Some(other) => {
                return Err(invalid(format!(
                    "rule '{name}': `keep_line:` must be true or false, and is {other}"
                )));
            }
        };
        rules.push(RuleSpec {
            name: name.clone(),
            form,
            record,
            keep_line,
        });
    }
    rules.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(rules)
}
