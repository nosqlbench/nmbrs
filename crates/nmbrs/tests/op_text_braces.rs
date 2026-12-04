// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Braces in op text, through the `nmbrs` binary (SRD-21 §"Braces in
//! op text"): `\{` and `\}` reach the adapter as braces, bind points
//! beside them still resolve, and a brace group that is neither a
//! name nor an expression is refused with the op and field named.
//!
//! Each test runs in its own directory under the test tmp dir.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A fresh directory under the test tmp dir.
fn sandbox(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nmbrs-op-text-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    std::fs::create_dir_all(&dir).expect("create sandbox");
    dir
}

/// Run `workload` in `dir` and return what it printed and whether it
/// succeeded.
fn run(dir: &Path, workload: &str) -> (String, bool) {
    std::fs::write(dir.join("workload.yaml"), workload).expect("write workload");
    let output: Output = Command::new(env!("CARGO_BIN_EXE_nmbrs"))
        .current_dir(dir)
        .env("HOME", "/nonexistent")
        .env_remove("CARGO_MANIFEST_DIR")
        .args([
            "run",
            "workload=workload.yaml",
            "--session-path",
            "sessions/s",
        ])
        .output()
        .expect("nmbrs failed to start");
    let printed = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    (printed, output.status.success())
}

/// A one-phase, one-cycle workload whose stdout op has this `stmt:`.
fn stdout_op(stmt: &str) -> String {
    format!(
        "scenarios:\n  default: [a]\nparams:\n  who: world\nphases:\n  a:\n    cycles: 1\n    ops:\n      one:\n        adapter: stdout\n        stmt: '{stmt}'\n"
    )
}

#[test]
fn escaped_braces_are_written_as_braces_beside_resolved_bind_points() {
    let dir = sandbox("escaped");
    let (printed, ok) = run(
        &dir,
        &stdout_op(
            r#"q=\d\{8\} set=\{0, 1\} lit=\{who\} ref={who} c={cycle} x={{cycle + 1}} map={"k": "{who}"}"#,
        ),
    );
    assert!(ok, "{printed}");
    assert!(
        printed.contains(r#"q=\d{8} set={0, 1} lit={who} ref=world c=0 x=1 map={"k": "world"}"#),
        "{printed}"
    );
}

#[test]
fn a_brace_group_that_is_not_a_bind_point_is_refused_by_op_and_field() {
    for (label, stmt, group) in [
        ("quantifier", r"q=\d{8}", "{8}"),
        ("range", "x{2,3}", "{2,3}"),
        ("set", "in {0, 1, 2}", "{0, 1, 2}"),
        ("hyphen", "{my-name}", "{my-name}"),
    ] {
        let dir = sandbox(label);
        let (printed, ok) = run(&dir, &stdout_op(stmt));
        assert!(!ok, "the workload ran:\n{printed}");
        assert!(
            printed.contains(&format!(
                "op 'one' field 'stmt': `{group}` is not a bind point"
            )),
            "{printed}"
        );
        assert!(printed.contains("for literal braces"), "{printed}");
    }
}

/// A pattern's own braces are written escaped in a text nested in a
/// mapping too, and the adapter that reads the field itself receives
/// the braces alone: the name pattern picks the file, and the rule's
/// quantifier matches.
#[test]
fn an_adapter_that_reads_its_own_fields_receives_the_braces() {
    let dir = sandbox("logfile");
    std::fs::create_dir_all(dir.join("logs")).unwrap();
    std::fs::write(dir.join("logs/app-20261204.log"), "up\nupp\nu\n").unwrap();
    std::fs::write(dir.join("logs/app-1.log"), "up\n").unwrap();
    let workload = r#"
scenarios:
  default: [a]
phases:
  a:
    cycles: 1
    poll:
      until: "found == 2"
      interval_ms: 20
      timeout_ms: 8000
    ops:
      look:
        adapter: logfile
        log: server
        file: 'logs/app-\d\{8\}\.log'
        start: beginning
        timestamp: none
        rules:
          up: { regex: '^up\{1,2\}$' }
        observe: [up]
        capture:
          found: "/up_count"
"#;
    let (printed, ok) = run(&dir, workload);
    assert!(ok, "{printed}");

    let (printed, ok) = run(
        &sandbox("logfile-refused"),
        &workload.replace(r"up\{1,2\}", "up{1,2}"),
    );
    assert!(!ok, "the workload ran:\n{printed}");
    assert!(
        printed.contains("op 'look' field 'rules': `{1,2}` is not a bind point"),
        "{printed}"
    );
}
