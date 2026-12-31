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
        stmt: \"c {{cycle}}\"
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

/// The sampler's families that have a sample in every window for each
/// subject they are labelled by. The CPU and process families have one
/// series each on any host, nine together; the device families add one
/// per disk and interface. `sysmon_cpu_core_max` is left out: its series
/// is the busiest core's, which changes from window to window.
#[cfg(target_os = "linux")]
const STEADY_FAMILIES: &[&str] = &[
    "sysmon_cpu_util",
    "sysmon_cpu_core_p25",
    "sysmon_cpu_core_p50",
    "sysmon_cpu_core_p75",
    "sysmon_proc_cpu_cores",
    "sysmon_proc_rss_bytes",
    "sysmon_proc_threads",
    "sysmon_proc_read_bytes_per_s",
    "sysmon_proc_write_bytes_per_s",
    "sysmon_io_read_bytes_per_s",
    "sysmon_io_write_bytes_per_s",
    "sysmon_net_rx_bytes_per_s",
    "sysmon_net_tx_bytes_per_s",
];

/// Every series of the sampler keeps every stored window, however many
/// series there are: a tick closes a window for each at once, and none
/// is dropped for being past a delivery capacity (SRD-42). The interval
/// is written with a unit.
#[cfg(target_os = "linux")]
#[test]
fn every_series_of_the_sampler_keeps_every_window() {
    let dir = sandbox("windows");
    let workload = BRIEF.replace("cycles: 40", "cycles: 70");
    let (printed, ok) = run(
        &dir,
        &workload,
        &["sysmon=cpu,io,net,proc", "sysmon_interval=250ms"],
    );
    assert!(ok, "{printed}");
    assert!(printed.contains("every 250ms"), "{printed}");

    let conn = rusqlite::Connection::open(dir.join("sessions/s/metrics.db")).expect("open store");
    let families = STEADY_FAMILIES
        .iter()
        .map(|family| format!("'{family}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut stmt = conn
        .prepare(&format!(
            "SELECT name.value, sv.instance_id, COUNT(*) \
             FROM sample_value sv \
             JOIN instance_label name \
               ON name.instance_id = sv.instance_id AND name.key = '__name__' \
             WHERE name.value IN ({families}) \
             GROUP BY 1, 2"
        ))
        .expect("prepare");
    let series: Vec<(String, i64, i64)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .expect("query")
        .map(|r| r.expect("row"))
        .collect();
    // More series than the default delivery capacity of eight, or the
    // test would not tell a dropped window from a kept one. The CPU and
    // process families alone are nine, on a host with any devices.
    assert!(series.len() > 8, "{series:?}");
    let windows = series
        .iter()
        .find(|(name, _, _)| name == "sysmon_cpu_util")
        .map(|(_, _, n)| *n)
        .expect("cpu series");
    assert!(windows >= 3, "{series:?}");
    // A subject's first rate needs two readings, so its series may
    // begin one window after the CPU's; after that it has every one.
    for (name, id, n) in &series {
        assert!(
            *n >= windows - 1,
            "{name} (instance {id}) has {n} of {windows} windows: {series:?}"
        );
    }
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
        stmt: "row {{cycle}} padded so that a thousand of these take some tens of kilobytes on disk"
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

/// Off Linux the sampler has nothing to read (SRD-118 §1). A category
/// asked for by name is refused before the run with what to do; `any`
/// says what it left out and the run goes on; and a host op's `read:`
/// is refused with the same reason.
#[cfg(not(target_os = "linux"))]
#[test]
fn off_linux_the_sampler_is_refused_by_name_and_skipped_under_any() {
    let dir = sandbox("off-linux-named");
    let (printed, ok) = run(&dir, BRIEF, &["sysmon=cpu"]);
    assert!(!ok, "the workload ran:\n{printed}");
    assert!(
        printed.contains("available on Linux only; run without `sysmon=`"),
        "{printed}"
    );

    let dir = sandbox("off-linux-any");
    let (printed, ok) = run(&dir, BRIEF, &["sysmon=any"]);
    assert!(ok, "{printed}");
    let log = std::fs::read_to_string(dir.join("sessions/s/session.log")).expect("session log");
    assert!(log.contains("available on Linux only"), "{log}");

    let dir = sandbox("off-linux-read");
    let workload = "scenarios:\n  default: [a]\nphases:\n  a:\n    cycles: 1\n    ops:\n      m:\n        adapter: host\n        read: [cpu]\n";
    let (printed, ok) = run(&dir, workload, &[]);
    assert!(!ok, "the workload ran:\n{printed}");
    assert!(
        printed.contains("`read:` names cpu, but") && printed.contains("available on Linux only"),
        "{printed}"
    );
}
