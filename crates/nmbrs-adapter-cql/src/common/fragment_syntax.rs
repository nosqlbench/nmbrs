// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! CQL syntax from dataset structure (SRD-115 §4.3, D-14).
//!
//! - [`clause`] writes a form's `WHERE` conditions with one `?` per
//!   value, once per form, and refuses what CQL cannot express.
//! - [`tuple()`] writes the markers of a record's `VALUES` list.
//! - [`columns`] writes a record layout's column definitions, from
//!   the type table in [`super::fragment`].

use polydat::dataset_value::vectordata::binding::BindType;
use polydat::dataset_value::vectordata::formats::pnode::template::PredicateTemplate;
use polydat::dataset_value::vectordata::formats::pnode::{ConjugateType, FieldRef, OpType};

use super::fragment_collections::ColumnType;

/// A form's `WHERE` conditions, with the number of values they take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clause {
    /// The conditions joined with `AND`, one `?` per value.
    pub text: String,
    /// How many `?` the text holds. They are the statement's
    /// parameters in the order the form's binder hands values over.
    pub parameters: usize,
}

/// Write a form as CQL conditions.
///
/// `template` is the form's template in canonical order, which is the
/// order its binder hands values over in, so the n-th `?` takes the
/// n-th value. Refuses what CQL has no relation for (`!=`, a pattern
/// match), a disjunction, and a field named by position.
pub fn clause(template: &PredicateTemplate) -> Result<Clause, String> {
    let mut clause = Clause {
        text: String::new(),
        parameters: 0,
    };
    write_conditions(template, &mut clause)?;
    Ok(clause)
}

fn write_conditions(template: &PredicateTemplate, out: &mut Clause) -> Result<(), String> {
    match template {
        PredicateTemplate::Predicate {
            field,
            op,
            comparands,
        } => {
            let FieldRef::Named(name) = field else {
                return Err(format!(
                    "{field} names a field by position, and a CQL condition names a column"
                ));
            };
            let column = identifier(name);
            let relation = match op {
                OpType::Eq => "=",
                OpType::Gt => ">",
                OpType::Lt => "<",
                OpType::Ge => ">=",
                OpType::Le => "<=",
                OpType::In => {
                    out.text.push_str(&column);
                    out.text.push_str(" IN (");
                    out.text.push_str(&tuple(comparands.len()));
                    out.text.push(')');
                    out.parameters += comparands.len();
                    return Ok(());
                }
                OpType::Ne => {
                    return Err(format!("CQL has no `!=` relation (on `{name}`)"));
                }
                OpType::Matches => {
                    return Err(format!("CQL has no pattern-match relation (on `{name}`)"));
                }
            };
            out.text.push_str(&column);
            out.text.push(' ');
            out.text.push_str(relation);
            out.text.push_str(" ?");
            out.parameters += 1;
            Ok(())
        }
        PredicateTemplate::Conjugate {
            conjugate_type,
            children,
        } => {
            match conjugate_type {
                ConjugateType::And | ConjugateType::Pred => {}
                ConjugateType::Or => {
                    return Err("CQL has no `OR` between conditions".into());
                }
            }
            for (i, child) in children.iter().enumerate() {
                if i > 0 {
                    out.text.push_str(" AND ");
                }
                write_conditions(child, out)?;
            }
            Ok(())
        }
    }
}

/// `n` parameter markers, comma-separated: a record's `VALUES` list.
pub fn tuple(n: usize) -> String {
    let mut out = String::with_capacity(n * 3);
    for i in 0..n {
        if i > 0 {
            out.push_str(", ");
        }
        out.push('?');
    }
    out
}

/// A record layout's column definitions, `name type` comma-separated,
/// in layout order: what goes in a `CREATE TABLE`.
///
/// Every field with no CQL type is named in the one error, each with
/// its reason.
pub fn columns(names: &[String], types: &[BindType]) -> Result<String, String> {
    let mut defs = Vec::with_capacity(names.len());
    let mut refused = Vec::new();
    for (name, bind) in names.iter().zip(types) {
        match ColumnType::of(bind) {
            Ok(column) => defs.push(format!("{} {}", identifier(name), column.name())),
            Err(why) => refused.push(format!("`{name}`: {why}")),
        }
    }
    if refused.is_empty() {
        Ok(defs.join(", "))
    } else {
        Err(format!(
            "no CQL column for {} of {} fields: {}",
            refused.len(),
            names.len(),
            refused.join("; ")
        ))
    }
}

/// A column name as CQL writes it: bare when it is a lowercase
/// identifier, double-quoted otherwise so its case and characters
/// survive.
pub fn identifier(name: &str) -> String {
    let mut chars = name.chars();
    let bare = chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if bare {
        name.to_string()
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn condition(field: &str, op: OpType, slots: usize) -> PredicateTemplate {
        PredicateTemplate::Predicate {
            field: FieldRef::Named(field.into()),
            op,
            comparands: vec![None; slots],
        }
    }

    fn all_of(children: Vec<PredicateTemplate>) -> PredicateTemplate {
        PredicateTemplate::Conjugate {
            conjugate_type: ConjugateType::And,
            children,
        }
    }

    #[test]
    fn a_form_is_written_with_one_marker_per_value() {
        let range = all_of(vec![
            condition("year", OpType::Ge, 1),
            condition("year", OpType::Le, 1),
            condition("topic", OpType::Eq, 1),
        ]);
        assert_eq!(
            clause(&range).unwrap(),
            Clause {
                text: "year >= ? AND year <= ? AND topic = ?".into(),
                parameters: 3,
            }
        );
        let single = clause(&condition("open", OpType::Eq, 1)).unwrap();
        assert_eq!((single.text.as_str(), single.parameters), ("open = ?", 1));
    }

    #[test]
    fn membership_takes_a_marker_per_member() {
        let got = clause(&condition("lang", OpType::In, 3)).unwrap();
        assert_eq!(got.text, "lang IN (?, ?, ?)");
        assert_eq!(got.parameters, 3);
    }

    #[test]
    fn what_cql_cannot_say_is_refused_by_name() {
        let ne = clause(&condition("lang", OpType::Ne, 1)).unwrap_err();
        assert!(ne.contains("`!=`") && ne.contains("`lang`"), "{ne}");
        let like = clause(&condition("title", OpType::Matches, 1)).unwrap_err();
        assert!(like.contains("pattern-match"), "{like}");
        let either = PredicateTemplate::Conjugate {
            conjugate_type: ConjugateType::Or,
            children: vec![condition("a", OpType::Eq, 1), condition("b", OpType::Eq, 1)],
        };
        assert!(clause(&either).unwrap_err().contains("`OR`"));
        let by_position = PredicateTemplate::Predicate {
            field: FieldRef::Index(2),
            op: OpType::Eq,
            comparands: vec![None],
        };
        assert!(clause(&by_position).unwrap_err().contains("by position"));
        // A refusal inside a conjunction refuses the whole form.
        let mixed = all_of(vec![
            condition("a", OpType::Eq, 1),
            condition("b", OpType::Ne, 1),
        ]);
        assert!(clause(&mixed).is_err());
    }

    #[test]
    fn a_name_that_is_not_a_bare_identifier_is_quoted() {
        assert_eq!(identifier("citation_count2"), "citation_count2");
        assert_eq!(identifier("Year"), "\"Year\"");
        assert_eq!(identifier("2nd"), "\"2nd\"");
        assert_eq!(identifier("a b"), "\"a b\"");
        assert_eq!(identifier("say\"so"), "\"say\"\"so\"");
        assert_eq!(
            clause(&condition("Year", OpType::Eq, 1)).unwrap().text,
            "\"Year\" = ?"
        );
    }

    #[test]
    fn a_layout_becomes_column_definitions() {
        let names = vec!["title".to_string(), "Year".into(), "score".into()];
        let types = vec![BindType::Text, BindType::Int16, BindType::Float16];
        assert_eq!(
            columns(&names, &types).unwrap(),
            "title text, \"Year\" smallint, score float"
        );
        assert_eq!(tuple(3), "?, ?, ?");
        assert_eq!(tuple(0), "");
    }

    #[test]
    fn fields_with_no_column_are_all_named() {
        let names = vec![
            "ok".to_string(),
            "tags".into(),
            "seen".into(),
            "what".into(),
        ];
        let types = vec![
            BindType::Bool,
            BindType::List(None),
            BindType::TimestampNanos,
            BindType::Null,
        ];
        let err = columns(&names, &types).unwrap_err();
        assert!(err.contains("3 of 4 fields"), "{err}");
        for field in ["`tags`", "`seen`", "`what`"] {
            assert!(err.contains(field), "{err}");
        }
        assert!(!err.contains("`ok`"), "{err}");
    }
}
