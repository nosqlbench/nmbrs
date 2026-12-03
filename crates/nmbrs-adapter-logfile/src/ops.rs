// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The adapter and its two ops (SRD-117 §4).
//!
//! `observe:` returns at once with what the rules have found so far.
//! `await:` completes when a rule has a match the op has not consumed,
//! and returns that match. Neither reads the log: they read what the
//! tail's reader has published, or wait on its notification, so no
//! fiber polls and no worker blocks (axiom LF3).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use nmbrs_runtime::adapter::{
    AdapterError, DriverAdapter, ExecutionError, JsonBody, Kernel, KernelLookup, Lookup,
    OpDispenser, OpResult, StatusMetric, StatusRender,
};
use nmbrs_workload::model::ParsedOp;
use serde_json::{Map, Value};

use crate::registry::TailRegistry;
use crate::spec::{Action, From, KNOWN_FIELDS, OpSpec, SpecError, read_op};
use crate::state::{MatchRecord, Overrun, RuleState, TailState};
use crate::tail::Tail;

/// The logfile adapter. One per session; its tails live in the
/// session's [`TailRegistry`].
pub struct LogfileAdapter {
    registry: Arc<TailRegistry>,
    /// The session's params, for a name the phase kernel does not carry.
    params: HashMap<String, String>,
}

impl LogfileAdapter {
    pub fn new(registry: Arc<TailRegistry>, params: HashMap<String, String>) -> Self {
        Self { registry, params }
    }
}

impl DriverAdapter for LogfileAdapter {
    fn name(&self) -> &str {
        "logfile"
    }

    fn map_op<'a>(
        &'a self,
        template: &'a ParsedOp,
        parent: Arc<dyn Kernel>,
    ) -> nmbrs_runtime::adapter::MapOpFuture<'a> {
        Box::pin(async move {
            let lookup = |name: &str| {
                KernelLookup::new(&*parent)
                    .lookup(name)
                    .map(|value| value.to_display_string())
                    .or_else(|| self.params.get(name).cloned())
            };
            let spec = read_op(&template.op, &lookup).map_err(|e| e.message(&template.name))?;
            self.registry.declare(&template.name, &spec)?;
            // A tail that is already running is bound now, so an
            // `await:` counts from this phase's start. One that starts
            // at its first use is bound then.
            let bound = OnceLock::new();
            if let Some(tail) = self.registry.running(&spec.log) {
                let _ = bound.set(Bound::new(&template.name, &spec, tail));
            }
            Ok(Box::new(LogfileDispenser {
                op: template.name.clone(),
                registry: self.registry.clone(),
                spec,
                bound,
                kernel: parent,
            }) as Box<dyn OpDispenser>)
        })
    }

    fn known_op_fields(&self) -> Option<&'static [&'static str]> {
        Some(KNOWN_FIELDS)
    }

    fn default_status_metrics(&self) -> Vec<StatusMetric> {
        vec![
            StatusMetric {
                metric_name: "logfile_matches_total".into(),
                display: "matches".into(),
                render: StatusRender::Count,
            },
            StatusMetric {
                metric_name: "logfile_lag_bytes".into(),
                display: "lag".into(),
                render: StatusRender::Count,
            },
        ]
    }
}

/// An op joined to its running tail.
struct Bound {
    tail: Arc<Tail>,
    /// The rules an `observe:` reports, by index.
    observed: Vec<usize>,
    /// The rule an `await:` waits on, by index.
    awaited: usize,
    /// The ordinal of the next match an `await:` consumes. Shared by
    /// the op's fibers, so each match goes to one of them.
    cursor: AtomicU64,
}

impl Bound {
    fn new(op: &str, spec: &OpSpec, tail: Arc<Tail>) -> Result<Self, String> {
        let state = &tail.state;
        let index = |rule: &String| {
            state.rule_index(rule).ok_or_else(|| {
                format!(
                    "op '{op}' names the rule '{rule}', which tail '{}' does not have",
                    spec.log
                )
            })
        };
        let mut bound = Self {
            observed: Vec::new(),
            awaited: 0,
            cursor: AtomicU64::new(1),
            tail: tail.clone(),
        };
        match &spec.action {
            Action::Observe(None) => bound.observed = (0..state.rules.len()).collect(),
            Action::Observe(Some(names)) => {
                bound.observed = names.iter().map(index).collect::<Result<_, _>>()?;
            }
            Action::Await { rule, from, .. } => {
                bound.awaited = index(rule)?;
                let ring = state.rules[bound.awaited].ring.as_ref().ok_or_else(|| {
                    format!(
                        "op '{op}' awaits the rule '{rule}', and tail '{}' keeps no matches of it",
                        spec.log
                    )
                })?;
                if *from == From::Phase {
                    bound.cursor = AtomicU64::new(ring.published() + 1);
                }
            }
        }
        Ok(bound)
    }
}

/// One logfile op.
pub struct LogfileDispenser {
    op: String,
    registry: Arc<TailRegistry>,
    spec: OpSpec,
    bound: OnceLock<Result<Bound, String>>,
    /// The op-template kernel the op was mapped against.
    kernel: Arc<dyn Kernel>,
}

fn adapter_error(name: &str, message: String) -> ExecutionError {
    ExecutionError::Adapter(AdapterError {
        error_name: name.to_string(),
        message,
        retryable: false,
    })
}

fn op_error(name: &str, message: String) -> ExecutionError {
    ExecutionError::Op(AdapterError {
        error_name: name.to_string(),
        message,
        retryable: false,
    })
}

impl LogfileDispenser {
    /// The op's tail, started on first use if it is not running yet.
    fn bound(&self) -> Result<&Bound, ExecutionError> {
        self.bound
            .get_or_init(|| {
                let tail = self.registry.tail(&self.spec.log)?;
                Bound::new(&self.op, &self.spec, tail)
            })
            .as_ref()
            .map_err(|e| adapter_error("logfile_unreadable", e.clone()))
    }

    /// Fail with the tail's fault, when it has stopped following.
    fn check(state: &TailState) -> Result<(), ExecutionError> {
        match state.fault() {
            Some(fault) => Err(adapter_error(fault.name, fault.message.clone())),
            None => Ok(()),
        }
    }

    fn observe(&self, bound: &Bound) -> Result<OpResult, ExecutionError> {
        let state = &bound.tail.state;
        Self::check(state)?;
        let mut body = Map::new();
        for &index in &bound.observed {
            let rule = &state.rules[index];
            let published = rule.published();
            body.insert(format!("{}_count", rule.name), published.count.into());
            if let Some(latest) = &published.latest {
                insert_match(&mut body, rule, latest, false);
            }
        }
        body.insert("lines".into(), state.lines.load(Ordering::Relaxed).into());
        body.insert("bytes".into(), state.bytes.load(Ordering::Relaxed).into());
        Ok(OpResult {
            body: Some(Box::new(JsonBody(Value::Object(body)))),
            skipped: false,
        })
    }

    async fn await_match(
        &self,
        bound: &Bound,
        timeout: Duration,
    ) -> Result<OpResult, ExecutionError> {
        let state = &bound.tail.state;
        let rule = &state.rules[bound.awaited];
        let ring = rule.ring.as_ref().expect("checked when the op was bound");
        let started = Instant::now();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            Self::check(state)?;
            // Registered before the ring is read, so a match that
            // arrives between the read and the wait still wakes this.
            let arrived = ring.arrived.notified();
            tokio::pin!(arrived);
            arrived.as_mut().enable();
            match ring.take(&bound.cursor) {
                Ok(Some(record)) => {
                    rule.await_wait.record(started.elapsed().as_nanos() as u64);
                    let mut body = Map::new();
                    insert_match(&mut body, rule, &record, true);
                    return Ok(OpResult {
                        body: Some(Box::new(JsonBody(Value::Object(body)))),
                        skipped: false,
                    });
                }
                Err(Overrun { dropped }) => {
                    rule.dropped.fetch_add(dropped, Ordering::Relaxed);
                    return Err(op_error(
                        "logfile_backlog_overrun",
                        format!(
                            "op '{}': {dropped} match(es) of '{}' were dropped before they could be consumed; the tail keeps {} unconsumed matches of an awaited rule (`backlog:`)",
                            self.op, rule.name, bound.tail.spec.backlog
                        ),
                    ));
                }
                Ok(None) => {}
            }
            if tokio::time::timeout_at(deadline, arrived).await.is_err() {
                return Err(op_error(
                    "logfile_await_timeout",
                    format!(
                        "op '{}': no match of '{}' on tail '{}' within {timeout:?}",
                        self.op, rule.name, state.name
                    ),
                ));
            }
        }
    }
}

/// Add a match's members to a result body: `<rule>_at`,
/// `<rule>_seen_at`, each field, the line when kept, and for an
/// `await:` the match's ordinal.
fn insert_match(body: &mut Map<String, Value>, rule: &RuleState, record: &MatchRecord, seq: bool) {
    let name = &rule.name;
    if seq {
        body.insert(format!("{name}_seq"), record.seq.into());
    }
    if let Some(at) = record.at {
        body.insert(format!("{name}_at"), at.into());
    }
    body.insert(format!("{name}_seen_at"), record.seen_at.into());
    for ((field, _), value) in rule.fields.iter().zip(&record.vals) {
        body.insert(format!("{name}_{field}"), value.to_json());
    }
    if let Some(line) = &record.line {
        body.insert(format!("{name}_line"), line.clone().into());
    }
}

impl OpDispenser for LogfileDispenser {
    fn canonical_kernel(&self) -> Option<&Arc<dyn Kernel>> {
        Some(&self.kernel)
    }

    fn execute<'a>(
        &'a self,
        _cycle: u64,
        _ctx: &'a nmbrs_runtime::adapter::ExecCtx<'a>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<OpResult, ExecutionError>> + Send + 'a>,
    > {
        Box::pin(async move {
            let bound = self.bound()?;
            match &self.spec.action {
                Action::Observe(_) => self.observe(bound),
                Action::Await { timeout, .. } => self.await_match(bound, *timeout).await,
            }
        })
    }

    fn describe(&self) -> Option<String> {
        Some(match &self.spec.action {
            Action::Observe(None) => format!("observe all rules of '{}'", self.spec.log),
            Action::Observe(Some(rules)) => {
                format!("observe {} of '{}'", rules.join(", "), self.spec.log)
            }
            Action::Await { rule, timeout, .. } => {
                format!(
                    "await '{rule}' of '{}' (timeout {timeout:?})",
                    self.spec.log
                )
            }
        })
    }
}

/// Read an op for the pre-map walk, where only params are in scope.
/// `Ok(None)` for an op that reads a name a phase will bind later.
pub fn read_for_pre_map(
    op: &ParsedOp,
    params: &HashMap<String, String>,
) -> Result<Option<OpSpec>, String> {
    match read_op(&op.op, &|name| params.get(name).cloned()) {
        Ok(spec) => Ok(Some(spec)),
        Err(SpecError::Unresolved { .. }) => Ok(None),
        Err(invalid) => Err(invalid.message(&op.name)),
    }
}
