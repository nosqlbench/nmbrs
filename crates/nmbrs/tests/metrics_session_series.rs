// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A series of the whole session, read by the `nmbrs metrics`
//! listings for one execution (SRD-77 §Invariants, 6).
//!
//! The host sampler's series belong to the session and to no
//! execution. `match`, `last`, `groups` and `list` read one execution
//! by default (the newest), and each reads the session's series with
//! it: over the stretch of the clock that execution ran in. An
//! execution the session did not run reads nothing.
//!
//! The host is read from `/proc`, so these run on Linux. The run is
//! in a directory of its own under the redirected `TMPDIR`
//! (`target/test-tmp`).

#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn sandbox(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nmbrs-metrics-session-series-{label}-{}-{}",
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

/// One phase that outlasts several of the sampler's intervals.
const WORKLOAD: &str = "\
scenarios:
  default: [a]
phases:
  a:
    adapter: stdout
    cycles: 30
    rate: 20
    ops:
      one:
        stmt: \"a {{cycle}}\"
";

/// What `nmbrs metrics <args>` prints of the session's store.
fn metrics(dir: &Path, args: &[&str]) -> String {
    let mut all = vec!["metrics"];
    all.extend_from_slice(args);
    all.extend_from_slice(&["--db", "sessions/s/metrics.db"]);
    text(&nmbrs(dir, &all))
}

/// The lines of `printed` that are the session's cpu series.
fn cpu_lines(printed: &str) -> Vec<&str> {
    printed
        .lines()
        .filter(|line| line.starts_with("sysmon_cpu_util"))
        .collect()
}

#[test]
fn the_listings_read_the_sessions_series_with_an_execution() {
    let dir = sandbox("listings");
    std::fs::write(dir.join("workload.yaml"), WORKLOAD).expect("write workload");
    let ran = nmbrs(
        &dir,
        &[
            "run",
            "workload=workload.yaml",
            "sysmon=cpu",
            "sysmon_interval=0.25",
            "--session-path",
            "sessions/s",
        ],
    );
    assert!(ran.status.success(), "{}", text(&ran));

    // The newest execution, which is the default, and the one named.
    for selection in [&[][..], &["--execution", "1"][..]] {
        let mut args = vec!["match", "sysmon_cpu_util"];
        args.extend_from_slice(selection);
        let matched = metrics(&dir, &args);
        assert_eq!(cpu_lines(&matched).len(), 1, "{selection:?}: {matched}");

        let mut args = vec!["last", "sysmon_cpu_util"];
        args.extend_from_slice(selection);
        let last = metrics(&dir, &args);
        let lines = cpu_lines(&last);
        assert_eq!(lines.len(), 1, "{selection:?}: {last}");
        // A sample of the execution's span, and not "(no samples)".
        assert!(lines[0].contains("ms "), "{selection:?}: {last}");
        assert!(!lines[0].contains("(no samples)"), "{selection:?}: {last}");
    }

    let grouped = metrics(&dir, &["groups", "sysmon_cpu_util", "--by", "family"]);
    assert_eq!(cpu_lines(&grouped).len(), 1, "{grouped}");

    let listed = metrics(&dir, &["list", "sysmon_cpu_util"]);
    assert_eq!(cpu_lines(&listed).len(), 1, "{listed}");

    // Every execution: the series is read whole.
    let all = metrics(&dir, &["match", "sysmon_cpu_util", "--all-executions"]);
    assert_eq!(cpu_lines(&all).len(), 1, "{all}");

    // An execution the session did not run has no span.
    let none = metrics(&dir, &["match", "sysmon_cpu_util", "--execution", "7"]);
    assert!(cpu_lines(&none).is_empty(), "{none}");
    let none = metrics(&dir, &["last", "sysmon_cpu_util", "--execution", "7"]);
    assert!(cpu_lines(&none).is_empty(), "{none}");
}
