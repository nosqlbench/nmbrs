// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The logfile adapter through the `nmbrs` binary (SRD-117): what a
//! workload is refused for, tails named by an iteration variable, a
//! dry run, and a position carried from one session to the next.
//!
//! The reader itself is tested in the adapter crate. The bundled
//! examples under `examples/workloads/logfile/` cover gating, settling,
//! guarding and pacing, and are run by the example-tree walker.
//!
//! Each test runs in its own directory under the test tmp dir.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A fresh directory under the test tmp dir.
fn sandbox(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nmbrs-logfile-cli-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    std::fs::create_dir_all(&dir).expect("create sandbox");
    dir
}

fn nmbrs(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nmbrs"))
        .current_dir(dir)
        .env("HOME", "/nonexistent")
        .env_remove("CARGO_MANIFEST_DIR")
        .args(args)
        .output()
        .expect("nmbrs failed to start")
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// Run `workload` in `dir` under the session `session`.
fn run(dir: &Path, workload: &str, session: &str, args: &[&str]) -> Output {
    std::fs::write(dir.join("workload.yaml"), workload).expect("write workload");
    let mut all = vec!["run", "workload=workload.yaml"];
    all.extend_from_slice(args);
    all.extend_from_slice(&["--session-path", session]);
    nmbrs(dir, &all)
}

/// Run a workload that must be refused, and return what it printed.
fn refused(label: &str, workload: &str) -> String {
    let dir = sandbox(label);
    let output = run(&dir, workload, "sessions/s", &[]);
    let printed = text(&output);
    assert!(!output.status.success(), "the workload ran:\n{printed}");
    printed
}

/// A one-phase workload whose only op has these fields.
fn one_op(fields: &str) -> String {
    format!(
        "scenarios:\n  default: [a]\nphases:\n  a:\n    cycles: 1\n    ops:\n      look:\n        adapter: logfile\n{fields}"
    )
}

#[test]
fn a_tail_no_op_defines_is_refused_and_the_op_is_named() {
    let printed = refused(
        "undefined",
        &one_op("        log: server\n        observe: all\n"),
    );
    assert!(
        printed.contains("op 'look' names tail 'server', and no op defines it"),
        "{printed}"
    );
}

#[test]
fn an_unknown_field_is_refused_by_name() {
    let printed = refused(
        "unknown",
        &one_op("        file: app.log\n        observe: all\n        colour: red\n"),
    );
    assert!(
        printed.contains("`colour:` is not a field of the logfile adapter"),
        "{printed}"
    );
}

#[test]
fn an_op_must_observe_or_await_and_not_both() {
    let printed = refused("neither", &one_op("        file: app.log\n"));
    assert!(
        printed.contains("holds neither `observe:` nor `await:`"),
        "{printed}"
    );
    let printed = refused(
        "both",
        &one_op(
            "        file: app.log\n        observe: all\n        await: x\n        timeout: 1s\n",
        ),
    );
    assert!(
        printed.contains("holds both `observe:` and `await:`"),
        "{printed}"
    );
    let printed = refused(
        "notimeout",
        &one_op("        file: app.log\n        await: x\n"),
    );
    assert!(printed.contains("`await:` needs a `timeout:`"), "{printed}");
}

#[test]
fn a_rule_the_tail_does_not_have_is_refused_with_the_rules_it_has() {
    let printed = refused(
        "norule",
        &one_op(
            "        file: app.log\n        rules:\n          ready: { contains: \"ready\" }\n        observe: [flushed]\n",
        ),
    );
    assert!(
        printed.contains("op 'look' names the rule 'flushed'"),
        "{printed}"
    );
    assert!(printed.contains("its rules are: ready"), "{printed}");
}

#[test]
fn a_tail_named_by_an_iteration_variable_is_one_tail_per_value() {
    let dir = sandbox("pernode");
    std::fs::create_dir_all(dir.join("nodes")).unwrap();
    std::fs::write(dir.join("nodes/n1.log"), "up\n").unwrap();
    std::fs::write(dir.join("nodes/n2.log"), "up\nup\n").unwrap();
    let workload = r#"
scenarios:
  default:
    - for: 'node in ["n1", "n2"]'
      phases: [check]
phases:
  check:
    cycles: 1
    ops:
      look:
        adapter: logfile
        log: "node_{node}"
        file: "nodes/{node}.log"
        start: beginning
        timestamp: none
        rules:
          up: { contains: "up" }
        observe: [up]
"#;
    let output = run(&dir, workload, "sessions/s", &[]);
    let printed = text(&output);
    assert!(output.status.success(), "{printed}");
    assert!(printed.contains("2 completed, 0 failed"), "{printed}");

    let query = nmbrs(
        &dir,
        &[
            "metrics",
            "query",
            "logfile_matches_total",
            "--db",
            "sessions/s/metrics.db",
        ],
    );
    let series = text(&query);
    assert!(
        series.contains(r#"log="node_n1""#) && series.contains(r#"log="node_n2""#),
        "each node's tail has its own series:\n{series}"
    );
    let count_of = |log: &str| {
        series
            .lines()
            .find(|l| l.contains(&format!(r#"log="{log}""#)))
            .and_then(|l| l.rsplit(" = ").next())
            .map(str::to_string)
    };
    assert_eq!(count_of("node_n1").as_deref(), Some("1"), "{series}");
    assert_eq!(count_of("node_n2").as_deref(), Some("2"), "{series}");
}

#[test]
fn a_dry_run_checks_the_workload_and_follows_no_log() {
    let dir = sandbox("dryrun");
    // The log does not exist and never will. A dry run does not look.
    let workload = one_op(
        "        file: never/there.log\n        appear_timeout: 100ms\n        rules:\n          ready: { contains: \"ready\" }\n        await: ready\n        timeout: 1s\n",
    );
    let output = run(&dir, &workload, "sessions/dry", &["dryrun=phase"]);
    let printed = text(&output);
    assert!(output.status.success(), "{printed}");
    assert!(!printed.contains("logfile_missing"), "{printed}");
    assert!(!dir.join("never").exists());

    // The same workload, run for real, waits for the log and fails.
    let output = run(&dir, &workload, "sessions/real", &[]);
    let printed = text(&output);
    assert!(!output.status.success(), "{printed}");
    assert!(printed.contains("logfile_missing"), "{printed}");
}

/// Observe `event` until exactly `want` have been read, starting from
/// the recorded position, or from the beginning when there is none.
fn resuming_workload(want: u64) -> String {
    format!(
        r#"
scenarios:
  default: [settle]
phases:
  settle:
    cycles: 1
    poll:
      until: "events == {want}"
      interval_ms: 20
      timeout_ms: 8000
    ops:
      look:
        adapter: logfile
        log: server
        file: "logs/app.log"
        start: checkpoint
        checkpoint_missing: beginning
        timestamp: none
        rules:
          event: {{ contains: "event" }}
        observe: [event]
        capture:
          events: "/event_count"
"#
    )
}

#[test]
fn a_new_session_goes_on_from_where_the_last_one_stopped() {
    let dir = sandbox("resume");
    std::fs::create_dir_all(dir.join("logs")).unwrap();
    let log = dir.join("logs/app.log");
    std::fs::write(&log, "event 1\nevent 2\nevent 3\n").unwrap();

    let first = run(&dir, &resuming_workload(3), "sessions/first", &[]);
    assert!(first.status.success(), "{}", text(&first));

    // The position is in the session's checkpoint log and beside the
    // sessions.
    let shown = text(&nmbrs(&dir, &["checkpoint", "show", "sessions/first"]));
    assert!(
        shown.contains("adapter_position") && shown.contains("adapter=logfile"),
        "{shown}"
    );
    let kept: Vec<_> = std::fs::read_dir(dir.join("sessions/.logfile"))
        .expect("the position is kept beside the sessions")
        .collect();
    assert_eq!(kept.len(), 1);

    // Two more lines while nothing is reading. A session that re-read
    // the log would count five and never settle on two.
    let mut text_now = std::fs::read_to_string(&log).unwrap();
    text_now.push_str("event 4\nevent 5\n");
    std::fs::write(&log, text_now).unwrap();
    let second = run(&dir, &resuming_workload(2), "sessions/second", &[]);
    assert!(second.status.success(), "{}", text(&second));
}
