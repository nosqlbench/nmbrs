// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Shared by the tail's behaviour tests: a directory of log files a
//! test writes, a tail started on it, and waits on what the tail has
//! published.

#![allow(dead_code)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use nmbrs_adapter_logfile::change::{ChangeSource, Watch};
use nmbrs_adapter_logfile::checkpoint::Store;
use nmbrs_adapter_logfile::pattern::Val;
use nmbrs_adapter_logfile::rule::{RuleForm, RuleSpec};
use nmbrs_adapter_logfile::spec::TailSpec;
use nmbrs_adapter_logfile::state::TailState;
use nmbrs_adapter_logfile::tail::{Tail, TailStart};
use nmbrs_adapter_logfile::timestamp::now_ns;

/// How long a test waits for the tail before failing.
pub const PATIENCE: Duration = Duration::from_secs(20);

/// A fresh directory under the test tmp dir.
pub fn dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nmbrs-logfile-tail-{label}-{}-{}",
        std::process::id(),
        now_ns()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Append text to a file, creating it.
pub fn append(path: &Path, text: &str) {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

/// A line stamped `second` seconds into 2026-12-03 UTC.
pub fn stamped(second: u64, text: &str) -> String {
    format!(
        "2026-12-03T{:02}:{:02}:{:02}Z {text}\n",
        second / 3600,
        (second / 60) % 60,
        second % 60
    )
}

/// The rules every test tail has: `event` matches `event <n>` and
/// keeps its number and line; `fault` matches `ERROR`.
pub fn rules() -> Vec<RuleSpec> {
    vec![
        RuleSpec {
            name: "event".into(),
            form: RuleForm::Pattern("event <n:u64>".into()),
            record: Vec::new(),
            keep_line: true,
        },
        RuleSpec {
            name: "fault".into(),
            form: RuleForm::Contains("ERROR".into()),
            record: Vec::new(),
            keep_line: false,
        },
    ]
}

/// A tail spec on `file` that polls fast, so tests are quick.
pub fn spec(file: &str) -> TailSpec {
    let mut spec = TailSpec::with_defaults("t", file);
    spec.watch = Watch::Poll;
    spec.intervals.busy = Duration::from_millis(2);
    spec.intervals.idle = Duration::from_millis(10);
    spec.intervals.guard = Duration::from_millis(50);
    spec.appear_timeout = Duration::from_millis(400);
    spec.checkpoint_interval = Duration::from_millis(10);
    spec
}

pub fn start(spec: TailSpec) -> Arc<Tail> {
    start_with(spec, Store::default(), None)
}

pub fn start_with(
    spec: TailSpec,
    store: Store,
    source: Option<Box<dyn ChangeSource>>,
) -> Arc<Tail> {
    Tail::start(TailStart {
        spec,
        rules: rules(),
        awaited: vec!["event".into()],
        store,
        session_start: now_ns(),
        source,
    })
    .expect("the tail starts")
}

/// Wait until `done` holds, or fail saying what was being waited for.
pub fn wait_for(what: &str, state: &TailState, done: impl Fn(&TailState) -> bool) {
    let started = Instant::now();
    while !done(state) {
        if let Some(fault) = state.fault() {
            panic!(
                "waiting for {what}, the tail failed: [{}] {}",
                fault.name, fault.message
            );
        }
        assert!(started.elapsed() < PATIENCE, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Wait until the tail has found its starting position.
pub fn wait_following(tail: &Tail) {
    wait_for("the tail to open", &tail.state, |s| s.is_following());
}

/// Wait until the tail fails, and return the fault's name and message.
pub fn wait_fault(tail: &Tail) -> (&'static str, String) {
    let started = Instant::now();
    loop {
        if let Some(fault) = tail.state.fault() {
            return (fault.name, fault.message.clone());
        }
        assert!(
            started.elapsed() < PATIENCE,
            "timed out waiting for the tail to fail"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// How many `event` matches the tail has published.
pub fn events(state: &TailState) -> u64 {
    state.rules[state.rule_index("event").unwrap()]
        .published()
        .count
}

/// Wait for `count` events.
pub fn wait_events(tail: &Tail, count: u64) {
    wait_for(&format!("{count} event(s)"), &tail.state, |s| {
        events(s) >= count
    });
}

/// The numbers of every `event` match so far, in the order read, from
/// the rule's ring.
pub fn event_numbers(tail: &Tail) -> Vec<u64> {
    let rule = &tail.state.rules[tail.state.rule_index("event").unwrap()];
    let ring = rule.ring.as_ref().expect("the event rule is awaited");
    let cursor = std::sync::atomic::AtomicU64::new(1);
    std::iter::from_fn(|| ring.take(&cursor).expect("no overrun"))
        .map(|record| match record.vals[0] {
            Val::U64(n) => n,
            ref other => panic!("event number is {other:?}"),
        })
        .collect()
}

pub fn lines(state: &TailState) -> u64 {
    state.lines.load(Ordering::Relaxed)
}
