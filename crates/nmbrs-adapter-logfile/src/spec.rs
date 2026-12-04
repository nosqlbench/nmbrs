// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! An op's fields, read into what the adapter acts on (SRD-117 §3, §4).
//!
//! Every field is a constant of the workload: `{name}` in a field is
//! replaced from the names in scope when the workload loads, and a
//! field that still holds one afterwards is refused (axiom LF6).

use std::collections::HashMap;
use std::time::Duration;

use serde_json::Value;

use crate::change::{Intervals, Watch};
use crate::fileset::Order;
use crate::pattern::is_identifier;
use crate::rule::RuleSpec;
use crate::timestamp::Zone;
use crate::units::parse_duration;

/// Every op field the adapter knows (SRD-30 AD1).
pub const KNOWN_FIELDS: &[&str] = &[
    "log",
    "file",
    "order",
    "timestamp",
    "timezone",
    "start",
    "watch",
    "idle_interval",
    "busy_interval",
    "guard_interval",
    "chunk",
    "max_line",
    "appear_timeout",
    "on_truncate",
    "checkpoint_interval",
    "checkpoint_missing",
    "backlog",
    "records",
    "rules",
    "observe",
    "await",
    "from",
    "timeout",
];

/// Fields that define a tail. An op that gives any of them is a
/// definition of its tail.
const DEFINING_FIELDS: &[&str] = &[
    "file",
    "order",
    "timestamp",
    "timezone",
    "start",
    "watch",
    "idle_interval",
    "busy_interval",
    "guard_interval",
    "chunk",
    "max_line",
    "appear_timeout",
    "on_truncate",
    "checkpoint_interval",
    "checkpoint_missing",
    "backlog",
    "records",
];

/// Where reading starts (§3.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    End,
    Beginning,
    Newest,
    Session,
    Checkpoint,
}

/// How the log's line stamps are found (§3.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimestampMode {
    Auto,
    Required,
    None,
    Stated(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnTruncate {
    Error,
    Restart,
}

/// What `start: checkpoint` does with no usable record (§3.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointMissing {
    Error,
    Start(Start),
}

/// A tail as defined.
#[derive(Debug, Clone, PartialEq)]
pub struct TailSpec {
    pub name: String,
    pub file: String,
    pub order: Order,
    pub timestamp: TimestampMode,
    pub zone: Zone,
    pub start: Start,
    pub watch: Watch,
    pub intervals: Intervals,
    pub chunk: usize,
    pub max_line: usize,
    pub appear_timeout: Duration,
    pub on_truncate: OnTruncate,
    pub checkpoint_interval: Duration,
    pub checkpoint_missing: CheckpointMissing,
    pub backlog: usize,
}

impl TailSpec {
    /// A tail on `file` with every other field at its default.
    pub fn with_defaults(name: &str, file: &str) -> Self {
        Self {
            name: name.to_string(),
            file: file.to_string(),
            order: Order::Ascending,
            timestamp: TimestampMode::Auto,
            zone: Zone::Local,
            start: Start::End,
            watch: Watch::Auto,
            intervals: Intervals {
                busy: Duration::from_millis(10),
                idle: Duration::from_millis(250),
                guard: Duration::from_secs(1),
            },
            chunk: 256 << 10,
            max_line: 64 << 10,
            appear_timeout: Duration::from_secs(30),
            on_truncate: OnTruncate::Error,
            checkpoint_interval: Duration::from_secs(5),
            checkpoint_missing: CheckpointMissing::Error,
            backlog: 1024,
        }
    }
}

/// Which matches an `await:` counts (§4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum From {
    Phase,
    Open,
}

/// What an op does each cycle.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// `observe:` the named rules, or every rule of the tail.
    Observe(Option<Vec<String>>),
    Await {
        rule: String,
        from: From,
        timeout: Duration,
    },
}

/// One op, read.
#[derive(Debug, Clone, PartialEq)]
pub struct OpSpec {
    /// The tail the op names.
    pub log: String,
    /// The tail's definition, when this op gives one.
    pub tail: Option<TailSpec>,
    /// The rules this op adds to the tail.
    pub rules: Vec<RuleSpec>,
    pub action: Action,
}

/// A name a field reads that nothing in scope binds. The op cannot be
/// read until it is bound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unresolved(pub String);

/// Why an op could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpecError {
    /// A field reads a name that is not in scope here. It may be in
    /// scope later (an iteration variable, at the phase).
    Unresolved {
        field: String,
        name: String,
    },
    Invalid(String),
}

impl SpecError {
    /// The message for a place where every name should be in scope.
    pub fn message(&self, op: &str) -> String {
        match self {
            Self::Unresolved { field, name } => format!(
                "op '{op}': `{field}:` reads '{{{name}}}', which is not a workload param or a name in scope; \
                 every logfile field is fixed when the workload loads and cannot vary by cycle"
            ),
            Self::Invalid(message) => format!("op '{op}': {message}"),
        }
    }
}

impl From {
    fn parse(text: &str) -> Result<Self, String> {
        match text {
            "phase" => Ok(Self::Phase),
            "open" => Ok(Self::Open),
            other => Err(format!("`from: {other}` is not `phase` or `open`")),
        }
    }
}

impl Start {
    fn parse(text: &str) -> Result<Self, String> {
        Ok(match text {
            "end" => Self::End,
            "beginning" => Self::Beginning,
            "newest" => Self::Newest,
            "session" => Self::Session,
            "checkpoint" => Self::Checkpoint,
            other => {
                return Err(format!(
                    "`start: {other}` is not one of end, beginning, newest, session, checkpoint"
                ));
            }
        })
    }
}

/// The final text of an op field: each `{name}` is replaced by what
/// `lookup` answers for it, and each `\{` and `\}` is written as the
/// brace alone, so a pattern's own braces are written escaped
/// (`\d\{8\}`). The text is divided as the core divides it
/// (`nmbrs_workload::op_text`).
///
/// The core refuses a brace group that is neither a name nor an
/// expression when the workload loads, so any other group here is
/// kept as written.
pub fn substitute(
    text: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<String, Unresolved> {
    use nmbrs_workload::op_text::Piece;

    let mut out = String::with_capacity(text.len());
    for piece in nmbrs_workload::op_text::pieces(text) {
        match piece {
            Piece::Brace(brace) => out.push(brace),
            Piece::Group { body, .. } if is_identifier(body) => {
                out.push_str(&lookup(body).ok_or_else(|| Unresolved(body.to_string()))?);
            }
            other => other.as_written(&mut out),
        }
    }
    Ok(out)
}

/// The op's fields, with names resolved as they are read.
struct Fields<'a> {
    op: &'a HashMap<String, Value>,
    lookup: &'a dyn Fn(&str) -> Option<String>,
}

impl Fields<'_> {
    /// A scalar field as text, with its names resolved.
    fn text(&self, field: &str) -> Result<Option<String>, SpecError> {
        let Some(value) = self.op.get(field) else {
            return Ok(None);
        };
        let raw = match value {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            other => {
                return Err(SpecError::Invalid(format!(
                    "`{field}:` must be a single value, and is {other}"
                )));
            }
        };
        self.resolve(field, &raw).map(Some)
    }

    fn resolve(&self, field: &str, raw: &str) -> Result<String, SpecError> {
        substitute(raw, self.lookup).map_err(|Unresolved(name)| SpecError::Unresolved {
            field: field.to_string(),
            name,
        })
    }

    fn parsed<T>(
        &self,
        field: &str,
        default: T,
        parse: impl Fn(&str) -> Result<T, String>,
    ) -> Result<T, SpecError> {
        match self.text(field)? {
            Some(text) => parse(&text).map_err(SpecError::Invalid),
            None => Ok(default),
        }
    }

    fn duration(&self, field: &str, default: Duration) -> Result<Duration, SpecError> {
        self.parsed(field, default, |t| parse_duration(field, t))
    }
}

/// Read one op. `lookup` gives the value of a name in scope.
pub fn read_op(
    op: &HashMap<String, Value>,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<OpSpec, SpecError> {
    let invalid = |m: String| SpecError::Invalid(m);
    if let Some(unknown) = op.keys().find(|k| !KNOWN_FIELDS.contains(&k.as_str())) {
        return Err(invalid(format!(
            "`{unknown}:` is not a field of the logfile adapter; its fields are {}",
            KNOWN_FIELDS.join(", ")
        )));
    }
    let fields = Fields { op, lookup };

    let file = tail::read_file(&fields)?;
    let log = match (fields.text("log")?, &file) {
        (Some(log), _) => log,
        (None, Some(file)) => file.clone(),
        (None, None) => {
            return Err(invalid(
                "names no tail; give `log:` to name one, or `file:` to define one".into(),
            ));
        }
    };

    let defining: Vec<&str> = DEFINING_FIELDS
        .iter()
        .copied()
        .filter(|f| op.contains_key(*f))
        .collect();
    let tail = match (&file, defining.first()) {
        (Some(file), _) => Some(tail::read_tail(&fields, &log, file)?),
        (None, Some(first)) => {
            return Err(invalid(format!(
                "`{first}:` belongs to the op that defines the tail with `file:`; this op names tail '{log}' without defining it"
            )));
        }
        (None, None) => None,
    };

    let rules = rules::read_rules(&fields)?;
    let action = read_action(&fields)?;
    Ok(OpSpec {
        log,
        tail,
        rules,
        action,
    })
}

fn read_action(fields: &Fields<'_>) -> Result<Action, SpecError> {
    let invalid = |m: &str| SpecError::Invalid(m.to_string());
    let observe = fields.op.get("observe");
    let awaited = fields.text("await")?;
    match (observe, awaited) {
        (Some(_), Some(_)) => Err(invalid(
            "holds both `observe:` and `await:`; an op does one of them each cycle",
        )),
        (None, None) => Err(invalid(
            "holds neither `observe:` nor `await:`, so it would do nothing each cycle",
        )),
        (Some(observe), None) => {
            for field in ["from", "timeout"] {
                if fields.op.contains_key(field) {
                    return Err(SpecError::Invalid(format!(
                        "`{field}:` belongs to an `await:` op"
                    )));
                }
            }
            match observe {
                Value::String(s) if s == "all" => Ok(Action::Observe(None)),
                Value::String(s) => Ok(Action::Observe(Some(vec![fields.resolve("observe", s)?]))),
                Value::Array(items) => items
                    .iter()
                    .map(|item| match item {
                        Value::String(s) => fields.resolve("observe", s),
                        other => Err(SpecError::Invalid(format!(
                            "`observe:` lists rule names, and holds {other}"
                        ))),
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .map(|names| Action::Observe(Some(names))),
                other => Err(SpecError::Invalid(format!(
                    "`observe:` must be `all` or a list of rule names, and is {other}"
                ))),
            }
        }
        (None, Some(rule)) => {
            let Some(timeout) = fields.text("timeout")? else {
                return Err(invalid(
                    "`await:` needs a `timeout:`; without one a run whose log never shows the line would hang",
                ));
            };
            Ok(Action::Await {
                rule,
                from: fields.parsed("from", From::Phase, From::parse)?,
                timeout: parse_duration("timeout", &timeout).map_err(SpecError::Invalid)?,
            })
        }
    }
}

mod rules;
mod tail;

#[cfg(test)]
mod tests;
