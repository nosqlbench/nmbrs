// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! `nmbrs checkpoint <subcommand>` with no session argument reads the
//! latest session (SRD-44a "Operator tooling").
//!
//! Each test runs the `nmbrs` binary in its own empty directory, so
//! the sessions root is that directory's `sessions/` and nothing
//! outside it is read or written.

use std::path::PathBuf;
use std::process::{Command, Output};

const WORKLOAD: &str = r#"
scenarios:
  default:
    - emit
phases:
  emit:
    adapter: stdout
    cycles: 1
    ops:
      out:
        stmt: "row"
"#;

/// A fresh, empty directory under the test tmp dir.
fn sandbox(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nmbrs-checkpoint-default-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    std::fs::create_dir_all(&dir).expect("create sandbox");
    dir
}

fn nmbrs(dir: &PathBuf, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nmbrs"))
        .current_dir(dir)
        .env("HOME", "/nonexistent")
        .env_remove("CARGO_MANIFEST_DIR")
        .args(args)
        .output()
        .expect("nmbrs failed to start")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).to_string()
}

#[test]
fn show_and_fold_read_the_latest_session_when_none_is_named() {
    let dir = sandbox("latest");
    std::fs::write(dir.join("workload.yaml"), WORKLOAD).expect("write workload");
    let run = nmbrs(&dir, &["run", "workload=workload.yaml"]);
    assert!(
        run.status.success(),
        "run failed:\n{}\n{}",
        text(&run.stdout),
        text(&run.stderr)
    );

    let show = nmbrs(&dir, &["checkpoint", "show"]);
    let (out, err) = (text(&show.stdout), text(&show.stderr));
    assert!(show.status.success(), "show failed:\n{out}\n{err}");
    assert!(out.contains("session_start"), "no event stream:\n{out}");
    assert!(
        err.contains("nmbrs checkpoint show: reading session '"),
        "the chosen session is not named:\n{err}"
    );

    // Naming the latest session explicitly reads the same log.
    let named = nmbrs(&dir, &["checkpoint", "show", "sessions/latest"]);
    assert_eq!(out, text(&named.stdout));

    let fold = nmbrs(&dir, &["checkpoint", "fold"]);
    let (out, err) = (text(&fold.stdout), text(&fold.stderr));
    assert!(fold.status.success(), "fold failed:\n{out}\n{err}");
    assert!(out.contains("\"session\""), "no folded document:\n{out}");
    assert!(
        err.contains("nmbrs checkpoint fold: reading session '"),
        "the chosen session is not named:\n{err}"
    );
}

#[test]
fn no_session_named_and_none_to_read_is_an_error() {
    let dir = sandbox("none");
    for subcommand in ["show", "fold"] {
        let output = nmbrs(&dir, &["checkpoint", subcommand]);
        let err = text(&output.stderr);
        assert!(!output.status.success(), "{subcommand} succeeded:\n{err}");
        assert!(
            err.contains("no <session> was given and there is no latest session"),
            "{subcommand}:\n{err}"
        );
    }
}
