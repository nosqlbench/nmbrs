// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! One report over several sessions, rendered by the `nmbrs` binary
//! into a directory of its own (SRD-116 §13): what differs between
//! the sessions is a label, the render reads copies and leaves the
//! sessions alone, and a file with a title of its own is not failed
//! by a per-run title it never draws.
//!
//! Each test runs in its own directory under the test tmp dir.

use std::path::Path;

mod report_support;
use report_support::{cells, nmbrs, sandbox, section, text};

/// A workload whose one run carries a label naming its dataset, so
/// that several runs of it can be told apart in one report.
const LABELLED: &str = r#"
params:
  ds: "small"
  cycles_b: "60"
scenarios:
  default:
    - for: "dataset in {ds}"
      phases:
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
    title: "Cycles by dataset"
    frame: minimal
    headings: plain
  reference: |
    expected_total{dataset="small"} 90
    expected_total{dataset="large"} 120
  body: |
    text about label "About":
      [[ count(sum(max_over_time(cycles_total[30d])) by (dataset)) | precision=0 ]] dataset(s) are shown.
    text named label "The dataset":
      This run used {ds}.
    table by_dataset:
      label "Cycles by dataset"
      group_by: dataset
      key dataset:
        title: Dataset
        value small: Small
        value large: Large
      column ran:
        query: sum(max_over_time(cycles_total[30d])) by (dataset)
        title: Cycles run
        precision: 0
      column expected:
        query: max(expected_total) by (dataset)
        title: Cycles expected
        precision: 0
"#;

/// Run [`LABELLED`] as the sessions `sessions/one` and `sessions/two`,
/// a different dataset each.
fn two_labelled_sessions(dir: &Path) {
    std::fs::write(dir.join("labelled.yaml"), LABELLED).expect("write workload");
    for (session, params) in [
        ("sessions/one", &[][..]),
        ("sessions/two", &["ds=large", "cycles_b=90"][..]),
    ] {
        let mut all = vec!["run", "workload=labelled.yaml"];
        all.extend_from_slice(params);
        all.extend_from_slice(&["--session-path", session]);
        let output = nmbrs(dir, &all);
        assert!(output.status.success(), "{}", text(&output));
    }
}

/// Every file of a directory with its size and when it was last
/// written: what a render that leaves the directory alone leaves
/// unchanged.
fn state_of(dir: &Path) -> Vec<(String, u64, std::time::SystemTime)> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let meta = entry.metadata().unwrap();
            (
                entry.file_name().to_string_lossy().into_owned(),
                meta.len(),
                meta.modified().unwrap(),
            )
        })
        .collect();
    files.sort();
    files
}

/// Several sessions render as one report into a directory of their
/// own: a row for each session from the one declaration, each
/// session's facts in Run Details, and nothing written into or beside
/// a session.
#[test]
fn several_sessions_render_together_into_their_own_directory() {
    let dir = sandbox("several");
    two_labelled_sessions(&dir);
    let before = (
        state_of(&dir.join("sessions/one")),
        state_of(&dir.join("sessions/two")),
    );

    // Into no session: without a directory of its own the render is
    // refused.
    let both = [
        "--session-path",
        "sessions/one",
        "--session-path",
        "sessions/two",
    ];
    let mut refused = vec!["report", "all"];
    refused.extend_from_slice(&both);
    let output = nmbrs(&dir, &refused);
    assert!(!output.status.success());
    assert!(
        text(&output).contains("add --out <dir>"),
        "{}",
        text(&output)
    );

    let mut together = vec!["report", "all", "workload=labelled.yaml"];
    together.extend_from_slice(&both);
    together.extend_from_slice(&["--out", "rendered"]);
    let output = nmbrs(&dir, &together);
    let printed = text(&output);
    let rendered = std::fs::read_to_string(dir.join("rendered/summary.md")).expect("the report");

    // The one item that reads a param the sessions disagree about
    // fails by name; the rest render.
    assert!(!output.status.success(), "{printed}");
    assert!(
        printed
            .contains("text 'named': param `ds` differs between the sessions (`small`, `large`)"),
        "{printed}"
    );
    assert!(!rendered.contains("## The dataset"), "{rendered}");
    assert_eq!(
        section(&rendered, "About"),
        ["2 dataset(s) are shown."],
        "{rendered}"
    );

    let table = section(&rendered, "Cycles by dataset");
    assert_eq!(cells(table[2]), ["Small", "90", "90"], "{rendered}");
    assert_eq!(cells(table[3]), ["Large", "120", "120"], "{rendered}");

    let details = section(&rendered, "Run Details");
    assert_eq!(cells(details[0])[0], "Session", "{rendered}");
    assert_eq!(cells(details[2])[0], "`one`", "{rendered}");
    assert_eq!(cells(details[3])[0], "`two`", "{rendered}");

    assert_eq!(
        (
            state_of(&dir.join("sessions/one")),
            state_of(&dir.join("sessions/two"))
        ),
        before,
        "a render with --out reads the sessions and writes nothing to them"
    );

    // A value on the command line is one value: the item renders.
    let mut settled = vec!["report", "all", "workload=labelled.yaml", "ds=both"];
    settled.extend_from_slice(&both);
    settled.extend_from_slice(&["--out", "settled"]);
    let output = nmbrs(&dir, &settled);
    assert!(output.status.success(), "{}", text(&output));
    let rendered = std::fs::read_to_string(dir.join("settled/summary.md")).unwrap();
    assert_eq!(
        section(&rendered, "The dataset"),
        ["This run used both."],
        "{rendered}"
    );
}

/// One session rendered with `--out` is the session's own report,
/// written elsewhere, from what the session stored.
#[test]
fn an_out_directory_takes_one_sessions_report_and_leaves_the_session_alone() {
    let dir = sandbox("out");
    two_labelled_sessions(&dir);
    let own = std::fs::read_to_string(dir.join("sessions/two/summary.md"))
        .expect("the session's own report");
    let before = state_of(&dir.join("sessions/two"));

    let output = nmbrs(
        &dir,
        &[
            "report",
            "all",
            "--session-path",
            "sessions/two",
            "--out",
            "elsewhere",
        ],
    );
    assert!(output.status.success(), "{}", text(&output));
    assert_eq!(
        std::fs::read_to_string(dir.join("elsewhere/summary.md")).unwrap(),
        own
    );
    assert!(dir.join("elsewhere/by_dataset_table.md").exists());
    assert_eq!(state_of(&dir.join("sessions/two")), before);

    // Listing renders nothing, so it has nowhere to write.
    let output = nmbrs(
        &dir,
        &["report", "--session-path", "sessions/two", "--out", "x"],
    );
    assert!(!output.status.success());
    assert!(
        text(&output).contains("--out applies to rendering"),
        "{}",
        text(&output)
    );
    assert!(!dir.join("x").exists());
}

/// A workload whose page is titled for its own run, with a roll-up
/// file beside it that is titled by its own label and reads nothing
/// a run's params say.
const ROLLED_UP: &str = r#"
params:
  ds: "small"
scenarios:
  default:
    - for: "dataset in {ds}"
      phases:
        - for: "depth in 3, 9"
          phases:
            - probe
phases:
  probe:
    adapter: stdout
    cycles: "{depth}0"
    rate: 90
    ops:
      one:
        stmt: "p"
report:
  document:
    title: "Probes of {ds}"
    frame: none
    headings: plain
  reference: |
    expected_total{dataset="small"} 120
    expected_total{dataset="large"} 120
    expected_total{dataset="huge"} 500
  page: |
    table by_depth:
      label "Cycles by depth"
      group_by: depth
      query: ran: sum(max_over_time(cycles_total[30d])) by (depth)
  rollup: |
    file rollup.md label 'Every dataset'
    table rollup_cycles:
      label "Cycles, a row for each dataset"
      group_by: dataset
      column ran:
        query: >-
          sum(max_over_time(cycles_total[30d]))
            by (dataset)
        title: Cycles run
        precision: 0
      column expected:
        query: >-
          max(expected_total) by (dataset)
          and on (dataset) sum(max_over_time(cycles_total[30d])) by (dataset)
        title: Cycles expected
        precision: 0
      column longest:
        query: >-
          max(label_value(
            topk(1, max(max_over_time(cycles_total[30d])) by (dataset, depth)) by (dataset),
            "depth")) by (dataset)
        title: Depth of the longest step
        precision: 0
      column between:
        query: >-
          max(phase_started_ns{depth="9"}) by (dataset)
          - max(phase_ended_ns{depth="3"}) by (dataset)
        title: Between the two steps
        unit: ms
        precision: 0
      column both:
        query: >-
          sum(phase_duration_ns) by (dataset)
          - sum(phase_ended_ns - phase_started_ns) by (dataset)
        title: A phase's length less its end minus its start
        unit: ns
        precision: 0
"#;

/// A roll-up over several sessions: its file has a title of its own,
/// so the per-run title, which the sessions disagree about, fails
/// only a render that draws it. The table reads a folded expression,
/// a reference joined to the rows that were measured, and a label
/// read as a figure.
#[test]
fn a_roll_up_file_is_rendered_over_sessions_whose_own_titles_differ() {
    let dir = sandbox("rollup");
    std::fs::write(dir.join("rolled.yaml"), ROLLED_UP).expect("write workload");
    for (session, params) in [
        ("sessions/one", &[][..]),
        ("sessions/two", &["ds=large"][..]),
    ] {
        let mut all = vec!["run", "workload=rolled.yaml"];
        all.extend_from_slice(params);
        all.extend_from_slice(&["--session-path", session]);
        let output = nmbrs(&dir, &all);
        assert!(output.status.success(), "{}", text(&output));
    }
    let both = [
        "--session-path",
        "sessions/one",
        "--session-path",
        "sessions/two",
    ];

    let mut rollup = vec!["report", "rollup_*", "workload=rolled.yaml"];
    rollup.extend_from_slice(&both);
    rollup.extend_from_slice(&["--out", "rolled"]);
    let output = nmbrs(&dir, &rollup);
    assert!(output.status.success(), "{}", text(&output));
    let rendered = std::fs::read_to_string(dir.join("rolled/rollup.md")).expect("the roll-up");
    assert_eq!(
        rendered.lines().next(),
        Some("# Every dataset"),
        "{rendered}"
    );
    let table = section(&rendered, "Cycles, a row for each dataset");
    // The reference holds a dataset no session ran; it draws no row.
    assert_eq!(table.len(), 4, "{rendered}");
    // Each session's phase times came with it (SRD-116 §15): the
    // second step began within a second of the first one's end, and a
    // phase's length is its end less its start, to within what a
    // moment counted in nanoseconds since 1970 keeps as a float.
    for (row, dataset) in [(2, "large"), (3, "small")] {
        let cells = cells(table[row]);
        assert_eq!(cells[..4], [dataset, "120", "120", "9"], "{rendered}");
        let between: f64 = cells[4].replace(',', "").parse().expect("milliseconds");
        assert!((0.0..1000.0).contains(&between), "{rendered}");
        let apart: f64 = cells[5].replace(',', "").parse().expect("nanoseconds");
        assert!(apart.abs() < 1024.0, "{rendered}");
    }
    assert!(
        table[0].contains("Between the two steps (ms)"),
        "{rendered}"
    );

    // The run's own page is titled with a param the sessions disagree
    // about, and a render that writes it says so.
    let mut all = vec!["report", "all", "workload=rolled.yaml"];
    all.extend_from_slice(&both);
    all.extend_from_slice(&["--out", "everything"]);
    let output = nmbrs(&dir, &all);
    let printed = text(&output);
    assert!(!output.status.success(), "{printed}");
    assert!(
        printed.contains(
            "the document's title: param `ds` differs between the sessions (`small`, `large`)"
        ),
        "{printed}"
    );

    // A word no renderer reads is refused before anything is read
    // or written.
    let mut stray = vec!["report", "all", "workload=rolled.yaml"];
    stray.extend_from_slice(&both);
    stray.extend_from_slice(&["--out", "nowhere", "sessions/three"]);
    let output = nmbrs(&dir, &stray);
    assert!(!output.status.success());
    assert!(
        text(&output).contains("unexpected argument 'sessions/three'"),
        "{}",
        text(&output)
    );
    assert!(!dir.join("nowhere").exists());
}
