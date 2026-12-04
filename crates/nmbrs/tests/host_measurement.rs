// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Host measurement through the `nmbrs` binary (SRD-118): the session
//! sampler's params and series, and the host adapter's directory
//! measurement.
//!
//! Each test runs in its own directory under the test tmp dir.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A fresh directory under the test tmp dir.
fn sandbox(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nmbrs-host-cli-{label}-{}-{}",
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

/// Run `workload` in `dir` under the session `sessions/s`.
fn run(dir: &Path, workload: &str, args: &[&str]) -> (String, bool) {
    std::fs::write(dir.join("workload.yaml"), workload).expect("write workload");
    let mut all = vec!["run", "workload=workload.yaml"];
    all.extend_from_slice(args);
    all.extend_from_slice(&["--session-path", "sessions/s"]);
    let output = nmbrs(dir, &all);
    (text(&output), output.status.success())
}

/// The latest sample of each series of `family`, one line per series.
fn series(dir: &Path, family: &str) -> String {
    text(&nmbrs(
        dir,
        &["metrics", "query", family, "--db", "sessions/s/metrics.db"],
    ))
}

/// The value of the series of `family` whose labels hold `label`.
fn value(dir: &Path, family: &str, label: &str) -> f64 {
    let all = series(dir, family);
    all.lines()
        .find(|line| line.contains(label))
        .and_then(|line| line.rsplit(" = ").next())
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or_else(|| panic!("no series of {family} with {label}:\n{all}"))
}

/// A phase that runs for about two seconds.
const BRIEF: &str = "\
scenarios:
  default: [a]
phases:
  a:
    adapter: stdout
    cycles: 40
    rate: 20
    ops:
      one:
        stmt: \"c {cycle}\"
";

#[cfg(target_os = "linux")]
#[test]
fn the_sampler_records_its_new_categories() {
    let dir = sandbox("sysmon");
    let (printed, ok) = run(
        &dir,
        BRIEF,
        &["sysmon=cpu,io,net,proc", "sysmon_interval=0.25"],
    );
    assert!(ok, "{printed}");
    assert!(
        printed.contains("sysmon: sampling cpu,io,net,proc every 250ms"),
        "{printed}"
    );
    // nmbrs's own process is always among the watched ones.
    assert!(value(&dir, "sysmon_proc_rss_bytes", r#"proc="nmbrs""#) > 0.0);
    assert!(value(&dir, "sysmon_proc_threads", r#"proc="nmbrs""#) >= 1.0);
    let cores = series(&dir, "sysmon_proc_cpu_cores");
    assert!(cores.contains(r#"proc="nmbrs""#), "{cores}");
    let cpu = series(&dir, "sysmon_cpu_util");
    assert!(cpu.contains(r#"session="s""#), "{cpu}");
    // A category that was not asked for has no series.
    let ram = series(&dir, "sysmon_ram_util");
    assert!(!ram.contains("sysmon_ram_util{"), "{ram}");
}

/// A workload turns the sampler on with `params:`, which is what the
/// params' names must allow.
#[cfg(target_os = "linux")]
#[test]
fn a_workload_sets_the_sampler_in_its_params() {
    let dir = sandbox("params");
    let workload = BRIEF.replace(
        "phases:",
        "params:\n  sysmon: ram,proc\n  sysmon_interval: 0.25\nphases:",
    );
    let (printed, ok) = run(&dir, &workload, &[]);
    assert!(ok, "{printed}");
    assert!(value(&dir, "sysmon_ram_util", "session=") > 0.0);
}

#[cfg(target_os = "linux")]
#[test]
fn a_named_process_is_watched_by_pidfile_and_a_missing_one_is_said() {
    let dir = sandbox("procs");
    std::fs::write(dir.join("me.pid"), format!("{}\n", std::process::id())).unwrap();
    let procs = format!(
        "sysmon_procs=runner:{},gone:{}",
        dir.join("me.pid").display(),
        dir.join("none.pid").display()
    );
    let (printed, ok) = run(
        &dir,
        BRIEF,
        &["sysmon=proc", "sysmon_interval=0.25", &procs],
    );
    assert!(ok, "{printed}");
    assert!(value(&dir, "sysmon_proc_rss_bytes", r#"proc="runner""#) > 0.0);
    assert!(
        printed.contains("sysmon: process 'gone' is not running"),
        "{printed}"
    );
    let rss = series(&dir, "sysmon_proc_rss_bytes");
    assert!(!rss.contains(r#"proc="gone""#), "{rss}");
}

#[test]
fn the_samplers_params_are_checked_before_the_run() {
    for (label, args, says) in [
        (
            "retired",
            &["sysmon=cpu", "sysmon-interval=1"][..],
            "sysmon_interval",
        ),
        (
            "category",
            &["sysmon=cpu,disk"][..],
            "unknown category 'disk'",
        ),
        (
            "orphan",
            &["sysmon_interval=1"][..],
            "`sysmon_interval` is set and `sysmon` is not",
        ),
        (
            "procs",
            &["sysmon=cpu", "sysmon_procs=server:1"][..],
            "add `proc` to `sysmon=`",
        ),
    ] {
        let dir = sandbox(label);
        let (printed, ok) = run(&dir, BRIEF, args);
        assert!(!ok, "{label}: the workload ran:\n{printed}");
        // Off Linux a named category is refused for the platform first.
        if cfg!(target_os = "linux") || label != "procs" {
            assert!(printed.contains(says), "{label}: {printed}");
        }
    }
}

/// A workload param whose name cannot be a binding is refused by name.
#[test]
fn a_hyphenated_workload_param_is_refused_by_name() {
    let dir = sandbox("hyphen");
    let workload = BRIEF.replace("phases:", "params:\n  warm-up: 3\nphases:");
    let (printed, ok) = run(&dir, &workload, &[]);
    assert!(!ok, "the workload ran:\n{printed}");
    assert!(
        printed.contains("workload param `warm-up` cannot be named that")
            && printed.contains("write `warm_up`"),
        "{printed}"
    );
}

/// Measure, write, measure: the two measurements are two series, told
/// apart by phase, and the second is larger by what was written.
#[test]
fn a_directory_is_measured_before_and_after_a_write() {
    let dir = sandbox("dir");
    std::fs::create_dir_all(dir.join("data/sub")).unwrap();
    std::fs::write(dir.join("data/seed"), vec![1u8; 4000]).unwrap();
    let workload = r#"
scenarios:
  default: [before, fill, after]
params:
  data_dir: data
  filename: data/sub/rows.txt
phases:
  before:
    cycles: 1
    ops:
      size:
        adapter: host
        dir: "{data_dir}"
        label: data
  fill:
    adapter: stdout
    cycles: 1000
    ops:
      row:
        stmt: "row {cycle} padded so that a thousand of these take some tens of kilobytes on disk"
  after:
    cycles: 1
    ops:
      size:
        adapter: host
        dir: "{data_dir}"
        label: data
"#;
    let (printed, ok) = run(&dir, workload, &[]);
    assert!(ok, "{printed}");
    assert!(printed.contains("3 completed, 0 failed"), "{printed}");

    let before = value(&dir, "host_dir_apparent_bytes", r#"phase="before""#);
    let after = value(&dir, "host_dir_apparent_bytes", r#"phase="after""#);
    assert!(before >= 4000.0, "{before}");
    assert!(after >= before + 50_000.0, "{before} -> {after}");
    assert!(value(&dir, "host_dir_bytes", r#"phase="after""#) > 0.0);
    // The seed and the file the load writes to.
    assert_eq!(value(&dir, "host_dir_files", r#"phase="after""#), 2.0);
    let labelled = series(&dir, "host_dir_bytes");
    assert!(
        labelled.contains(r#"dir="data""#) && labelled.contains(r#"session="s""#),
        "{labelled}"
    );
}

#[test]
fn a_directory_that_is_not_there_fails_the_op_or_reads_as_empty() {
    let op = |extra: &str| {
        format!(
            "scenarios:\n  default: [a]\nphases:\n  a:\n    cycles: 1\n    ops:\n      size:\n        adapter: host\n        dir: \"nowhere\"\n{extra}"
        )
    };
    let dir = sandbox("missing");
    let (printed, ok) = run(&dir, &op(""), &[]);
    assert!(!ok, "the workload ran:\n{printed}");
    assert!(
        printed.contains("host_dir_unreadable") && printed.contains("nowhere"),
        "{printed}"
    );

    let dir = sandbox("zero");
    let (printed, ok) = run(&dir, &op("        missing: zero\n"), &[]);
    assert!(ok, "{printed}");
    assert_eq!(value(&dir, "host_dir_bytes", r#"dir="size""#), 0.0);
}

#[test]
fn an_unknown_host_field_is_refused_by_name() {
    let dir = sandbox("field");
    let workload = "scenarios:\n  default: [a]\nphases:\n  a:\n    cycles: 1\n    ops:\n      size:\n        adapter: host\n        dir: \".\"\n        depth: 2\n";
    let (printed, ok) = run(&dir, workload, &[]);
    assert!(!ok, "the workload ran:\n{printed}");
    assert!(printed.contains("depth"), "{printed}");
}
