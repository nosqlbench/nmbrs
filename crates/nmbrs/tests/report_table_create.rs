// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A table stored in a session with `report table --name <NAME>
//! --create <spec>` is an item of the session's report (SRD-64).
//!
//! It is placed after the items the report declares, and every form of
//! the report command shows the same set: the listing, `report all`,
//! `report table all`, `report table <NAME>` and the table renderer's
//! own flags. Its name may not be one the report already has an item
//! under.
//!
//! Each test runs in its own directory under the test tmp dir.

use std::path::Path;

mod report_support;
use report_support::{nmbrs, sandbox, text};

/// A workload whose report declares one table, `declared`.
const WORKLOAD: &str = r#"
scenarios:
  default:
    - a
phases:
  a:
    adapter: stdout
    cycles: 5
    ops:
      one:
        stmt: "a"
report:
  body: |
    table declared:
      label "Cycles"
      column ran:
        query: sum(max_over_time(cycles_total[30d]))
        title: Cycles run
        precision: 0
"#;

const DB: &str = "sessions/one/metrics.db";

/// Run the workload once, as the session `sessions/one`.
fn session(dir: &Path) {
    std::fs::write(dir.join("w.yaml"), WORKLOAD).expect("write workload");
    let run = nmbrs(
        dir,
        &["run", "workload=w.yaml", "--session-path", "sessions/one"],
    );
    assert!(run.status.success(), "{}", text(&run));
}

#[test]
fn a_table_stored_with_create_is_read_back_by_its_name() {
    let dir = sandbox("table-create");
    session(&dir);

    let created = nmbrs(
        &dir,
        &[
            "report", "table", "--name", "kept", "--create", "--db", DB, "*",
        ],
    );
    let printed = text(&created);
    assert!(created.status.success(), "{printed}");
    assert!(printed.contains("created: summary.kept"), "{printed}");

    // By its name, with no spec: the stored one is the one rendered.
    let replayed = nmbrs(&dir, &["report", "table", "--name", "kept", "--db", DB]);
    let printed = text(&replayed);
    assert!(replayed.status.success(), "{printed}");
    assert!(printed.contains("phase=a"), "{printed}");

    // Listed beside the table the report declares.
    let listed = nmbrs(&dir, &["report", "table", "--db", DB]);
    let printed = text(&listed);
    assert!(printed.contains("Available:"), "{printed}");
    let names: Vec<&str> = printed
        .lines()
        .skip_while(|line| !line.starts_with("Available:"))
        .skip(1)
        .take_while(|line| !line.trim().is_empty())
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    assert_eq!(names, ["declared", "kept"], "{printed}");
}

#[test]
fn create_refuses_a_name_the_report_declares() {
    let dir = sandbox("table-create-declared");
    session(&dir);

    let refused = nmbrs(
        &dir,
        &[
            "report", "table", "--name", "declared", "--create", "--db", DB, "*",
        ],
    );
    let printed = text(&refused);
    assert!(!refused.status.success(), "{printed}");
    assert!(
        printed.contains("already has an item 'declared'"),
        "{printed}"
    );

    // Nothing was stored under the name: the report's table is still
    // the one of that name, and no note says another was found.
    let rendered = nmbrs(&dir, &["report", "table", "--name", "declared", "--db", DB]);
    let printed = text(&rendered);
    assert!(rendered.status.success(), "{printed}");
    // The declared column's heading, which is drawn over two lines.
    assert!(printed.contains("| Cycles |"), "{printed}");
    assert!(
        !printed.contains("stored in the session with --create"),
        "{printed}"
    );
}

/// Store the table `kept` in the session.
fn keep(dir: &Path) {
    let created = nmbrs(
        dir,
        &[
            "report", "table", "--name", "kept", "--create", "--db", DB, "*",
        ],
    );
    assert!(created.status.success(), "{}", text(&created));
}

/// The second line of the declared table's heading ("Cycles run",
/// drawn over two lines), which the stored table does not have, and a
/// row of the stored table.
const DECLARED: &str = "| run ";
const KEPT: &str = "phase=a";

#[test]
fn a_stored_table_is_an_item_of_the_report_after_the_declared_ones() {
    let dir = sandbox("table-create-item");
    session(&dir);
    keep(&dir);

    let listed = nmbrs(&dir, &["report", "list", "--db", DB]);
    let printed = text(&listed);
    assert!(listed.status.success(), "{printed}");
    assert!(printed.contains("2 item(s) resolved"), "{printed}");
    assert!(
        printed.contains("1 of them table(s) stored in the session with --create"),
        "{printed}"
    );
    // The declared table keeps its figure number; the stored one takes
    // the next.
    let figure = |name: &str| -> Option<String> {
        printed
            .lines()
            .find(|line| line.split_whitespace().nth(2) == Some(name))
            .and_then(|line| line.split_whitespace().next().map(str::to_string))
    };
    assert_eq!(figure("declared").as_deref(), Some("1"), "{printed}");
    assert_eq!(figure("kept").as_deref(), Some("2"), "{printed}");
    let kept_line = printed
        .lines()
        .find(|line| line.split_whitespace().nth(2) == Some("kept"))
        .unwrap_or_default();
    assert!(
        kept_line.contains("stored in the session with --create"),
        "{printed}"
    );
}

#[test]
fn every_form_of_the_command_shows_the_same_tables() {
    let dir = sandbox("table-create-forms");
    session(&dir);
    keep(&dir);

    // Each form that asks for every table renders both.
    for form in [
        vec!["report", "all", "--db", DB],
        vec!["report", "table", "all", "--db", DB],
        vec!["report", "table", "--db", DB, "all"],
    ] {
        let rendered = nmbrs(&dir, &form);
        let printed = text(&rendered);
        assert!(rendered.status.success(), "{form:?}: {printed}");
        assert!(printed.contains(DECLARED), "{form:?}: {printed}");
        assert!(printed.contains(KEPT), "{form:?}: {printed}");
    }

    // Each form that names the stored table renders it alone.
    for form in [
        vec!["report", "table", "kept", "--db", DB],
        vec!["report", "kept", "--db", DB],
        vec!["report", "table", "--name", "kept", "--db", DB],
        vec!["report", "figure", "2", "--db", DB],
    ] {
        let rendered = nmbrs(&dir, &form);
        let printed = text(&rendered);
        assert!(rendered.status.success(), "{form:?}: {printed}");
        assert!(printed.contains(KEPT), "{form:?}: {printed}");
        assert!(!printed.contains(DECLARED), "{form:?}: {printed}");
    }
}

/// A workload file named on the command line is another source of the
/// report's items. The session's stored tables follow those too.
#[test]
fn a_stored_table_follows_the_items_of_a_named_workload_file() {
    let dir = sandbox("table-create-workload");
    session(&dir);
    keep(&dir);

    let listed = nmbrs(&dir, &["report", "list", "workload=w.yaml", "--db", DB]);
    let printed = text(&listed);
    assert!(listed.status.success(), "{printed}");
    assert!(printed.contains("resolved from workload yaml"), "{printed}");
    let names: Vec<&str> = printed
        .lines()
        .filter(|line| line.contains(" table "))
        .filter_map(|line| line.split_whitespace().nth(2))
        .collect();
    assert_eq!(names, ["declared", "kept"], "{printed}");
}

/// A session whose workload declares no report has its stored tables
/// for a report.
#[test]
fn a_session_with_no_report_has_its_stored_tables() {
    let dir = sandbox("table-create-bare");
    let bare = WORKLOAD
        .split("report:")
        .next()
        .expect("the workload ahead of its report");
    std::fs::write(dir.join("w.yaml"), bare).expect("write workload");
    let run = nmbrs(
        &dir,
        &["run", "workload=w.yaml", "--session-path", "sessions/one"],
    );
    assert!(run.status.success(), "{}", text(&run));
    keep(&dir);

    let rendered = nmbrs(&dir, &["report", "table", "kept", "--db", DB]);
    let printed = text(&rendered);
    assert!(rendered.status.success(), "{printed}");
    assert!(printed.contains(KEPT), "{printed}");

    let listed = nmbrs(&dir, &["report", "list", "--db", DB]);
    let printed = text(&listed);
    assert!(
        printed
            .lines()
            .any(|line| line.split_whitespace().nth(2) == Some("kept")),
        "{printed}"
    );

    // The report made for such a session has tables of its own, which
    // the workload did not declare. Both forms of the table command
    // show those and the stored one: the same set.
    let of_the_report: Vec<String> = printed
        .lines()
        .filter(|line| line.split_whitespace().nth(3) == Some("table"))
        .filter_map(|line| line.split_whitespace().nth(2).map(str::to_string))
        .collect();
    assert!(of_the_report.len() > 1, "{printed}");
    assert_eq!(of_the_report.last().map(String::as_str), Some("kept"));

    let by_flags = nmbrs(&dir, &["report", "table", "--db", DB]);
    let printed = text(&by_flags);
    let available: Vec<String> = printed
        .lines()
        .skip_while(|line| !line.starts_with("Available:"))
        .skip(1)
        .take_while(|line| !line.trim().is_empty())
        .filter_map(|line| line.split_whitespace().next().map(str::to_string))
        .collect();
    assert_eq!(available, of_the_report, "{printed}");
}
