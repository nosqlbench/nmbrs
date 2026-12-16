// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Every auto-discovered workload the crate ships (examples, bundled
//! workloads, drivers) as its OWN named test.
//!
//! `harness = false`: this target speaks libtest's protocol through
//! `libtest-mimic`, so the discovery that used to live inside one 26-second
//! test (`example_workloads_in_process`) becomes one `Trial` per workload —
//! `nextest list` names them individually, `nextest run` schedules them in
//! the general mix, and a single failing workload is a single failing test
//! with its own output instead of a needle in a sweep summary.
//!
//! Each trial runs the REAL `nmbrs check workload=<file>` as a subprocess in
//! its own sandbox cwd. That is deliberately the same command the CI gate is
//! defined against ("gates exactly what `nmbrs check workload=examples`
//! checks") — same discovery of `#@ expect` rules, same run semantics, same
//! verifier. Process-per-test also dissolves the sweep's session-param
//! grouping constraint: that grouping existed only because executions SHARED
//! sessions in one process, and here every workload gets its own process and
//! its own session by construction.
//!
//! The shared-session concurrency property the old sweep also exercised is
//! not lost — it is the entire subject of `example_workloads_concurrent.rs`.

use std::path::PathBuf;

use libtest_mimic::{Arguments, Failed, Trial};

fn repo_root() -> PathBuf {
    // CARGO_MANIFEST_DIR = <repo>/crates/nmbrs for this crate's test targets.
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("nmbrs crate lives in crates/")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

/// A `$VECTORDATA_HOME` under `sandbox` whose one catalog names the two
/// fixture datasets by the placeholder names the bundled workloads
/// default to, so a check can dry-run their scenarios (SRD-126):
///
/// - `example`: the synthetic labeled dataset in
///   `tests/fixtures/synthetic-1k` (an interim copy; its README says what
///   replaces it), read where it lies;
/// - `example_records`: the predicated record dataset vectordata embeds,
///   written here through polydat.
fn dataset_home(sandbox: &std::path::Path) -> Result<PathBuf, Failed> {
    let home = sandbox.join("vectordata-home");
    let catalog = home.join("catalog");
    std::fs::create_dir_all(&catalog).map_err(|e| format!("dataset home: {e}"))?;
    let synthetic = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("synthetic-1k")
        .join("dataset.yaml");
    let records = polydat::library::vectors::fixtures::predicated(&home.join("records"))
        .map_err(|e| format!("the predicated fixture: {e}"))?
        .join("dataset.yaml");
    let entry = |name: &str, path: &std::path::Path| {
        serde_json::json!({
            "name": name,
            "path": path.to_string_lossy(),
            "dataset_type": "dataset.yaml",
        })
    };
    // JSON: vectordata finds no entries in a `catalog.yaml`.
    let entries = serde_json::json!([
        entry("example", &synthetic),
        entry("example_records", &records),
    ]);
    std::fs::write(catalog.join("catalog.json"), entries.to_string())
        .map_err(|e| format!("write catalog.json: {e}"))?;
    let listed = serde_json::json!({ "fixture": catalog.to_string_lossy() });
    // A flow-style map is YAML.
    std::fs::write(home.join("catalogs.yaml"), listed.to_string())
        .map_err(|e| format!("write catalogs.yaml: {e}"))?;
    Ok(home)
}

/// One workload, one check, one sandbox. Mirrors `check_cli.rs`: run from a
/// throwaway cwd so sessions and artifacts never land in the repo.
fn run_check(workload: PathBuf) -> Result<(), Failed> {
    let sandbox = std::env::temp_dir().join(format!(
        "nmbrs-example-case-{}-{}-{}",
        scratch::seq(),
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&sandbox).map_err(|e| format!("sandbox: {e}"))?;
    let home = dataset_home(&sandbox)?;
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_nmbrs"))
        .arg("check")
        .arg(format!("workload={}", workload.display()))
        .current_dir(&sandbox)
        // The check's datasets are the fixtures alone, whatever catalogs
        // the machine has configured.
        .env("VECTORDATA_HOME", &home)
        .output()
        .map_err(|e| format!("spawn nmbrs check: {e}"))?;
    let _ = std::fs::remove_dir_all(&sandbox);
    if out.status.success() {
        return Ok(());
    }
    Err(format!(
        "nmbrs check failed for {}:\n--- stdout ---\n{}\n--- stderr ---\n{}",
        workload.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    )
    .into())
}

fn main() {
    let args = Arguments::from_args();
    // Every workload the crate ships: the `examples/` tree (workloads plus
    // the module-resolution demos), the bundled `workloads/`, and the
    // `drivers/`. Each is checked as `nmbrs check` checks it, its declared
    // cases and the dry-run floor of every other scenario (SRD-126). The env
    // override narrows the run to one directory for fast iteration.
    let crate_dir = repo_root().join("crates").join("nmbrs");
    let roots: Vec<PathBuf> = match std::env::var("NMBRS_TEST_EXAMPLES_DIR") {
        Ok(dir) => vec![PathBuf::from(dir)],
        Err(_) => ["examples", "workloads", "drivers"]
            .iter()
            .map(|d| crate_dir.join(d))
            .collect(),
    };

    let mut trials: Vec<Trial> = Vec::new();
    for root in &roots {
        let found = nmbrs_workload::verify::collect_workload_files(root);
        assert!(
            !found.is_empty(),
            "no workloads discovered under {}; the discovery breaking would otherwise \
             read as a fast green run",
            root.display()
        );
        for file in found {
            // Name by path relative to the crate (`examples/…`,
            // `workloads/…`), so `nextest run -E 'test(optimizer/)'`
            // selects a subtree.
            let name = file
                .strip_prefix(&crate_dir)
                .unwrap_or(&file)
                .display()
                .to_string();
            trials.push(Trial::test(name, move || run_check(file)));
        }
    }
    libtest_mimic::run(&args, trials).exit();
}

mod scratch;
