// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Host measures read per phase, through the `nmbrs` binary (SRD-118
//! §3.9, §5.1, §6.6, §10): the control-group category, a session's
//! series read over a phase, the host adapter's `read:`, and the two
//! report examples run as a user would run them.
//!
//! The host is read from `/proc`, so these run on Linux. Each test
//! runs in its own directory under the test tmp dir.

#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A fresh directory under the test tmp dir.
fn sandbox(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nmbrs-host-reports-{label}-{}-{}",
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

/// Run the workload file `workload` in `dir` under the session
/// `sessions/s`.
fn run_file(dir: &Path, workload: &str, args: &[&str]) -> (String, bool) {
    let named = format!("workload={workload}");
    let mut all = vec!["run", named.as_str()];
    all.extend_from_slice(args);
    all.extend_from_slice(&["--session-path", "sessions/s"]);
    let output = nmbrs(dir, &all);
    (text(&output), output.status.success())
}

/// Write `workload` into `dir` and run it.
fn run(dir: &Path, workload: &str, args: &[&str]) -> (String, bool) {
    std::fs::write(dir.join("workload.yaml"), workload).expect("write workload");
    run_file(dir, "workload.yaml", args)
}

/// What `nmbrs metrics query` prints for `args`.
fn query(dir: &Path, args: &[&str]) -> String {
    let mut all = vec!["metrics", "query"];
    all.extend_from_slice(args);
    all.extend_from_slice(&["--db", "sessions/s/metrics.db"]);
    text(&nmbrs(dir, &all))
}

/// The value on the first line of `printed` that holds `label`.
fn value(printed: &str, label: &str) -> f64 {
    printed
        .lines()
        .find(|line| line.contains(label))
        .and_then(|line| line.rsplit(" = ").next())
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or_else(|| panic!("no series with {label}:\n{printed}"))
}

/// An example workload's path.
fn example(name: &str) -> String {
    format!(
        "{}/examples/workloads/host/{name}.yaml",
        env!("CARGO_MANIFEST_DIR")
    )
}

/// A rendered report table: its column names and its rows by their
/// first cell. A header cell is the column's name, its unit when it
/// has one, and under them its definition: `name (unit)<br>definition`.
struct Table {
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
}

impl Table {
    fn read(path: &Path) -> Self {
        let text = std::fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("no report table at {}: {e}", path.display()));
        let cells = |line: &str| -> Vec<String> {
            line.trim()
                .trim_matches('|')
                .split('|')
                .map(|cell| cell.trim().to_string())
                .collect()
        };
        let mut lines = text.lines().filter(|l| l.trim_start().starts_with('|'));
        let headers = cells(lines.next().expect("a header row"));
        let rows = lines.skip(1).map(cells).collect();
        Self { headers, rows }
    }

    /// The cell of the row named `row` in the column named `column`.
    fn cell(&self, row: &str, column: &str) -> &str {
        let name_of = |header: &str| -> String {
            let first_line = header.split("<br>").next().unwrap_or(header);
            match first_line.rsplit_once(" (") {
                Some((name, unit)) if unit.ends_with(')') => name.to_string(),
                _ => first_line.to_string(),
            }
        };
        let at = self
            .headers
            .iter()
            .position(|h| name_of(h) == column)
            .unwrap_or_else(|| panic!("no column {column} in {:?}", self.headers));
        let found = self
            .rows
            .iter()
            .find(|cells| cells[0] == row)
            .unwrap_or_else(|| panic!("no row {row} in {:?}", self.rows));
        &found[at]
    }

    fn number(&self, row: &str, column: &str) -> f64 {
        let cell = self.cell(row, column);
        cell.parse()
            .unwrap_or_else(|_| panic!("{row}/{column} is '{cell}', not a number"))
    }
}

/// A load, then a phase that outlasts a reporting interval.
const TWO_PHASES: &str = "\
scenarios:
  default: [a, b]
phases:
  a:
    adapter: stdout
    cycles: 30
    rate: 20
    ops:
      one:
        stmt: \"a {{cycle}}\"
  b:
    adapter: stdout
    cycles: 30
    rate: 20
    ops:
      one:
        stmt: \"b {{cycle}}\"
";

/// The example's report has a row for each phase, and each host
/// column is filled in the rows of the phases that designated it.
#[test]
fn the_host_report_example_fills_each_phases_row() {
    let dir = sandbox("host-report");
    let (printed, ok) = run_file(&dir, &example("phase_host_report"), &[]);
    assert!(ok, "{printed}");
    assert!(printed.contains("3 completed, 0 failed"), "{printed}");

    let table = Table::read(&dir.join("sessions/s/phases_table.md"));
    for phase in ["load", "settle", "read"] {
        assert!(table.number(phase, "count") > 0.0);
        let cpu = table.number(phase, "cpu");
        assert!((0.0..=1.0).contains(&cpu), "{phase}: {cpu}");
    }
    // nmbrs's own share is asked for by the load and the read.
    assert!(table.number("load", "nmbrs_rss") > 0.0);
    assert!(table.number("read", "nmbrs_cores") >= 0.0);
    assert_eq!(table.cell("settle", "nmbrs_rss"), "-");
    // The memory in use once the pause was over is the pause's alone.
    let ram = table.number("settle", "ram_after");
    assert!(ram > 0.0 && ram <= 1.0, "{ram}");
    assert_eq!(table.cell("load", "ram_after"), "-");
}

/// The example's report subtracts the reading before the load from
/// the one after it.
#[test]
fn the_totals_example_reports_what_the_load_took() {
    let dir = sandbox("totals-report");
    let (printed, ok) = run_file(&dir, &example("phase_totals_report"), &[]);
    assert!(ok, "{printed}");
    assert!(printed.contains("3 completed, 0 failed"), "{printed}");

    let totals = Table::read(&dir.join("sessions/s/load_totals_table.md"));
    assert!(totals.number("nmbrs", "cpu_seconds") >= 0.0);
    assert!(totals.number("nmbrs", "rss_after") > 0.0);
    // 2000 lines of about a hundred bytes; the table scales the unit.
    let growth = Table::read(&dir.join("sessions/s/dir_growth_table.md"));
    assert!(growth.number("data", "bytes_added") > 100.0);
}

/// Two readings are two series told apart by phase, a counter does not
/// go down between them, and their difference is a query.
#[test]
fn a_read_op_publishes_counters_labelled_by_phase() {
    let dir = sandbox("read");
    let reading = [
        "    cycles: 1",
        "    ops:",
        "      counters:",
        "        adapter: host",
        "        read: [cpu, proc, ram]",
        "",
    ]
    .join("\n");
    let workload = format!(
        "{}  before:\n{reading}  after:\n{reading}",
        TWO_PHASES.replace("default: [a, b]", "default: [before, a, after]")
    );
    let (printed, ok) = run(&dir, &workload, &[]);
    assert!(ok, "{printed}");

    let cpu = query(&dir, &["host_proc_cpu_seconds_total"]);
    let before = value(&cpu, r#"phase="before""#);
    let after = value(&cpu, r#"phase="after""#);
    assert!(after >= before, "{cpu}");
    assert!(cpu.contains(r#"proc="nmbrs""#), "{cpu}");

    let took = query(
        &dir,
        &[
            r#"host_cpu_seconds_total{phase="after"} - ignoring(phase) host_cpu_seconds_total{phase="before"}"#,
        ],
    );
    assert!(value(&took, "session=") > 0.0, "{took}");
    assert!(value(&query(&dir, &["host_ram_total_bytes"]), r#"phase="after""#) > 0.0);
    // A category that was not named was not read.
    let io = query(&dir, &["host_io_write_bytes_total"]);
    assert!(!io.contains("host_io_write_bytes_total{"), "{io}");
}

#[test]
fn what_is_wrong_with_a_read_op_is_said_before_the_run() {
    for (label, fields, says) in [
        (
            "category",
            "read: [io, disk]",
            "'disk', which is not a category",
        ),
        (
            "both",
            "read: io\n        dir: \".\"",
            "holds both `dir:` and `read:`",
        ),
        ("group", "read: cgroup", "no control group is named"),
        (
            "procs",
            "read: io\n        procs: \"a:1\"",
            "does not name `proc`",
        ),
    ] {
        let dir = sandbox(label);
        let workload = format!(
            "scenarios:\n  default: [a]\nphases:\n  a:\n    cycles: 1\n    ops:\n      m:\n        adapter: host\n        {fields}\n"
        );
        let (printed, ok) = run(&dir, &workload, &[]);
        assert!(!ok, "{label}: the workload ran:\n{printed}");
        assert!(printed.contains(says), "{label}: {printed}");
    }
}

/// The store keeps the sampler's families at a cadence near the
/// sampler's interval and not at its own 30 seconds, so a phase of a
/// few seconds has stored samples wholly inside it (SRD-118 §5.1).
#[test]
fn a_short_phase_holds_whole_samples_of_a_host_series() {
    let dir = sandbox("short-phase");
    let workload = "\
scenarios:
  default: [a]
phases:
  a:
    adapter: stdout
    cycles: 25
    rate: 10
    ops:
      one:
        stmt: \"a {{cycle}}\"
";
    let (printed, ok) = run(&dir, workload, &["sysmon=cpu", "sysmon_interval=0.25"]);
    assert!(ok, "{printed}");
    assert!(
        printed.contains("the host sampler's every 1s") || {
            let log = std::fs::read_to_string(dir.join("sessions/s/session.log")).unwrap();
            log.contains("the host sampler's every 1s")
        },
        "{printed}"
    );
    let inside = query(&dir, &["sysmon_cpu_util", "--phase-samples", "within"]);
    assert!(inside.contains(r#"phase="a""#), "{inside}");
}

/// A session's series has no phase of its own; `--phase-samples`
/// reads it once for each phase, with the phase's labels.
#[test]
fn a_host_series_is_queried_over_a_phase() {
    let dir = sandbox("over-phase");
    let (printed, ok) = run(
        &dir,
        TWO_PHASES,
        &["sysmon=cpu,proc", "sysmon_interval=0.25"],
    );
    assert!(ok, "{printed}");

    let plain = query(&dir, &["sysmon_cpu_util"]);
    assert!(!plain.contains("phase="), "{plain}");
    let each = query(&dir, &["sysmon_cpu_util", "--phase-samples", "nearest"]);
    for phase in ["a", "b"] {
        assert!(each.contains(&format!(r#"phase="{phase}""#)), "{each}");
    }
    let one = query(
        &dir,
        &[
            "sysmon_cpu_util",
            "--phase",
            "b",
            "--phase-samples",
            "nearest",
        ],
    );
    assert!(
        one.contains(r#"phase="b""#) && !one.contains(r#"phase="a""#),
        "{one}"
    );
    // The matcher written out, with a matcher on the series' own label.
    let written = query(
        &dir,
        &[r#"sysmon_proc_rss_bytes{proc="nmbrs",phase="b",phase_samples="closing"}"#],
    );
    assert!(value(&written, r#"phase="b""#) > 0.0, "{written}");

    // A stored sample keeps the least, the greatest and the mean of
    // the readings in its window beside the last (SRD-42).
    let stat = |suffix: &str| {
        let name = format!("sysmon_cpu_util{suffix}");
        value(&query(&dir, &[name.as_str()]), "session=")
    };
    assert!(stat("_min") <= stat("_mean") && stat("_mean") <= stat("_max"));
    let whole_run = query(&dir, &["max_over_time(sysmon_cpu_util_count[1h])"]);
    assert!(value(&whole_run, "session=") > 1.0, "{whole_run}");

    let bad = query(&dir, &["sysmon_cpu_util", "--phase-samples", "inside"]);
    assert!(
        bad.contains("within, overlapping, nearest, closing"),
        "{bad}"
    );
    // A family a phase records itself is given as it is.
    let own = query(&dir, &["result_success", "--phase-samples", "within"]);
    assert_eq!(value(&own, r#"phase="a""#), 30.0, "{own}");
}

/// With the sampler on, each phase records the host's measures over
/// itself, under its own labels and in families of their own
/// (`phase_sysmon_…`), apart from the session's. Nothing more than
/// `sysmon=` asks for it.
#[test]
fn each_phase_records_its_own_host_series() {
    let dir = sandbox("per-phase");
    let (printed, ok) = run(
        &dir,
        TWO_PHASES,
        &["sysmon=cpu,ram,proc", "sysmon_interval=0.25"],
    );
    assert!(ok, "{printed}");
    assert!(printed.contains("and over each phase"), "{printed}");

    let cpu = query(&dir, &["phase_sysmon_cpu_util"]);
    for phase in ["a", "b"] {
        let util = value(&cpu, &format!(r#"phase="{phase}""#));
        assert!((0.0..=1.0).contains(&util), "{cpu}");
    }
    // The session's family holds the session's series alone.
    let session = query(&dir, &["sysmon_cpu_util"]);
    assert!(session.contains("sysmon_cpu_util{"), "{session}");
    assert!(!session.contains("phase="), "{session}");
    // A subject is a label beside the phase's, and the phase's series
    // has the statistics of the samples taken inside it: a phase of a
    // second and a half sampled four times a second has several.
    let rss = query(
        &dir,
        &[r#"phase_sysmon_proc_rss_bytes_max{phase="b",proc="nmbrs"}"#],
    );
    assert!(value(&rss, r#"phase="b""#) > 0.0, "{rss}");
    let seen = query(&dir, &[r#"phase_sysmon_ram_util_count{phase="a"}"#]);
    assert!(value(&seen, r#"phase="a""#) >= 3.0, "{seen}");
}

/// `sysmon_phases=off` leaves the session's families alone: no phase
/// family is written.
#[test]
fn no_phase_family_is_written_when_turned_off() {
    let dir = sandbox("no-per-phase");
    let (printed, ok) = run(
        &dir,
        TWO_PHASES,
        &["sysmon=cpu", "sysmon_interval=0.25", "sysmon_phases=off"],
    );
    assert!(ok, "{printed}");
    assert!(!printed.contains("and over each phase"), "{printed}");
    let cpu = query(&dir, &["phase_sysmon_cpu_util"]);
    assert!(!cpu.contains("phase_sysmon_cpu_util{"), "{cpu}");
}

#[test]
fn sysmon_phases_is_on_or_off() {
    let dir = sandbox("phases-value");
    let (printed, ok) = run(&dir, TWO_PHASES, &["sysmon=cpu", "sysmon_phases=yes"]);
    assert!(!ok, "the workload ran:\n{printed}");
    assert!(
        printed.contains("sysmon_phases: expected `on` or `off`, got 'yes'"),
        "{printed}"
    );
}

/// This process's own control group, as `/proc/self/cgroup` writes it
/// under the unified hierarchy. `None` on a host without one.
fn own_cgroup() -> Option<String> {
    if !Path::new("/sys/fs/cgroup/cgroup.controllers").exists() {
        return None;
    }
    let own = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    own.lines()
        .find_map(|line| line.strip_prefix("0::"))
        .map(str::to_string)
}

#[test]
fn a_control_group_is_watched_by_the_sampler() {
    let Some(group) = own_cgroup() else {
        return;
    };
    let dir = sandbox("cgroup");
    let groups = format!("sysmon_cgroups=me:{group},gone:no-such-group-for-this-test");
    let (printed, ok) = run(
        &dir,
        TWO_PHASES,
        &["sysmon=cgroup", "sysmon_interval=0.25", &groups],
    );
    assert!(ok, "{printed}");
    assert!(
        printed.contains("sysmon: control group 'gone' is not there"),
        "{printed}"
    );
    let cores = query(&dir, &["sysmon_cgroup_cpu_cores"]);
    assert!(value(&cores, r#"cgroup="me""#) >= 0.0, "{cores}");
    assert!(!cores.contains(r#"cgroup="gone""#), "{cores}");
}

#[test]
fn the_cgroup_category_and_its_groups_are_checked_before_the_run() {
    for (label, args, says) in [
        (
            "none",
            &["sysmon=cpu,cgroup"][..],
            "sysmon_cgroups=<name>:<path>",
        ),
        (
            "off",
            &["sysmon=cpu", "sysmon_cgroups=node:system.slice"][..],
            "add `cgroup` to `sysmon=`",
        ),
        (
            "malformed",
            &["sysmon=cgroup", "sysmon_cgroups=node"][..],
            "sysmon_cgroups: 'node' is not `name:path`",
        ),
    ] {
        let dir = sandbox(label);
        let (printed, ok) = run(&dir, TWO_PHASES, args);
        assert!(!ok, "{label}: the workload ran:\n{printed}");
        assert!(printed.contains(says), "{label}: {printed}");
    }
}

/// The sample modes a designation may name are the matcher's values:
/// the workload's parser and the store's reader hold one list each.
#[test]
fn the_designations_modes_are_the_matchers_values() {
    assert_eq!(
        nmbrs_workload::model::KeyMetric::SAMPLE_MODES,
        nmbrs_metrics::queryapi::phase_samples::PhaseSamples::NAMES
    );
}
