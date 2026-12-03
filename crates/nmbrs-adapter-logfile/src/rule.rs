// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Rules: what a workload asks the tail to find (SRD-117 §5).
//!
//! A [`RuleSpec`] is a rule as written. A [`Rule`] is the same rule
//! compiled: a matcher for one line, the fields a match yields, and the
//! literals a matching line must hold, which the chunk scan searches
//! for so that lines holding none of them are never looked at.

use crate::pattern::{FieldType, Outcome, Pattern, Val, is_identifier};

/// How a rule's field is recorded on every match (SRD-117 §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordKind {
    Histogram,
    Gauge,
    Counter,
}

impl RecordKind {
    pub fn parse(text: &str) -> Result<Self, String> {
        Ok(match text {
            "histogram" => Self::Histogram,
            "gauge" => Self::Gauge,
            "counter" => Self::Counter,
            other => {
                return Err(format!(
                    "unknown record kind '{other}'; the kinds are histogram, gauge, counter"
                ));
            }
        })
    }
}

/// The three ways a rule can describe its line.
#[derive(Debug, Clone, PartialEq)]
pub enum RuleForm {
    Contains(String),
    Pattern(String),
    Regex {
        source: String,
        fields: Vec<(String, FieldType)>,
    },
}

/// A rule as the workload wrote it.
#[derive(Debug, Clone, PartialEq)]
pub struct RuleSpec {
    pub name: String,
    pub form: RuleForm,
    pub record: Vec<(String, RecordKind)>,
    pub keep_line: bool,
}

/// Result members every rule has. A rule name ending in one of these
/// would collide with another rule's members.
const RESERVED_SUFFIXES: &[&str] = &["_count", "_at", "_seen_at", "_seq", "_line"];

#[derive(Debug)]
enum Matcher {
    Contains(Vec<u8>),
    Pattern(Pattern),
    Regex {
        re: regex::bytes::Regex,
        /// Capture-group index and type of each field.
        groups: Vec<(usize, FieldType)>,
    },
}

/// A compiled rule.
#[derive(Debug)]
pub struct Rule {
    pub name: String,
    matcher: Matcher,
    /// The fields a match yields, in order.
    pub fields: Vec<(String, FieldType)>,
    /// Literals of which a matching line holds at least one. Empty for
    /// a rule that offers none: such a rule is tried on every line.
    pub literals: Vec<Vec<u8>>,
    /// Field index and kind of each per-match instrument.
    pub record: Vec<(usize, RecordKind)>,
    pub keep_line: bool,
}

/// More literal alternatives than this and a rule is tried on every
/// line instead: the search would no longer be a small-set scan.
const MAX_LITERALS: usize = 64;

impl Rule {
    /// Compile a rule, refusing what §8 lists.
    pub fn compile(spec: &RuleSpec) -> Result<Self, String> {
        let name = &spec.name;
        if !is_identifier(name) {
            return Err(format!("rule name '{name}' is not an identifier"));
        }
        if let Some(suffix) = RESERVED_SUFFIXES.iter().find(|s| name.ends_with(**s)) {
            return Err(format!(
                "rule name '{name}' ends in '{suffix}', which names a result member every rule has"
            ));
        }
        let fail = |e: String| format!("rule '{name}': {e}");

        let (matcher, fields, literals) = match &spec.form {
            RuleForm::Contains(text) => {
                if text.is_empty() {
                    return Err(fail("`contains:` is empty".into()));
                }
                let bytes = text.as_bytes().to_vec();
                (Matcher::Contains(bytes.clone()), Vec::new(), vec![bytes])
            }
            RuleForm::Pattern(text) => {
                let pattern =
                    Pattern::compile(text).map_err(|e| fail(format!("`pattern:` {e}")))?;
                let fields = pattern.fields().to_vec();
                let literals = vec![pattern.anchor().to_vec()];
                (Matcher::Pattern(pattern), fields, literals)
            }
            RuleForm::Regex { source, fields } => {
                let re = regex::bytes::Regex::new(source)
                    .map_err(|e| fail(format!("`regex:` does not compile: {e}")))?;
                let mut groups = Vec::new();
                let mut typed = Vec::new();
                for (index, group) in re.capture_names().enumerate() {
                    let Some(group) = group else { continue };
                    let ty = fields
                        .iter()
                        .find(|(n, _)| n == group)
                        .map_or(FieldType::Str, |(_, t)| *t);
                    groups.push((index, ty));
                    typed.push((group.to_string(), ty));
                }
                if let Some((unknown, _)) = fields
                    .iter()
                    .find(|(n, _)| !typed.iter().any(|(g, _)| g == n))
                {
                    return Err(fail(format!(
                        "`fields:` names '{unknown}', which is not a named group of the regex"
                    )));
                }
                let literals = required_literals(source);
                (Matcher::Regex { re, groups }, typed, literals)
            }
        };

        let mut record = Vec::new();
        for (field, kind) in &spec.record {
            let Some(index) = fields.iter().position(|(n, _)| n == field) else {
                return Err(fail(format!(
                    "`record:` names '{field}', which is not a field of the rule"
                )));
            };
            let ty = fields[index].1;
            let allowed = match kind {
                RecordKind::Histogram | RecordKind::Gauge => ty.is_numeric(),
                RecordKind::Counter => ty == FieldType::U64,
            };
            if !allowed {
                return Err(fail(
                    format!(
                        "`record: {{{field}: {kind:?}}}` needs {}, and '{field}' is {ty:?}",
                        if *kind == RecordKind::Counter {
                            "a u64 field"
                        } else {
                            "a numeric field"
                        },
                    )
                    .to_lowercase(),
                ));
            }
            record.push((index, *kind));
        }

        Ok(Self {
            name: name.clone(),
            matcher,
            fields,
            literals,
            record,
            keep_line: spec.keep_line,
        })
    }

    /// Whether the rule offers no literal and so runs on every line.
    pub fn every_line(&self) -> bool {
        self.literals.is_empty()
    }

    /// Match one line, which carries no newline.
    pub fn match_line(&self, line: &[u8]) -> Outcome {
        match &self.matcher {
            Matcher::Contains(literal) => {
                if memchr::memmem::find(line, literal).is_some() {
                    Outcome::Match(Vec::new())
                } else {
                    Outcome::NoMatch
                }
            }
            Matcher::Pattern(pattern) => pattern.match_line(line),
            Matcher::Regex { re, groups } => {
                let Some(caps) = re.captures(line) else {
                    return Outcome::NoMatch;
                };
                let mut vals: Vec<Val> = Vec::with_capacity(groups.len());
                for (slot, (index, ty)) in groups.iter().enumerate() {
                    // A group that took no part in the match (an
                    // optional one) reads as empty text.
                    let text = caps.get(*index).map_or(&b""[..], |m| m.as_bytes());
                    match ty.read(text) {
                        Some(v) => vals.push(v),
                        None => return Outcome::FieldError(slot),
                    }
                }
                Outcome::Match(vals)
            }
        }
    }
}

/// The literals with one of which every match of `source` begins, or
/// none when the expression does not determine a usable set.
fn required_literals(source: &str) -> Vec<Vec<u8>> {
    let Ok(hir) = regex_syntax::ParserBuilder::new()
        .utf8(false)
        .build()
        .parse(source)
    else {
        return Vec::new();
    };
    let seq = regex_syntax::hir::literal::Extractor::new().extract(&hir);
    let Some(literals) = seq.literals() else {
        return Vec::new();
    };
    if literals.is_empty()
        || literals.len() > MAX_LITERALS
        || literals.iter().any(|l| l.as_bytes().is_empty())
    {
        return Vec::new();
    }
    literals.iter().map(|l| l.as_bytes().to_vec()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(name: &str, form: RuleForm) -> RuleSpec {
        RuleSpec {
            name: name.into(),
            form,
            record: Vec::new(),
            keep_line: false,
        }
    }

    #[test]
    fn contains_matches_a_line_holding_the_literal() {
        let rule = Rule::compile(&spec(
            "started",
            RuleForm::Contains("Startup complete".into()),
        ))
        .unwrap();
        assert_eq!(rule.literals, vec![b"Startup complete".to_vec()]);
        assert_eq!(
            rule.match_line(b"INFO Startup complete in 3s"),
            Outcome::Match(vec![])
        );
        assert_eq!(rule.match_line(b"INFO Startup begun"), Outcome::NoMatch);
    }

    #[test]
    fn regex_groups_are_typed_fields() {
        let rule = Rule::compile(&spec(
            "compacted",
            RuleForm::Regex {
                source: r"Compacted (?P<inputs>\d+) sstables .* (?P<bytes>\d+) bytes".into(),
                fields: vec![
                    ("inputs".into(), FieldType::U64),
                    ("bytes".into(), FieldType::U64),
                ],
            },
        ))
        .unwrap();
        assert_eq!(rule.literals, vec![b"Compacted ".to_vec()]);
        assert_eq!(
            rule.match_line(b"x Compacted 4 sstables to [a,b] 9000 bytes"),
            Outcome::Match(vec![Val::U64(4), Val::U64(9000)])
        );
    }

    #[test]
    fn a_regex_with_no_required_literal_runs_on_every_line() {
        let rule = Rule::compile(&spec(
            "shape",
            RuleForm::Regex {
                source: r"^\d+ \w+$".into(),
                fields: Vec::new(),
            },
        ))
        .unwrap();
        assert!(rule.every_line());
        assert_eq!(rule.match_line(b"12 abc"), Outcome::Match(vec![]));
    }

    #[test]
    fn an_alternation_offers_each_branch_literal() {
        let rule = Rule::compile(&spec(
            "bad",
            RuleForm::Regex {
                source: r"(ERROR|FATAL) (?P<what>.*)".into(),
                fields: Vec::new(),
            },
        ))
        .unwrap();
        let mut literals = rule.literals.clone();
        literals.sort();
        assert_eq!(literals, vec![b"ERROR ".to_vec(), b"FATAL ".to_vec()]);
        assert_eq!(rule.fields, vec![("what".to_string(), FieldType::Str)]);
    }

    #[test]
    fn what_is_refused_says_why() {
        let err = Rule::compile(&spec("x_count", RuleForm::Contains("a".into()))).unwrap_err();
        assert!(err.contains("ends in '_count'"), "{err}");
        let err = Rule::compile(&spec("x", RuleForm::Contains(String::new()))).unwrap_err();
        assert!(err.contains("is empty"), "{err}");
        let err = Rule::compile(&spec(
            "x",
            RuleForm::Regex {
                source: "(".into(),
                fields: Vec::new(),
            },
        ))
        .unwrap_err();
        assert!(err.contains("does not compile"), "{err}");
        let err = Rule::compile(&spec(
            "x",
            RuleForm::Regex {
                source: "a(?P<n>b)".into(),
                fields: vec![("m".into(), FieldType::U64)],
            },
        ))
        .unwrap_err();
        assert!(err.contains("not a named group"), "{err}");

        let mut bad_record = spec("x", RuleForm::Pattern("a <s:str> b <n:i64> c".into()));
        bad_record.record = vec![("s".into(), RecordKind::Histogram)];
        let err = Rule::compile(&bad_record).unwrap_err();
        assert!(err.contains("needs a numeric field"), "{err}");
        bad_record.record = vec![("n".into(), RecordKind::Counter)];
        let err = Rule::compile(&bad_record).unwrap_err();
        assert!(err.contains("needs a u64 field"), "{err}");
        bad_record.record = vec![("zz".into(), RecordKind::Gauge)];
        let err = Rule::compile(&bad_record).unwrap_err();
        assert!(err.contains("not a field of the rule"), "{err}");
    }
}
