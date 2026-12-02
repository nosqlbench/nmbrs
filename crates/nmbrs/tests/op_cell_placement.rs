// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! An op's `cell:` places the op's own measurements by dimension
//! (SRD-115 §4.4), end to end from YAML.
//!
//! A metric's `cell:` places one declared metric
//! (`metric_dimensions.rs`). An op's places what the runtime measures
//! of the op itself: here its service time, one series per coordinate
//! under the op's own labels, beside the phase total, which is
//! unchanged.

use std::path::Path;
use std::process::Command;

/// Run `body` as a workload on the stdout adapter in `dir`;
/// `(session directory name, stdout+stderr)`.
fn run(dir: &Path, body: &str) -> (&'static str, String) {
    std::fs::write(dir.join("w.yaml"), body).expect("write workload");
    let out = Command::new(env!("CARGO_BIN_EXE_nmbrs"))
        .args(["run", "workload=w.yaml", "adapter=stdout", "tui=off"])
        .args(["--session-path", "session"])
        .current_dir(dir)
        .output()
        .expect("spawn nmbrs");
    (
        "session",
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

fn sandbox() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("op-cell-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("a run directory")
}

/// The series of `family` in the session's metrics store, one per line.
fn series(dir: &Path, session: &str, family: &str) -> Vec<String> {
    let out = Command::new(env!("CARGO_BIN_EXE_nmbrs"))
        .args(["metrics", "query", family, "--session-path", session])
        .current_dir(dir)
        .output()
        .expect("spawn nmbrs metrics query");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|line| line.starts_with(family))
        .map(str::to_string)
        .collect()
}

/// The count a series line ends with (`… = 3`).
fn count(line: &str) -> u64 {
    line.rsplit_once("= ")
        .and_then(|(_, n)| n.trim().parse().ok())
        .unwrap_or_else(|| panic!("no count in: {line}"))
}

const PLACED: &str = r#"
params:
  adapter: stdout
phases:
  t:
    cycles: 6
    concurrency: 1
    dimensions:
      tier: str
    ops:
      probe:
        bindings: |
          tier_name := if(cycle % 3 == 0, "third", "other")
        cell: { tier: tier_name }
        stmt: "c={cycle} tier={tier_name}"
"#;

/// Each coordinate has its own service-time series carrying the op's
/// labels and the dimension; the cycles divide among them; the phase
/// total still counts every cycle.
#[test]
fn service_time_is_recorded_per_cell_beside_the_phase_total() {
    let dir = sandbox();
    let (session, out) = run(dir.path(), PLACED);
    assert!(
        out.contains("tier=third") && out.contains("tier=other"),
        "both coordinates must occur:\n{out}"
    );
    let all = series(dir.path(), session, "cycles_servicetime");
    let cell = |tier: &str| {
        all.iter()
            .find(|line| line.contains(&format!("tier=\"{tier}\"")))
            .unwrap_or_else(|| panic!("no series for tier {tier}:\n{all:#?}"))
    };
    for tier in ["third", "other"] {
        assert!(cell(tier).contains("op=\"probe\""), "{}", cell(tier));
    }
    assert_eq!(count(cell("third")), 2);
    assert_eq!(count(cell("other")), 4);
    let total = all
        .iter()
        .find(|line| !line.contains("tier=") && !line.contains("op="))
        .unwrap_or_else(|| panic!("no phase total:\n{all:#?}"));
    assert_eq!(count(total), 6);
}

/// An op may place only by a dimension its phase declares, and the
/// refusal names the op and the declared set.
#[test]
fn an_op_cell_over_an_undeclared_dimension_is_refused_at_load() {
    let dir = sandbox();
    let (_, out) = run(
        dir.path(),
        &PLACED.replace("cell: { tier: tier_name }", "cell: { shard: tier_name }"),
    );
    assert!(
        out.contains("op 'probe'") && out.contains("'shard' is not declared"),
        "{out}"
    );
    assert!(out.contains("declared here: tier"), "{out}");
    assert!(!out.contains("c=0"), "no cycle may run:\n{out}");
}

/// A coordinate is a label value, so one that is not text is refused
/// when the cycle reads it, not rendered.
#[test]
fn an_op_coordinate_that_is_not_text_is_refused() {
    let dir = sandbox();
    let (_, out) = run(
        dir.path(),
        &PLACED.replace(
            "tier_name := if(cycle % 3 == 0, \"third\", \"other\")",
            "tier_name := cycle % 3",
        ),
    );
    assert!(
        out.contains("op_cell_not_a_string") || out.contains("non-string"),
        "{out}"
    );
}
