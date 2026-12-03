// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The session's tails (SRD-117 §3.1, §3.9, §9.1).
//!
//! A tail is named by `log:` and shared by every op that names it. Ops
//! are *declared* here twice over: once before the run, by the pre-map
//! walk, for every op whose fields can be read from the workload's
//! params alone, and again when each phase maps its ops. A declaration
//! adds the op's definition and rules to its tail; the second one of
//! an op finds everything already there.
//!
//! A tail starts when the pre-map walk ends, so it sees the log
//! through phases that do not use it. A tail the walk could not read,
//! because its fields use a name only a phase binds, starts at its
//! first use. Either way its rules are fixed from then on (axiom LF6):
//! an op that would add to a running tail is refused.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use nmbrs_runtime::adapter::AdapterPositions;
use nmbrs_runtime::observer::LogLevel;

use crate::checkpoint::{Position, SessionLog, Store};
use crate::rule::RuleSpec;
use crate::spec::{Action, OpSpec, TailSpec};
use crate::tail::{Tail, TailStart};
use crate::timestamp::now_ns;

/// The adapter's name, as positions in the session log are filed.
pub const ADAPTER: &str = "logfile";

/// One tail as declared so far.
#[derive(Default)]
struct Entry {
    /// The ops that name the tail, in the order they were declared.
    named_by: Vec<String>,
    /// The definition, and the op that gave it.
    spec: Option<(TailSpec, String)>,
    /// Each rule, and the op that gave it.
    rules: Vec<(RuleSpec, String)>,
    awaited: Vec<String>,
    /// Rules ops refer to, and the op that does, to check once the
    /// tail's rules are all known.
    references: Vec<(String, String)>,
    /// The running tail, or why it could not be started.
    tail: Option<Result<Arc<Tail>, String>>,
}

struct Inner {
    tails: HashMap<String, Entry>,
    state_dir: Option<PathBuf>,
    positions: Option<Arc<dyn AdapterPositions>>,
    /// No tail is started: the run executes no op.
    dry_run: bool,
    session_start: i64,
    /// Some op could not be read before the run. A tail no op has
    /// defined by the walk's end may yet be defined by that op.
    deferred: bool,
}

/// The session's tails.
pub struct TailRegistry {
    inner: Mutex<Inner>,
}

impl Default for TailRegistry {
    fn default() -> Self {
        Self {
            inner: Mutex::new(Inner {
                tails: HashMap::new(),
                state_dir: None,
                positions: None,
                dry_run: false,
                session_start: now_ns(),
                deferred: false,
            }),
        }
    }
}

impl nmbrs_runtime::resource_pool::PoolExtension for TailRegistry {
    /// Stop every tail. Each takes a last look at its log and records
    /// its position before its reader ends.
    fn close(&self) {
        let tails: Vec<Arc<Tail>> = self
            .lock()
            .tails
            .values()
            .filter_map(|entry| entry.tail.as_ref()?.as_ref().ok().cloned())
            .collect();
        for tail in tails {
            tail.close();
        }
    }

    fn as_any(self: Arc<Self>) -> Arc<dyn std::any::Any + Send + Sync> {
        self
    }
}

/// The session's checkpoint log, as the checkpoint store sees it.
struct SessionPositions(Arc<dyn AdapterPositions>);

impl SessionLog for SessionPositions {
    fn record(&self, position: &Position) {
        if let Ok(value) = serde_json::to_value(position) {
            self.0.record(ADAPTER, &position.key, value);
        }
    }

    fn resumed(&self, key: &str) -> Option<Position> {
        serde_json::from_value(self.0.resumed(ADAPTER, key)?).ok()
    }
}

impl TailRegistry {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Tell the registry about the session it serves.
    pub fn configure(
        &self,
        state_dir: Option<PathBuf>,
        positions: Option<Arc<dyn AdapterPositions>>,
        dry_run: bool,
    ) {
        let mut inner = self.lock();
        inner.state_dir = state_dir;
        inner.positions = positions;
        inner.dry_run = dry_run;
    }

    /// Note that an op could not be read before the run.
    pub fn defer(&self) {
        self.lock().deferred = true;
    }

    /// Add an op's definition, rules and references to its tail.
    pub fn declare(&self, op: &str, spec: &OpSpec) -> Result<(), String> {
        let mut inner = self.lock();
        let entry = inner.tails.entry(spec.log.clone()).or_default();
        let log = &spec.log;
        let running = matches!(entry.tail, Some(Ok(_)));
        if !entry.named_by.iter().any(|named| named == op) {
            entry.named_by.push(op.to_string());
        }

        if let Some(definition) = &spec.tail {
            match &entry.spec {
                Some((existing, by)) if existing != definition => {
                    return Err(format!(
                        "op '{op}' and op '{by}' both define tail '{log}', and differently; a tail is defined once, and other ops name it with `log: {log}`"
                    ));
                }
                Some(_) => {}
                None => entry.spec = Some((definition.clone(), op.to_string())),
            }
        }
        for rule in &spec.rules {
            match entry
                .rules
                .iter()
                .find(|(known, _)| known.name == rule.name)
            {
                Some((known, by)) if known != rule => {
                    return Err(format!(
                        "op '{op}' and op '{by}' both give tail '{log}' a rule '{}', and differently",
                        rule.name
                    ));
                }
                Some(_) => {}
                None if running => {
                    return Err(format!(
                        "op '{op}' adds the rule '{}' to tail '{log}', which is already following its log; a tail's rules are fixed when it starts. Give the rule where the tail is defined, or on an op whose fields do not depend on an iteration variable, so it is gathered before the run",
                        rule.name
                    ));
                }
                None => entry.rules.push((rule.clone(), op.to_string())),
            }
        }
        let references: Vec<&String> = match &spec.action {
            Action::Observe(Some(names)) => names.iter().collect(),
            Action::Observe(None) => Vec::new(),
            Action::Await { rule, .. } => {
                if !entry.awaited.contains(rule) {
                    if running {
                        return Err(format!(
                            "op '{op}' awaits the rule '{rule}' of tail '{log}', which is already following its log and keeps no matches of that rule for it; give the op where it is gathered before the run"
                        ));
                    }
                    entry.awaited.push(rule.clone());
                }
                vec![rule]
            }
        };
        for name in references {
            let reference = (name.clone(), op.to_string());
            if !entry.references.contains(&reference) {
                entry.references.push(reference);
            }
        }
        Ok(())
    }

    /// Start every tail declared so far. Called when the pre-map walk
    /// ends. A tail no op defined is an error unless some op was
    /// deferred and may define it yet.
    pub fn start_declared(&self) -> Result<(), String> {
        let mut inner = self.lock();
        let (dry_run, deferred) = (inner.dry_run, inner.deferred);
        let logs: Vec<String> = inner.tails.keys().cloned().collect();
        for log in logs {
            let entry = &inner.tails[&log];
            if entry.spec.is_none() {
                if deferred {
                    continue;
                }
                return Err(undefined(&log, entry));
            }
            check_references(&log, entry)?;
            if !dry_run {
                Self::start(&mut inner, &log)?;
            }
        }
        Ok(())
    }

    /// The running tail named `log`, starting it if this is its first
    /// use.
    pub fn tail(&self, log: &str) -> Result<Arc<Tail>, String> {
        let mut inner = self.lock();
        let Some(entry) = inner.tails.get(log) else {
            return Err(format!("no op defines tail '{log}'"));
        };
        if let Some(started) = &entry.tail {
            return started.clone();
        }
        if entry.spec.is_none() {
            return Err(undefined(log, entry));
        }
        check_references(log, entry)?;
        if inner.dry_run {
            return Err(format!("tail '{log}' is not followed in a dry run"));
        }
        Self::start(&mut inner, log)
    }

    /// The running tail named `log`, when it is already running.
    pub fn running(&self, log: &str) -> Option<Arc<Tail>> {
        self.lock()
            .tails
            .get(log)?
            .tail
            .as_ref()?
            .as_ref()
            .ok()
            .cloned()
    }

    fn start(inner: &mut Inner, log: &str) -> Result<Arc<Tail>, String> {
        let store = Store::new(
            inner.state_dir.clone(),
            inner
                .positions
                .clone()
                .map(|p| Arc::new(SessionPositions(p)) as Arc<dyn SessionLog>),
        );
        let session_start = inner.session_start;
        let entry = inner
            .tails
            .get_mut(log)
            .expect("the caller found the entry");
        let (spec, _) = entry
            .spec
            .clone()
            .expect("the caller checked the definition");
        let started = Tail::start(TailStart {
            spec,
            rules: entry.rules.iter().map(|(rule, _)| rule.clone()).collect(),
            awaited: entry.awaited.clone(),
            store,
            session_start,
            source: None,
        });
        if let Ok(tail) = &started {
            crate::metrics::attach(tail);
            if !tail.every_line_rules.is_empty() {
                nmbrs_runtime::diag!(
                    LogLevel::Warn,
                    "logfile '{log}': the rule(s) {} offer no literal text to search for, so every line of the log is split out and tried against them; a `contains:` or `pattern:` rule, or a regex that begins with fixed text, avoids that",
                    tail.every_line_rules.join(", ")
                );
            }
        }
        entry.tail = Some(started.clone());
        started
    }
}

fn undefined(log: &str, entry: &Entry) -> String {
    match entry.named_by.first() {
        Some(op) => {
            format!("op '{op}' names tail '{log}', and no op defines it; one op gives it `file:`")
        }
        None => format!("no op defines tail '{log}'; one op gives it `file:`"),
    }
}

/// Refuse a reference to a rule the tail does not have.
fn check_references(log: &str, entry: &Entry) -> Result<(), String> {
    for (rule, op) in &entry.references {
        if !entry.rules.iter().any(|(known, _)| known.name == *rule) {
            let known: Vec<&str> = entry.rules.iter().map(|(r, _)| r.name.as_str()).collect();
            return Err(format!(
                "op '{op}' names the rule '{rule}', which tail '{log}' does not have; its rules are: {}",
                if known.is_empty() {
                    "(none)".to_string()
                } else {
                    known.join(", ")
                }
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::read_op;
    use serde_json::{Value, json};

    fn spec(value: Value) -> OpSpec {
        let op: HashMap<String, Value> = value.as_object().unwrap().clone().into_iter().collect();
        read_op(&op, &|_| None).expect("the op reads")
    }

    fn defining() -> OpSpec {
        spec(json!({
            "log": "server",
            "file": "/nonexistent-nmbrs-dir/app.log",
            "rules": { "ready": { "contains": "ready" } },
            "observe": ["ready"],
        }))
    }

    #[test]
    fn declaring_an_op_twice_changes_nothing() {
        let registry = TailRegistry::default();
        registry.declare("a", &defining()).unwrap();
        registry.declare("a", &defining()).unwrap();
        let inner = registry.lock();
        assert_eq!(inner.tails["server"].rules.len(), 1);
    }

    #[test]
    fn two_definitions_or_two_rules_that_differ_are_refused() {
        let registry = TailRegistry::default();
        registry.declare("a", &defining()).unwrap();
        let other_file = spec(json!({
            "log": "server", "file": "/elsewhere/app.log", "observe": "all",
        }));
        let err = registry.declare("b", &other_file).unwrap_err();
        assert!(
            err.contains("op 'b' and op 'a' both define tail 'server'"),
            "{err}"
        );
        let other_rule = spec(json!({
            "log": "server", "rules": { "ready": { "contains": "READY" } }, "observe": "all",
        }));
        let err = registry.declare("c", &other_rule).unwrap_err();
        assert!(err.contains("a rule 'ready', and differently"), "{err}");
    }

    #[test]
    fn rules_from_several_ops_are_one_set() {
        let registry = TailRegistry::default();
        registry.declare("a", &defining()).unwrap();
        let more = spec(json!({
            "log": "server", "rules": { "fault": { "contains": "ERROR" } },
            "await": "fault", "timeout": "1s",
        }));
        registry.declare("b", &more).unwrap();
        let inner = registry.lock();
        let entry = &inner.tails["server"];
        assert_eq!(entry.rules.len(), 2);
        assert_eq!(entry.awaited, vec!["fault".to_string()]);
    }

    #[test]
    fn a_tail_no_op_defines_is_refused_when_every_op_was_read() {
        let registry = TailRegistry::default();
        registry
            .declare("look", &spec(json!({ "log": "server", "observe": "all" })))
            .unwrap();
        registry
            .declare("named", &spec(json!({ "log": "other", "observe": ["x"] })))
            .unwrap();
        let err = registry.start_declared().unwrap_err();
        assert!(err.contains("no op defines"), "{err}");

        let deferred = TailRegistry::default();
        deferred
            .declare("look", &spec(json!({ "log": "server", "observe": "all" })))
            .unwrap();
        deferred.defer();
        deferred
            .start_declared()
            .expect("an unread op may define it yet");
    }

    #[test]
    fn a_reference_to_a_rule_the_tail_lacks_is_refused() {
        let registry = TailRegistry::default();
        registry.declare("a", &defining()).unwrap();
        registry
            .declare(
                "b",
                &spec(json!({ "log": "server", "observe": ["flushed"] })),
            )
            .unwrap();
        let err = registry.start_declared().unwrap_err();
        assert!(err.contains("op 'b' names the rule 'flushed'"), "{err}");
        assert!(err.contains("its rules are: ready"), "{err}");
    }

    #[test]
    fn a_dry_run_checks_everything_and_starts_nothing() {
        let registry = TailRegistry::default();
        registry.configure(None, None, true);
        registry.declare("a", &defining()).unwrap();
        registry.start_declared().unwrap();
        assert!(registry.running("server").is_none());
        let err = registry.tail("server").err().unwrap();
        assert!(err.contains("not followed in a dry run"), "{err}");
    }

    #[test]
    fn a_running_tail_takes_no_new_rule_and_no_new_awaiter() {
        let registry = TailRegistry::default();
        registry.declare("a", &defining()).unwrap();
        registry.start_declared().unwrap();
        assert!(registry.running("server").is_some());
        // An op that repeats what is known is still fine.
        registry.declare("a", &defining()).unwrap();
        let late_rule = spec(json!({
            "log": "server", "rules": { "late": { "contains": "x" } }, "observe": "all",
        }));
        let err = registry.declare("b", &late_rule).unwrap_err();
        assert!(err.contains("already following its log"), "{err}");
        let late_await = spec(json!({ "log": "server", "await": "ready", "timeout": "1s" }));
        let err = registry.declare("c", &late_await).unwrap_err();
        assert!(err.contains("keeps no matches of that rule"), "{err}");
    }
}
