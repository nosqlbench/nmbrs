// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! What `--strict` asks of a scope's inputs (SRD-15 §"Input
//! Declaration"): a name read and declared nowhere is refused by name,
//! and nothing else is asked.
//!
//! A workload that reads no input has none to declare, so it runs
//! under strict as it does without it. Until polydat 0.22.0 strict
//! refused every program that carried no `input` line, so a strict run
//! stopped at the first scope built without one: the root of a workload
//! that declares none, and the scope a stop condition's predicate is
//! compiled in, which never has one. These tests drive the real binary
//! in a sandbox cwd and session path.

use std::path::PathBuf;
use std::process::Command;

/// A sandbox directory for one case, reused across runs: the workload
/// is overwritten and each run gets a session path of its own.
fn sandbox(case: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nmbrs-strict-inputs-{case}"));
    std::fs::create_dir_all(&dir).expect("create sandbox");
    dir
}

/// Run `yaml` under `--strict`; the exit code and combined output.
fn strict_run(case: &str, yaml: &str) -> (Option<i32>, String) {
    let dir = sandbox(case);
    let workload = dir.join("workload.yaml");
    std::fs::write(&workload, yaml).expect("write workload");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let session = dir.join(format!("session-{}-{nanos}", std::process::id()));
    let out = Command::new(env!("CARGO_BIN_EXE_nmbrs"))
        .arg("run")
        .arg("--strict")
        .arg("--session-path")
        .arg(&session)
        .arg(format!("workload={}", workload.display()))
        .current_dir(&dir)
        .output()
        .expect("spawn nmbrs");
    (
        out.status.code(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

#[test]
fn a_workload_that_reads_no_input_runs_under_strict() {
    let (code, out) = strict_run(
        "no-input",
        r#"
params:
  adapter: testkit
scenarios:
  default:
    - asks
phases:
  asks:
    cycles: 5
    ops:
      q:
        stmt: "SELECT 1;"
"#,
    );
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("1 completed, 0 failed, 0 not run"), "{out}");
}

#[test]
fn a_stop_conditions_scope_declares_no_input_and_compiles_under_strict() {
    let (code, out) = strict_run(
        "stop-condition",
        r#"
params:
  adapter: testkit
scenarios:
  default:
    - asks
phases:
  asks:
    cycles: 50
    rate: 200
    stop_when:
      - when: 'cycles_total >= 10'
        effect: complete
    ops:
      q:
        stmt: "SELECT 1;"
"#,
    );
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("goal met in phase 'asks'"), "{out}");
}

#[test]
fn a_name_read_and_declared_nowhere_is_refused_by_name() {
    let (code, out) = strict_run(
        "undeclared",
        r#"
scenarios:
  default:
    - asks
phases:
  asks:
    cycles: 3
    adapter: stdout
    bindings: |
      y := hash(turn)
    ops:
      q:
        stmt: "y={y}"
"#,
    );
    assert_ne!(code, Some(0), "{out}");
    assert!(out.contains("`turn` read by `y`"), "{out}");
    assert!(out.contains("phases:  none executed"), "{out}");
}

#[test]
fn a_declared_input_is_taken_under_any_name() {
    for name in ["turn", "cycle"] {
        let (code, out) = strict_run(
            &format!("declared-{name}"),
            &format!(
                r#"
scenarios:
  default:
    - asks
phases:
  asks:
    cycles: 3
    adapter: stdout
    bindings: |
      input {name}: u64
      y := {name} + 1
    ops:
      q:
        stmt: "y={{y}}"
"#
            ),
        );
        assert_eq!(code, Some(0), "{name}: {out}");
        for y in ["y=1", "y=2", "y=3"] {
            assert!(out.contains(y), "{name}: {out}");
        }
    }
}
