// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A report written for readers, rendered by the `nmbrs` binary from
//! the workload alone (SRD-116): its document, its prose, the values
//! it quotes, and tables laid out by key, across a label, and turned.
//!
//! Each test runs in its own directory under the test tmp dir.

use std::path::Path;

mod report_support;
use report_support::{cells, nmbrs, sandbox, section, text};

/// Two phases that run a known number of cycles each, and a report
/// that uses every part of the presentation grammar on them.
const WORKLOAD: &str = r#"
params:
  shown_name: "example"
scenarios:
  default: [a, b]
phases:
  a:
    adapter: stdout
    cycles: 30
    rate: 30
    ops:
      one:
        stmt: "a {{cycle}}"
  b:
    adapter: stdout
    cycles: 60
    rate: 60
    ops:
      one:
        stmt: "b {{cycle}}"
report:
  document:
    title: "Report for {shown_name}"
    subtitle: "[[ sum(max_over_time(cycles_total[30d])) | precision=0 ]] cycles in all"
    frame: minimal
    headings: plain
  reference: |
    # what each phase was asked to run
    expected_cycles{phase="a"} 30
    expected_cycles{phase="b"} 60
  intro: |
    text intro label "What ran":
      Two phases ran for {shown_name}.

      - Phase a ran [[ max(max_over_time(cycles_total{phase="a"}[30d])) | precision=0 unit=cycles ]].
      - table rows below are one per phase.
  tables: |
    table counts:
      label "Cycles by phase"
      group_by: phase
      key phase:
        title: Phase
        value b: Second
        value a: First
      column ran:
        query: max(max_over_time(cycles_total[30d])) by (phase)
        title: Cycles run
        unit: cycles
        precision: 0
      column expected:
        query: max(expected_cycles) by (phase)
        title: Cycles expected
        precision: 0
    table across:
      label "Across the phases"
      pivot: phase
      column ran:
        query: max(max_over_time(cycles_total[30d])) by (phase)
        title: "[phase]: cycles"
        precision: 0
    table turned:
      label "Turned"
      group_by: phase
      transpose: true
      column ran:
        query: max(max_over_time(cycles_total[30d])) by (phase)
        title: Cycles run
        precision: 0
        note: counted by the phase
      column share:
        query: max(max_over_time(cycles_total[30d])) by (phase) / max(expected_cycles) by (phase)
        title: Share of expected
        precision: 2
"#;

fn run(dir: &Path, session: &str, args: &[&str]) {
    std::fs::write(dir.join("workload.yaml"), WORKLOAD).expect("write workload");
    let mut all = vec!["run", "workload=workload.yaml"];
    all.extend_from_slice(args);
    all.extend_from_slice(&["--session-path", session]);
    let output = nmbrs(dir, &all);
    assert!(output.status.success(), "{}", text(&output));
}

fn report(dir: &Path, session: &str) -> String {
    std::fs::read_to_string(dir.join(session).join("summary.md")).expect("the session's report")
}

#[test]
fn a_run_writes_the_document_its_workload_declares() {
    let dir = sandbox("document");
    run(&dir, "sessions/s", &[]);
    let report = report(&dir, "sessions/s");

    // The title takes a param, the subtitle a value from the session,
    // and nothing nmbrs wrote stands between them and the content.
    assert!(
        report.starts_with("# Report for example\n\n90 cycles in all\n\n<a id=\"intro\"></a>\n"),
        "{report}"
    );
    // Plain headings, in declaration order, with Run Details last.
    let headings: Vec<&str> = report.lines().filter(|l| l.starts_with("## ")).collect();
    assert_eq!(
        headings,
        [
            "## What ran",
            "## Cycles by phase",
            "## Across the phases",
            "## Turned",
            "## Run Details"
        ],
        "{report}"
    );

    // Prose keeps its shape, and a line that opens with a word of the
    // report grammar is prose.
    assert_eq!(
        section(&report, "What ran"),
        [
            "Two phases ran for example.",
            "- Phase a ran 30 cycles.",
            "- table rows below are one per phase."
        ],
        "{report}"
    );
    assert!(report.contains("for example.\n\n- Phase a"), "{report}");

    // Rows named and ordered by their key; a reference beside a
    // measured column.
    let counts = section(&report, "Cycles by phase");
    assert_eq!(
        cells(counts[0]),
        ["Phase", "Cycles run (cycles)", "Cycles expected"]
    );
    assert_eq!(cells(counts[2]), ["Second", "60", "60"]);
    assert_eq!(cells(counts[3]), ["First", "30", "30"]);

    // A label laid across the table.
    let across = section(&report, "Across the phases");
    assert_eq!(cells(across[0]), ["a: cycles", "b: cycles"]);
    assert_eq!(cells(across[2]), ["30", "60"]);

    // Measures down the side, each with its own presentation, and a
    // ratio to a reference.
    let turned = section(&report, "Turned");
    assert_eq!(cells(turned[0]), ["Measure", "a", "b"]);
    assert_eq!(
        cells(turned[2]),
        ["Cycles run<br>counted by the phase", "30", "60"]
    );
    assert_eq!(cells(turned[3]), ["Share of expected", "1.00", "1.00"]);
}

/// A report is about a session: re-rendered from an edited workload
/// file it fills params with what the session ran with, unless the
/// command line gives another value.
#[test]
fn a_re_render_fills_params_from_the_session() {
    let dir = sandbox("rerender");
    run(&dir, "sessions/s", &["shown_name=other"]);
    assert!(report(&dir, "sessions/s").starts_with("# Report for other\n"));

    std::fs::write(
        dir.join("edited.yaml"),
        WORKLOAD.replace("title: \"Report for", "title: \"Edited report for"),
    )
    .unwrap();
    let output = nmbrs(
        &dir,
        &[
            "report",
            "all",
            "workload=edited.yaml",
            "--session",
            "sessions/s",
        ],
    );
    assert!(output.status.success(), "{}", text(&output));
    let rendered = report(&dir, "sessions/s");
    assert!(
        rendered.starts_with("# Edited report for other\n"),
        "{rendered}"
    );
    assert!(rendered.contains("Two phases ran for other."), "{rendered}");
    // Rendering again adds nothing: one of each section, in order.
    assert_eq!(rendered.matches("## Run Details").count(), 1, "{rendered}");
    assert_eq!(
        rendered.matches("## Cycles by phase").count(),
        1,
        "{rendered}"
    );

    let output = nmbrs(
        &dir,
        &[
            "report",
            "all",
            "workload=edited.yaml",
            "shown_name=third",
            "--session",
            "sessions/s",
        ],
    );
    assert!(output.status.success(), "{}", text(&output));
    assert!(report(&dir, "sessions/s").starts_with("# Edited report for third\n"));
}

/// The session stores the whole report: rendered again with no
/// workload file, it is the same document.
#[test]
fn a_session_renders_its_report_again_by_itself() {
    let dir = sandbox("stored");
    run(&dir, "sessions/s", &[]);
    let first = report(&dir, "sessions/s");
    std::fs::remove_file(dir.join("workload.yaml")).unwrap();
    let output = nmbrs(&dir, &["report", "all", "--session", "sessions/s"]);
    assert!(output.status.success(), "{}", text(&output));
    assert_eq!(report(&dir, "sessions/s"), first);
}

/// A value quoted in prose is one value. An expression that yields
/// several fails its item, by name, and the rest of the report
/// renders.
#[test]
fn a_quoted_value_that_is_several_fails_its_item_alone() {
    let dir = sandbox("several");
    run(&dir, "sessions/s", &[]);
    std::fs::write(
        dir.join("edited.yaml"),
        WORKLOAD.replace(
            "[[ max(max_over_time(cycles_total{phase=\"a\"}[30d])) | precision=0 unit=cycles ]]",
            "[[ max(max_over_time(cycles_total[30d])) by (phase) ]]",
        ),
    )
    .unwrap();
    let output = nmbrs(
        &dir,
        &[
            "report",
            "all",
            "workload=edited.yaml",
            "--session",
            "sessions/s",
        ],
    );
    let printed = text(&output);
    assert!(!output.status.success(), "{printed}");
    assert!(printed.contains("text 'intro'"), "{printed}");
    assert!(printed.contains("yields 2 series"), "{printed}");
    assert!(
        printed.contains("{phase=\"a\"}") && printed.contains("{phase=\"b\"}"),
        "{printed}"
    );
    // The tables rendered.
    assert!(report(&dir, "sessions/s").contains("## Cycles by phase"));
}

/// A workload whose report cannot be parsed is refused when it loads,
/// with the place and the directives that would be accepted.
#[test]
fn a_report_that_does_not_parse_stops_the_run_before_it_starts() {
    let dir = sandbox("refused");
    let cases = [
        (
            "        title: Cycles expected\n",
            "        heading: Cycles expected\n",
            "`heading` is not a field",
        ),
        (
            "      pivot: phase\n",
            "      pivot: phase\n      group_by: phase\n",
            "both",
        ),
        (
            "    frame: minimal\n",
            "    frame: boxed\n",
            "session, minimal, none",
        ),
        (
            "    expected_cycles{phase=\"b\"} 60\n",
            "    expected_cycles{phase=b} 60\n",
            "report.reference: line 3",
        ),
    ];
    for (n, (replace, with, expect)) in cases.into_iter().enumerate() {
        assert!(WORKLOAD.contains(replace), "{replace}");
        std::fs::write(dir.join("bad.yaml"), WORKLOAD.replace(replace, with)).unwrap();
        // A refused run still opens its session, so each case has its own.
        let session = format!("sessions/bad{n}");
        let output = nmbrs(
            &dir,
            &["run", "workload=bad.yaml", "--session-path", &session],
        );
        let printed = text(&output);
        assert!(!output.status.success(), "{printed}");
        assert!(printed.contains(expect), "wanted `{expect}` in:\n{printed}");
        assert!(!dir.join(&session).join("summary.md").exists(), "{printed}");
    }
}
