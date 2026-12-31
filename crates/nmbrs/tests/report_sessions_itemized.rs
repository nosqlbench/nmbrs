// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Several sessions read together stay itemized (SRD-116 §13): every
//! series is one session's and carries its `session` label, whatever
//! labels the workload gave its run and whatever name the session was
//! kept under. An expression aggregates over the sessions or itemizes
//! them, as it does any other dimension.
//!
//! The workload here gives its run no label of its own, so the
//! sessions' series differ in `session` alone: the case in which the
//! sessions' samples used to be pooled into one series.
//!
//! Each test runs in its own directory under the test tmp dir.

use std::path::Path;

mod report_support;
use report_support::{cells, nmbrs, sandbox, section, text};

/// A workload whose runs are told apart by nothing but the session.
const PLAIN: &str = r#"
params:
  cycles_b: "60"
scenarios:
  default:
    - a
    - b
phases:
  a:
    adapter: stdout
    cycles: 30
    rate: 30
    ops:
      one:
        stmt: "a"
  b:
    adapter: stdout
    cycles: "{cycles_b}"
    rate: 90
    ops:
      one:
        stmt: "b"
report:
  document:
    title: "Cycles by session"
    frame: minimal
    headings: plain
  body: |
    text about label "About":
      [[ count(sum(max_over_time(cycles_total[30d])) by (session)) | precision=0 ]] session(s), [[ sum(max_over_time(cycles_total[30d])) | precision=0 ]] cycles in all, [[ avg(sum(max_over_time(cycles_total[30d])) by (session)) | precision=0 ]] a session.
    table by_session:
      label "Cycles by session"
      group_by: session
      column ran:
        query: sum(max_over_time(cycles_total[30d])) by (session)
        title: Cycles run
        precision: 0
      column b:
        query: max(max_over_time(cycles_total{phase="b"}[30d])) by (session)
        title: Cycles of b
        precision: 0
      column began:
        query: >-
          max(phase_started_ns{phase="b"}) by (session)
          - max(phase_ended_ns{phase="a"}) by (session)
        title: From the end of a to the start of b
        unit: ms
        precision: 0
    table crowded:
      label "No session laid out"
      group_by: phase
      column ran:
        query: max(max_over_time(cycles_total[30d])) by (session, phase)
        title: Cycles run
        precision: 0
"#;

/// Run [`PLAIN`] once for each `(session directory, params)`.
fn sessions(dir: &Path, runs: &[(&str, &[&str])]) {
    std::fs::write(dir.join("plain.yaml"), PLAIN).expect("write workload");
    for (session, params) in runs {
        let mut all = vec!["run", "workload=plain.yaml"];
        all.extend_from_slice(params);
        all.extend_from_slice(&["--session-path", session]);
        let output = nmbrs(dir, &all);
        assert!(output.status.success(), "{}", text(&output));
    }
}

/// Sessions whose series have the same labels are a row each, and an
/// expression that leaves `session` out covers them all.
#[test]
fn sessions_with_the_same_labels_are_itemized_and_aggregated() {
    let dir = sandbox("itemized");
    sessions(
        &dir,
        &[("sessions/one", &[]), ("sessions/two", &["cycles_b=90"])],
    );

    let output = nmbrs(
        &dir,
        &[
            "report",
            "all",
            "workload=plain.yaml",
            "--session-path",
            "sessions/one",
            "--session-path",
            "sessions/two",
            "--out",
            "rendered",
        ],
    );
    let printed = text(&output);
    assert!(output.status.success(), "{printed}");
    let rendered = std::fs::read_to_string(dir.join("rendered/summary.md")).expect("the report");

    assert_eq!(
        section(&rendered, "About"),
        ["2 session(s), 210 cycles in all, 105 a session."],
        "{rendered}"
    );
    let table = section(&rendered, "Cycles by session");
    for (row, expected) in [(2, ["one", "90", "60"]), (3, ["two", "120", "90"])] {
        let cells = cells(table[row]);
        assert_eq!(cells[..3], expected, "{rendered}");
        // Each session's phase times are its own: the second phase
        // began within a second of the first one's end, in the same
        // session. Two sessions' times read as one would be apart by
        // the time between the runs, or negative.
        let began: f64 = cells[3].replace(',', "").parse().expect("milliseconds");
        assert!((0.0..1000.0).contains(&began), "{rendered}");
    }

    // A table that lays out nothing to tell the sessions apart, under
    // an expression that keeps `session`, says so.
    assert!(
        printed.contains("table 'crowded' column `ran`")
            && printed.contains("aggregate it away, or name it in `group_by` or `pivot`"),
        "{printed}"
    );
    assert!(!printed.contains("reads as"), "{printed}");
}

/// Sessions kept under one directory name are still two sessions: the
/// second reads under a numbered name, the render says which, and Run
/// Details shows each session's name in the view.
#[test]
fn sessions_kept_under_one_name_are_read_apart() {
    let dir = sandbox("one-name");
    sessions(&dir, &[("p1/run", &[]), ("p2/run", &["cycles_b=120"])]);

    let output = nmbrs(
        &dir,
        &[
            "report",
            "all",
            "workload=plain.yaml",
            "--session-path",
            "p1/run",
            "--session-path",
            "p2/run",
            "--out",
            "rendered",
        ],
    );
    let printed = text(&output);
    assert!(output.status.success(), "{printed}");
    assert!(
        printed.contains(
            "session `run` of 'p2/run/metrics.db' reads as `run~2`: a session given before it \
             has that id"
        ),
        "{printed}"
    );
    let rendered = std::fs::read_to_string(dir.join("rendered/summary.md")).expect("the report");
    assert_eq!(
        section(&rendered, "About"),
        ["2 session(s), 240 cycles in all, 120 a session."],
        "{rendered}"
    );
    let table = section(&rendered, "Cycles by session");
    assert_eq!(cells(table[2])[..3], ["run", "90", "60"], "{rendered}");
    assert_eq!(cells(table[3])[..3], ["run~2", "150", "120"], "{rendered}");

    let details = section(&rendered, "Run Details");
    assert_eq!(cells(details[2])[0], "`run`", "{rendered}");
    assert_eq!(cells(details[3])[0], "`run~2`", "{rendered}");
}

/// `report table` over several dbs reads the same view: a stored table
/// has a row for each session, the activity table names the session in
/// each row, and neither leaves the sessions' working copies behind.
#[test]
fn the_table_command_reads_several_dbs_as_the_same_view() {
    let dir = sandbox("table-command");
    sessions(
        &dir,
        &[("sessions/one", &[]), ("sessions/two", &["cycles_b=90"])],
    );
    let both = [
        "--db",
        "sessions/one/metrics.db",
        "--db",
        "sessions/two/metrics.db",
    ];

    let mut stored = vec!["report", "table", "--name", "by_session"];
    stored.extend_from_slice(&both);
    let output = nmbrs(&dir, &stored);
    let printed = text(&output);
    assert!(output.status.success(), "{printed}");
    let rows: Vec<Vec<&str>> = printed
        .lines()
        .filter(|l| l.starts_with("| one") || l.starts_with("| two"))
        .map(cells)
        .collect();
    assert_eq!(rows.len(), 2, "{printed}");
    assert_eq!(rows[0][..3], ["one", "90", "60"], "{printed}");
    assert_eq!(rows[1][..3], ["two", "120", "90"], "{printed}");

    // The activity table: a row for each activity of each session,
    // which says whose it is.
    let mut activity = vec!["report", "table", "--name", "activity"];
    activity.extend_from_slice(&both);
    activity.push("details");
    let output = nmbrs(&dir, &activity);
    let printed = text(&output);
    assert!(output.status.success(), "{printed}");
    let cycles_of = |phase: &str, session: &str| -> Option<String> {
        printed
            .lines()
            .find(|l| {
                l.contains(&format!("phase={phase},")) && l.contains(&format!("session={session},"))
            })
            .map(|l| cells(l)[1].to_string())
    };
    assert_eq!(cycles_of("b", "one").as_deref(), Some("60"), "{printed}");
    assert_eq!(cycles_of("b", "two").as_deref(), Some("90"), "{printed}");
    assert_eq!(cycles_of("a", "two").as_deref(), Some("30"), "{printed}");

    // One db is one session, and its rows do not name it.
    let output = nmbrs(
        &dir,
        &[
            "report",
            "table",
            "--name",
            "activity",
            "--db",
            "sessions/one/metrics.db",
            "details",
        ],
    );
    let printed = text(&output);
    assert!(output.status.success(), "{printed}");
    assert!(!printed.contains("session="), "{printed}");

    // A table is stored in a session's db, and several were given.
    let mut create = vec!["report", "table", "--name", "kept", "--create"];
    create.extend_from_slice(&both);
    create.push("details");
    let output = nmbrs(&dir, &create);
    assert!(!output.status.success());
    assert!(
        text(&output).contains("--create stores a table in one session's db; 2 were given"),
        "{}",
        text(&output)
    );
}
