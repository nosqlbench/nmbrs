// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The predicated vector search blueprint (SRD-115 §4.9) over the
//! shared predicated fixture.
//!
//! The dataset is the one vectordata embeds, reached through polydat
//! and written to a directory of the test's own. It is regenerated
//! from the dataset pipeline, so these tests assert properties of it
//! and never particular rows.
//!
//! The blueprint runs bound to its generated skeleton, with the ops
//! that would reach a target dry-run: every binding the blueprint
//! owns (the dataset access, the fragments, the coverage figures)
//! evaluates with no target behind it. What a target returns is
//! covered where a target exists; that the CQL implementation binds
//! is checked here against the files as bundled.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use polydat::library::vectors::fixtures;

/// A run directory holding the fixture and the blueprint's skeleton
/// implementation, removed on drop.
struct Sandbox {
    dir: tempfile::TempDir,
    dataset: PathBuf,
    runs: AtomicUsize,
}

impl Sandbox {
    fn new() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("vector-predicated-")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .expect("a run directory");
        let dataset = fixtures::predicated(&dir.path().join("dataset")).expect("the fixture");
        let out = Command::new(env!("CARGO_BIN_EXE_nmbrs"))
            .args([
                "blueprint",
                "template",
                "vector_predicated_blueprint",
                "impl.yaml",
            ])
            .current_dir(dir.path())
            .output()
            .expect("run nmbrs");
        assert!(
            out.status.success(),
            "blueprint template failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Self {
            dir,
            dataset,
            runs: AtomicUsize::new(0),
        }
    }

    /// Run `scenario` of the skeleton-bound blueprint over `profile`
    /// at the fixture's depth; `(success, stdout+stderr)`.
    fn run(&self, scenario: &str, profile: &str, extra: &[&str]) -> (bool, String) {
        // A session directory is used once.
        let run = self.runs.fetch_add(1, Ordering::Relaxed);
        let session = self.dir.path().join(format!("session-{run}-{scenario}"));
        let out = Command::new(env!("CARGO_BIN_EXE_nmbrs"))
            .args([
                "run",
                "workload=impl.yaml",
                &format!("scenario={scenario}"),
                &format!("dataset={}", self.dataset.display()),
                "dataset_tag=fixture",
                &format!("profile={profile}"),
                "profile_tag=p",
                &format!("suite_k={}", fixtures::PREDICATED_DEPTH),
                "adapter=stdout",
                "tui=off",
            ])
            .args(extra)
            .arg("--session-path")
            .arg(&session)
            .current_dir(self.dir.path())
            .output()
            .expect("run nmbrs");
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success() && !text.contains("\nerror:"), text)
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("nmbrs crate lives in crates/")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn load(relative: &str) -> nmbrs_workload::model::Workload {
    let path = repo_root().join(relative);
    let (merged, warnings) = nmbrs_workload::extends::load_and_merge(&path)
        .unwrap_or_else(|e| panic!("load {}: {e}", path.display()));
    assert!(warnings.is_empty(), "{relative}: {warnings:?}");
    nmbrs_workload::parse::parse_workload(&merged, &HashMap::new())
        .unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

/// The number after `label` in the coverage line for `truth`.
fn coverage_figure(out: &str, truth: &str, label: &str) -> f64 {
    let line = out
        .lines()
        .find(|line| line.contains(&format!("{truth} ground truth at k=")))
        .unwrap_or_else(|| panic!("no {truth} coverage line:\n{out}"));
    let (_, rest) = line
        .split_once(label)
        .unwrap_or_else(|| panic!("no `{label}` in: {line}"));
    rest.trim_start()
        .split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .next()
        .and_then(|number| number.parse().ok())
        .unwrap_or_else(|| panic!("no number after `{label}` in: {line}"))
}

/// The CQL implementation covers every slot of the blueprint, and the
/// fragment needs are met by wires the blueprint itself makes.
#[test]
fn the_cql_implementation_binds_every_slot() {
    let mut blueprint = load("crates/nmbrs/workloads/vector_predicated_blueprint.yaml");
    let implementation =
        load("crates/nmbrs/workloads/cql/vector_predicated/vector_predicated_cql_impl.yaml");
    nmbrs_workload::implements::bind_implementation(&mut blueprint, implementation)
        .expect("bind vector_predicated_cql_impl into vector_predicated_blueprint");
    assert!(
        nmbrs_workload::implements::unbound_abstract_slots(&blueprint).is_empty(),
        "every abstract slot must be bound"
    );
    for (phase, op) in [
        ("filtered_probe", "select_ann_filtered"),
        ("stratified_probe", "select_ann_filtered"),
        ("postfiltered_probe", "select_ann_filtered"),
    ] {
        let slot = blueprint.phases[phase]
            .ops
            .iter()
            .find(|slot| slot.name == op)
            .expect("the probe slot");
        let interface = slot.abstract_interface.as_ref().expect("an interface");
        assert_eq!(
            interface.needs["predicate"],
            polydat::ast::PortType::Fragment,
            "{phase}"
        );
    }
}

/// `inventory` reads both filtered ground truths' coverage and the
/// predicate survey, and touches no target: no slot op runs.
#[test]
fn the_inventory_reports_coverage_and_the_predicate_survey() {
    let sandbox = Sandbox::new();
    let (ok, out) = sandbox.run("inventory", "default", &["min_attainable=0"]);
    assert!(ok, "inventory failed:\n{out}");
    for truth in ["prefiltered", "postfiltered"] {
        let queries = coverage_figure(&out, truth, "k=5:");
        let full = coverage_figure(&out, truth, "queries,");
        let ceiling = coverage_figure(&out, truth, "recall ceiling");
        assert!(queries > 0.0, "{truth}: {out}");
        assert!(full <= queries, "{truth}: {out}");
        assert!((0.0..=1.0).contains(&ceiling), "{truth}: {out}");
    }
    let survey = out
        .lines()
        .find(|line| line.contains("predicates constrain: "))
        .unwrap_or_else(|| panic!("no predicate survey:\n{out}"));
    assert!(!survey.contains("constrain: ;"), "{survey}");
    for phase in ["connect", "load", "filtered_probe"] {
        assert!(!out.contains(&format!("[{phase}]")), "{phase} ran:\n{out}");
    }
}

/// A profile whose recall ceiling is below `min_attainable` is
/// refused by name at `coverage`, before the teardown and the load.
#[test]
fn a_ceiling_below_min_attainable_stops_before_the_load() {
    let sandbox = Sandbox::new();
    let (_, survey) = sandbox.run("inventory", "default", &["min_attainable=0"]);
    let ceiling = coverage_figure(&survey, "prefiltered", "recall ceiling");
    assert!(
        ceiling < 1.0,
        "the fixture's mixed set has queries with fewer than k neighbors: {survey}"
    );

    // Not a dry run: the assertion is evaluated when the phase's op
    // runs, and the run stops there, before any slot op would.
    let (ok, out) = sandbox.run("default", "default", &["min_attainable=1"]);
    assert!(
        !ok,
        "a ceiling of {ceiling} passed min_attainable=1:\n{out}"
    );
    assert!(out.contains("ceiling_reaches_min_attainable"), "{out}");
    for phase in ["teardown", "load", "filtered_probe"] {
        assert!(
            !out.contains(&format!("[{phase}] 100%")),
            "{phase} ran after the refusal:\n{out}"
        );
    }
}

/// The default scenario walks every phase over the mixed set and over
/// a uniform one: one metadata index pass per field the predicates
/// constrain, and the fragments made for every row and every query.
#[test]
fn the_default_scenario_walks_every_phase() {
    let sandbox = Sandbox::new();
    for profile in ["default", "100-uniform-2-1e-1"] {
        let (_, survey) = sandbox.run("inventory", profile, &["min_attainable=0"]);
        let fields = survey
            .lines()
            .find_map(|line| line.split_once("predicates constrain: "))
            .and_then(|(_, rest)| rest.split_once(';'))
            .map(|(fields, _)| fields.split(',').count())
            .unwrap_or_else(|| panic!("{profile}: no predicate survey:\n{survey}"));

        let (ok, out) = sandbox.run(
            "default",
            profile,
            &["min_attainable=0", "dryrun=silent", "concurrency=2"],
        );
        assert!(ok, "{profile}: the default scenario failed:\n{out}");
        assert_eq!(
            out.matches("[create_metadata_index] 100%").count(),
            fields,
            "{profile}: one index pass per constrained field:\n{out}"
        );
        for phase in [
            "connect",
            "coverage",
            "teardown",
            "schema",
            "load",
            "await_index",
            "filtered_probe",
        ] {
            assert_eq!(
                out.matches(&format!("[{phase}] 100%")).count(),
                1,
                "{profile}: `{phase}` did not complete once:\n{out}"
            );
        }
    }
}

/// The two probes that reuse a loaded target walk their own phases.
#[test]
fn the_postfiltered_and_unfiltered_scenarios_walk_their_probes() {
    let sandbox = Sandbox::new();
    for (scenario, probe) in [
        ("postfiltered", "postfiltered_probe"),
        ("unfiltered", "unfiltered_probe"),
    ] {
        let (ok, out) = sandbox.run(scenario, "default", &["dryrun=silent"]);
        assert!(ok, "{scenario} failed:\n{out}");
        assert_eq!(
            out.matches(&format!("[{probe}] 100%")).count(),
            1,
            "{scenario}:\n{out}"
        );
    }
}

/// `stratified` places the probe's measurements by each predicate's
/// form and by the family and band the dataset records for it: the
/// dimensions are declared on the phase, the op names a coordinate for
/// each, and every coordinate compiles against the mixed set.
#[test]
fn the_stratified_scenario_places_the_probe_by_form_family_and_band() {
    let blueprint = load("crates/nmbrs/workloads/vector_predicated_blueprint.yaml");
    let phase = &blueprint.phases["stratified_probe"];
    let dimensions: Vec<&str> = phase.dimensions.keys().map(String::as_str).collect();
    assert_eq!(dimensions, ["band", "family", "form"]);
    let probe = &phase.ops[0];
    let placed: Vec<&str> = probe.cell.keys().map(String::as_str).collect();
    assert_eq!(
        placed, dimensions,
        "the op places by every declared dimension"
    );

    let sandbox = Sandbox::new();
    let (_, survey) = sandbox.run("inventory", "default", &["min_attainable=0"]);
    assert!(
        !survey.contains("families: ;") && !survey.contains("bands: \n"),
        "the fixture's mixed set publishes families and bands:\n{survey}"
    );
    let (ok, out) = sandbox.run(
        "stratified",
        "default",
        &["min_attainable=0", "dryrun=silent"],
    );
    assert!(ok, "stratified failed:\n{out}");
    assert_eq!(
        out.matches("[stratified_probe] 100%").count(),
        1,
        "stratified:\n{out}"
    );
}
