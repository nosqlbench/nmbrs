// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! One phase per coordinate in an `optimize:` search (SRD-86 §4).
//!
//! The example `optimizer/proposed_again.yaml` is a numeric search
//! over a coarse grid, which proposes one coordinate more than once.
//! The phase runs once for each coordinate: a coordinate proposed
//! again is answered from the objective measured the first time, so
//! no run is recorded under an identity another run has.
//!
//! The test runs in its own directory under the test tmp dir.

use std::collections::BTreeMap;

mod report_support;
use report_support::{nmbrs, sandbox, text};

#[test]
fn a_coordinate_proposed_again_is_not_run_again() {
    let dir = sandbox("optimizer-proposed-again");
    let workload = format!(
        "workload={}/examples/workloads/optimizer/proposed_again.yaml",
        env!("CARGO_MANIFEST_DIR")
    );
    let run = nmbrs(&dir, &["run", &workload, "--session-path", "sessions/one"]);
    let printed = text(&run);
    assert!(run.status.success(), "{printed}");

    // The search did propose a coordinate again, and said what it did.
    assert!(
        printed.contains("was evaluated before") && printed.contains("answered from the record"),
        "{printed}"
    );

    // Each coordinate's phase ran once: one `probe` line for each.
    let mut probes: BTreeMap<&str, usize> = BTreeMap::new();
    for line in printed.lines().filter(|line| line.starts_with("probe ef=")) {
        *probes.entry(line).or_default() += 1;
    }
    assert!(probes.len() > 1, "{printed}");
    assert!(
        probes.values().all(|&times| times == 1),
        "a coordinate's phase ran more than once: {probes:?}"
    );

    // And one outcome row for each run.
    let db = dir.join("sessions/one/metrics.db");
    let conn =
        rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("open the session's store");
    let outcomes: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM phase_outcomes WHERE phase_name = 'search'",
            [],
            |row| row.get(0),
        )
        .expect("count the outcome rows");
    assert_eq!(outcomes as usize, probes.len(), "{printed}");
}
