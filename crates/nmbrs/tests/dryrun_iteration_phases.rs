// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A phase-depth dry run (`dryrun=phase`) walks every phase it reaches,
//! the per-iteration phases of a phase-level `for_each` included, and
//! leaves none reported as not run.
//!
//! Those phases go through the iteration terminal rather than the
//! ordinary phase branch. The terminal skipped them without marking
//! them walked, so the post-run check reported them as never run
//! ("pre-mapped phase(s) were not executed") and the dry run exited 2
//! with no other explanation.
//!
//! An `optimize:` search is the other case. Its coordinates are chosen
//! as it runs, so its plan is a header that lists none (SRD-86 A12),
//! and a dry run reaches that header and no phase: nothing is counted
//! and nothing is left not run.
//!
//! These tests drive the real binary in a sandbox cwd and session
//! path.

use std::path::PathBuf;
use std::process::Command;

/// A sandbox directory for one case, reused across runs: the workload
/// is overwritten and each run gets a session path of its own.
fn sandbox(case: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nmbrs-dryrun-iteration-{case}"));
    std::fs::create_dir_all(&dir).expect("create sandbox");
    dir
}

/// Dry-run `yaml` at phase depth; the exit code and combined output.
fn dry_run(case: &str, yaml: &str) -> (Option<i32>, String) {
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
        .arg("--session-path")
        .arg(&session)
        .arg(format!("workload={}", workload.display()))
        .arg("dryrun=phase")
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

fn assert_walked(case: &str, yaml: &str, phases: usize) {
    let (code, out) = dry_run(case, yaml);
    assert!(
        !out.contains("were not executed"),
        "a dry run walks every phase it reaches:\n{out}"
    );
    assert!(
        out.contains(&format!("{phases} completed, 0 failed, 0 not run")),
        "every phase is walked:\n{out}"
    );
    assert_eq!(code, Some(0), "a clean dry run exits 0:\n{out}");
}

#[test]
fn a_phase_level_for_each_is_walked() {
    assert_walked(
        "for_each",
        r#"
phases:
  each:
    cycles: 1
    for_each: "n in 1,2,3"
    ops:
      probe:
        adapter: stdout
        stmt: "n={n}"
"#,
        3,
    );
}

#[test]
fn a_dry_run_of_an_optimize_search_reaches_its_header_and_no_phase() {
    let (code, out) = dry_run(
        "optimize",
        r#"
phases:
  search:
    cycles: 1
    for_each: "ef in 1.0,2.0,3.0"
    optimize:
      method: sweep
      objective: score
      max_evals: 3
    bindings: |
      score := 0 - (ef - 2) * (ef - 2)
    ops:
      probe:
        adapter: stdout
        stmt: "ef={ef}"
"#,
    );
    assert!(
        !out.contains("were not executed"),
        "a search's plan holds no phase to leave not run:\n{out}"
    );
    assert!(
        out.contains("phases:  none executed"),
        "a dry run evaluates no coordinate of a search:\n{out}"
    );
    assert_eq!(code, Some(0), "a clean dry run exits 0:\n{out}");
}
