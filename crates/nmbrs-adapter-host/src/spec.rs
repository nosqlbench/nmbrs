// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A host op's fields (SRD-118 §6.1, §6.6).

use std::collections::HashMap;
use std::path::PathBuf;

use nmbrs_host::category::{CATEGORY_NAMES, Categories, unavailable};
use nmbrs_host::cgroup::CgroupTarget;
use nmbrs_host::process::ProcTarget;
use serde_json::Value;

/// The fields of a `dir:` measurement besides `dir` itself.
const DIR_FIELDS: &[&str] = &["label", "missing", "unreadable"];

/// The fields of a `read:` measurement besides `read` itself.
const READ_FIELDS: &[&str] = &["procs", "cgroups"];

/// Every op field the adapter knows (SRD-30 AD1).
pub const KNOWN_FIELDS: &[&str] = &[
    "dir",
    "label",
    "missing",
    "unreadable",
    "read",
    "procs",
    "cgroups",
];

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

/// A `dir:` op: the disk space a directory takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirSpec {
    /// The directory to measure.
    pub dir: PathBuf,
    /// The `dir` label of the op's series.
    pub label: String,
    pub missing: Missing,
    pub unreadable: Unreadable,
}

/// A `read:` op: the sampler's categories, read once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadSpec {
    pub cats: Categories,
    /// The processes to read besides nmbrs itself.
    pub procs: Vec<ProcTarget>,
    /// The control groups to read.
    pub cgroups: Vec<CgroupTarget>,
}

impl ReadSpec {
    /// Refuse the op when this host cannot supply a category it names,
    /// with the host's reason.
    pub fn check_host(&self) -> Result<(), String> {
        for name in self.cats.list() {
            if let Some(reason) = unavailable(name) {
                return Err(format!("`read:` names {name}, but {reason}"));
            }
        }
        Ok(())
    }
}

/// One host op, read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpSpec {
    Dir(DirSpec),
    Read(ReadSpec),
}

/// Read an op's fields. `op_name` is the op's own name, which is a
/// directory measurement's label unless `label:` gives another.
/// `lookup` answers for a `{name}` in a field.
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
    let (measurement, others) = match (op.contains_key("dir"), op.contains_key("read")) {
        (true, false) => ("dir", READ_FIELDS),
        (false, true) => ("read", DIR_FIELDS),
        (true, true) => {
            return Err(
                "holds both `dir:` and `read:`; an op takes one measurement, so write two ops"
                    .to_string(),
            );
        }
        (false, false) => {
            return Err(
                "holds neither `dir:`, the directory to measure, nor `read:`, the \
                 categories to read"
                    .to_string(),
            );
        }
    };
    if let Some(stray) = others.iter().find(|f| op.contains_key(**f)) {
        let belongs = if measurement == "dir" { "read" } else { "dir" };
        return Err(format!(
            "`{stray}:` belongs to a `{belongs}:` measurement, and this op has `{measurement}:`"
        ));
    }
    let text = |field: &str| -> Result<Option<String>, String> {
        match op.get(field) {
            None => Ok(None),
            Some(Value::String(raw)) => resolve(field, raw, lookup).map(Some),
            Some(other) => Err(format!("`{field}:` must be text, and is {other}")),
        }
    };
    if measurement == "read" {
        return read_spec(op, &text).map(OpSpec::Read);
    }
    let dir = text("dir")?.unwrap_or_default();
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
    Ok(OpSpec::Dir(DirSpec {
        dir: PathBuf::from(dir),
        label,
        missing,
        unreadable,
    }))
}

/// The fields of a `read:` op. `text` reads a text field.
fn read_spec(
    op: &HashMap<String, Value>,
    text: &dyn Fn(&str) -> Result<Option<String>, String>,
) -> Result<ReadSpec, String> {
    // A list of names, or one text of names separated by commas.
    let names: Vec<String> = match op.get("read") {
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::String(name) => Ok(name.trim().to_string()),
                other => Err(format!("`read:` lists category names, and holds {other}")),
            })
            .collect::<Result<_, _>>()?,
        _ => text("read")?
            .unwrap_or_default()
            .split(',')
            .map(|name| name.trim().to_string())
            .collect(),
    };
    let mut cats = Categories::default();
    for name in names.iter().filter(|name| !name.is_empty()) {
        cats.add(name).map_err(|name| {
            format!(
                "`read:` names '{name}', which is not a category; an op names each \
                 category it reads, from {}",
                CATEGORY_NAMES.join(", ")
            )
        })?;
    }
    if !cats.any() {
        return Err(format!(
            "`read:` names no category; the categories are {}",
            CATEGORY_NAMES.join(", ")
        ));
    }
    let procs = match text("procs")? {
        None => Vec::new(),
        Some(value) => {
            nmbrs_host::process::parse_procs(&value).map_err(|e| format!("`procs:` {e}"))?
        }
    };
    if !procs.is_empty() && !cats.proc {
        return Err("`procs:` names processes, and `read:` does not name `proc`".to_string());
    }
    let cgroups = match text("cgroups")? {
        None => Vec::new(),
        Some(value) => {
            nmbrs_host::cgroup::parse_cgroups(&value).map_err(|e| format!("`cgroups:` {e}"))?
        }
    };
    if !cgroups.is_empty() && !cats.cgroup {
        return Err(
            "`cgroups:` names control groups, and `read:` does not name `cgroup`".to_string(),
        );
    }
    if cats.cgroup && cgroups.is_empty() {
        return Err(
            "`read:` names `cgroup`, and no control group is named; write \
             `cgroups: <name>:<path>`"
                .to_string(),
        );
    }
    Ok(ReadSpec {
        cats,
        procs,
        cgroups,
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
mod tests;
