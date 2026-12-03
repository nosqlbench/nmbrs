// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Reading the fields that define a tail (SRD-117 §3).

use serde_json::Value;

use super::{CheckpointMissing, Fields, OnTruncate, SpecError, Start, TailSpec, TimestampMode};
use crate::change::{Intervals, Watch};
use crate::fileset::Order;
use crate::timestamp::Zone;
use crate::units::parse_size;

/// Read `file:`, in either of its forms.
///
/// As text it is a path whose last component is the name pattern. Text
/// in an op field is a template, in which the core reads every brace
/// group as a bind point, so a name pattern with a brace quantifier
/// (`\d{8}`) cannot be written that way. The mapping form
/// `{ dir: <path>, name: <pattern> }` is not a template: only a
/// `{name}` that is an identifier is replaced in it, and other braces
/// are the pattern's own.
pub(super) fn read_file(fields: &Fields<'_>) -> Result<Option<String>, SpecError> {
    let Some(Value::Object(parts)) = fields.op.get("file") else {
        return fields.text("file");
    };
    if let Some(unknown) = parts
        .keys()
        .find(|k| !["dir", "name"].contains(&k.as_str()))
    {
        return Err(SpecError::Invalid(format!(
            "`file.{unknown}:` is not a part of `file:`; its parts are dir and name"
        )));
    }
    let part = |key: &str| -> Result<Option<String>, SpecError> {
        match parts.get(key) {
            None => Ok(None),
            Some(Value::String(text)) => fields.resolve(&format!("file.{key}"), text).map(Some),
            Some(other) => Err(SpecError::Invalid(format!(
                "`file.{key}:` must be text, and is {other}"
            ))),
        }
    };
    let Some(name) = part("name")? else {
        return Err(SpecError::Invalid(
            "`file:` as a mapping needs `name:`, the pattern for the file name".into(),
        ));
    };
    if name.contains('/') {
        return Err(SpecError::Invalid(format!(
            "`file.name: {name}` holds a `/`; the directory goes in `file.dir:`"
        )));
    }
    let dir = part("dir")?.unwrap_or_else(|| ".".to_string());
    Ok(Some(format!("{}/{name}", dir.trim_end_matches('/'))))
}

pub(super) fn read_tail(fields: &Fields<'_>, log: &str, file: &str) -> Result<TailSpec, SpecError> {
    let timestamp = match fields.text("timestamp")?.as_deref() {
        None | Some("auto") => TimestampMode::Auto,
        Some("required") => TimestampMode::Required,
        Some("none") => TimestampMode::None,
        Some(format) if format.contains('%') => TimestampMode::Stated(format.to_string()),
        Some(other) => {
            return Err(SpecError::Invalid(format!(
                "`timestamp: {other}` is not auto, required, none, or a format such as `%Y-%m-%d %H:%M:%S`"
            )));
        }
    };
    let checkpoint_missing = match fields.text("checkpoint_missing")?.as_deref() {
        None | Some("error") => CheckpointMissing::Error,
        Some("checkpoint") => {
            return Err(SpecError::Invalid(
                "`checkpoint_missing: checkpoint` would fall back to what is missing".into(),
            ));
        }
        Some(other) => CheckpointMissing::Start(Start::parse(other).map_err(|_| {
            SpecError::Invalid(format!(
                "`checkpoint_missing: {other}` is not one of error, beginning, newest, session, end"
            ))
        })?),
    };
    if let Some(records) = fields.text("records")?
        && records != "line"
    {
        return Err(SpecError::Invalid(format!(
            "`records: {records}` is not available; `line` is the only value this version accepts"
        )));
    }
    let defaults = TailSpec::with_defaults(log, file);
    let spec = TailSpec {
        order: fields.parsed("order", defaults.order, Order::parse)?,
        timestamp,
        zone: fields.parsed("timezone", defaults.zone, Zone::parse)?,
        start: fields.parsed("start", defaults.start, Start::parse)?,
        watch: fields.parsed("watch", defaults.watch, Watch::parse)?,
        intervals: Intervals {
            busy: fields.duration("busy_interval", defaults.intervals.busy)?,
            idle: fields.duration("idle_interval", defaults.intervals.idle)?,
            guard: fields.duration("guard_interval", defaults.intervals.guard)?,
        },
        chunk: fields.parsed("chunk", defaults.chunk, |t| parse_size("chunk", t))?,
        max_line: fields.parsed("max_line", defaults.max_line, |t| parse_size("max_line", t))?,
        appear_timeout: fields.duration("appear_timeout", defaults.appear_timeout)?,
        on_truncate: fields.parsed("on_truncate", defaults.on_truncate, |t| match t {
            "error" => Ok(OnTruncate::Error),
            "restart" => Ok(OnTruncate::Restart),
            other => Err(format!(
                "`on_truncate: {other}` is not `error` or `restart`"
            )),
        })?,
        checkpoint_interval: fields
            .duration("checkpoint_interval", defaults.checkpoint_interval)?,
        checkpoint_missing,
        backlog: fields.parsed("backlog", defaults.backlog, |t| {
            t.parse()
                .map_err(|_| format!("`backlog: {t}` is not a whole number"))
        })?,
        ..defaults
    };
    if spec.chunk == 0 || spec.max_line == 0 || spec.backlog == 0 {
        return Err(SpecError::Invalid(
            "`chunk`, `max_line` and `backlog` must each be at least 1".into(),
        ));
    }
    Ok(spec)
}
