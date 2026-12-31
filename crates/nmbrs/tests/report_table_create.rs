// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A table stored in a session with `report table --name <NAME>
//! --create <spec>` is read back by its name (SRD-64).
//!
//! The table is the session's own, beside the tables its report
//! declares: it is rendered by `--name`, listed with the rest, and its
//! name may not be one the report already declares.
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
        printed.contains("already declares a table 'declared'"),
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
