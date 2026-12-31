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
//! Each coordinate that ran has nodes of its own in the plan tree,
//! under the search's header (SRD-86 A12), so the run's count of
//! phases is the count of coordinates that ran. The plan itself lists
//! no coordinate: a dry run shows the header alone.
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

    // The run counts a phase for each coordinate that ran.
    let ran = probes.len();
    assert!(
        printed.contains(&format!(
            "phases:  {ran} completed, 0 failed, 0 not run (of {ran} total)"
        )),
        "{printed}"
    );

    // And the plan tree holds each under the search's header: a scope
    // named by the coordinate, with the phase under it.
    let tree = std::fs::read_to_string(dir.join("sessions/one/scenario_tree.txt"))
        .expect("the run's scenario tree");
    let lines: Vec<&str> = tree.lines().collect();
    assert!(lines[0].contains("search · nelder_mead"), "{tree}");
    let depth = |line: &str| line.len() - line.trim_start().len();
    let evaluations: Vec<(&str, &str)> = lines[1..]
        .chunks(2)
        .map(|pair| (pair[0], pair[1]))
        .collect();
    assert_eq!(evaluations.len(), ran, "{tree}");
    for (scope, phase) in &evaluations {
        assert_eq!(depth(scope), depth(lines[0]) + 1, "{tree}");
        assert_eq!(depth(phase), depth(scope) + 1, "{tree}");
        let coordinate = scope.trim_start().trim_start_matches('·').trim();
        assert!(
            probes.contains_key(format!("probe {coordinate}").as_str()),
            "no probe ran at '{coordinate}': {tree}"
        );
        assert!(phase.contains("[ok]") && phase.contains("search"), "{tree}");
    }
    let mut coordinates: Vec<&str> = evaluations.iter().map(|(scope, _)| scope.trim()).collect();
    coordinates.sort_unstable();
    coordinates.dedup();
    assert_eq!(coordinates.len(), ran, "a coordinate has two nodes: {tree}");
}

/// The plan of a search is its header. A structural dry run reaches no
/// coordinate, so it shows the header and no phase under it.
#[test]
fn a_dry_run_of_a_search_shows_its_header_and_no_coordinate() {
    let dir = sandbox("optimizer-dry-run");
    let workload = format!(
        "workload={}/examples/workloads/optimizer/proposed_again.yaml",
        env!("CARGO_MANIFEST_DIR")
    );
    let run = nmbrs(
        &dir,
        &[
            "run",
            &workload,
            "dryrun=phase",
            "--session-path",
            "sessions/dry",
        ],
    );
    let printed = text(&run);
    assert!(run.status.success(), "{printed}");
    assert!(printed.contains("phases:  none executed"), "{printed}");
    assert!(!printed.contains("probe ef="), "{printed}");

    let tree = std::fs::read_to_string(dir.join("sessions/dry/scenario_tree.txt"))
        .expect("the dry run's scenario tree");
    let lines: Vec<&str> = tree.lines().collect();
    assert_eq!(lines.len(), 1, "{tree}");
    assert!(lines[0].contains("search · nelder_mead"), "{tree}");
    assert!(lines[0].contains("≤14 evals"), "{tree}");
}
