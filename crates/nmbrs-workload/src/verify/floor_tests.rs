// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The floor planner (SRD-126), from rules and stated facts.

use super::*;

/// Facts that say `shape`, and that each declared dataset is absent.
fn facts_of(
    shape: Result<WorkloadShape, String>,
) -> impl Fn(&str, &[(String, String)]) -> FloorFacts {
    move |_, declared| FloorFacts {
        shape: shape.clone(),
        datasets: declared
            .iter()
            .map(|(param, reason)| DatasetProbe {
                param: param.clone(),
                name: "example".into(),
                resolves: Err("dataset 'example' not found".into()),
                reason: reason.clone(),
            })
            .collect(),
    }
}

fn runnable(names: &[&str]) -> Result<WorkloadShape, String> {
    Ok(WorkloadShape::Runnable {
        scenarios: names.iter().map(|s| s.to_string()).collect(),
    })
}

fn names(p: &FloorPlan) -> Vec<String> {
    p.cases.iter().map(|c| c.name.clone()).collect()
}

fn skips(p: &FloorPlan) -> Vec<String> {
    p.decided
        .iter()
        .filter_map(|(_, o)| match o {
            Outcome::Skip(r) => Some(r.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn every_scenario_no_case_runs_is_dry_run() {
    let plan = VerifyPlan::parse("#@ run scenario=b\n#@ expect ok\n").unwrap();
    let p = plan_floor("w", "w.yaml", plan, &facts_of(runnable(&["c", "a", "b"])));
    assert_eq!(names(&p), ["default", "dryrun:a", "dryrun:c"]);
    let floor = &p.cases[1];
    assert_eq!(floor.run_args, ["dryrun=phase", "scenario=a"]);
    assert!(floor.expects.is_empty() && floor.expect_fails.is_empty());
}

#[test]
fn a_case_with_no_scenario_runs_default() {
    let plan = VerifyPlan::parse("#@ expect ok\n").unwrap();
    let p = plan_floor("w", "w.yaml", plan, &facts_of(runnable(&["default", "x"])));
    assert_eq!(names(&p), ["default", "dryrun:x"]);
}

#[test]
fn an_unruled_workload_is_dry_run() {
    let plan = VerifyPlan::parse("").unwrap();
    let p = plan_floor("w", "w.yaml", plan, &facts_of(runnable(&["default"])));
    assert_eq!(names(&p), ["dryrun:default"]);
    assert!(p.decided.is_empty());
}

#[test]
fn a_blueprint_says_its_slots() {
    let plan = VerifyPlan::parse("").unwrap();
    let shape = Ok(WorkloadShape::Blueprint {
        unbound: vec!["probe.search".into()],
    });
    let p = plan_floor("w", "w.yaml", plan, &facts_of(shape));
    assert!(p.cases.is_empty());
    let s = skips(&p);
    assert!(
        s[0].contains("blueprint") && s[0].contains("probe.search"),
        "{s:?}"
    );
}

#[test]
fn an_empty_file_is_a_failure() {
    let plan = VerifyPlan::parse("").unwrap();
    let p = plan_floor("w", "w.yaml", plan, &facts_of(Ok(WorkloadShape::Empty)));
    assert!(matches!(&p.decided[0].1, Outcome::Fail(m) if m.contains("nothing to run")));
}

#[test]
fn a_load_failure_with_no_case_is_a_failure() {
    let plan = VerifyPlan::parse("").unwrap();
    let p = plan_floor("w", "w.yaml", plan, &facts_of(Err("bad key".into())));
    assert!(matches!(&p.decided[0].1, Outcome::Fail(m) if m.contains("bad key")));
}

/// A file that does not load may be the case's point: its case holds
/// it to the failure it expects.
#[test]
fn a_load_failure_is_left_to_a_declared_case() {
    let plan = VerifyPlan::parse("#@ expect-fail bad key\n").unwrap();
    let p = plan_floor("w", "w.yaml", plan, &facts_of(Err("bad key".into())));
    assert_eq!(names(&p), ["default"]);
    assert!(skips(&p)[0].contains("its declared cases decide"));
}

#[test]
fn requires_dataset_names_its_param() {
    assert_eq!(
        Requirement::parse("dataset {dataset} (a vector catalog)").unwrap(),
        Requirement::Dataset {
            param: "dataset".into(),
            reason: "(a vector catalog)".into()
        }
    );
    let refusal = Requirement::parse("dataset (a vector catalog)").unwrap_err();
    assert!(refusal.contains("requires dataset {dataset}"), "{refusal}");
    assert_eq!(
        Requirement::parse("datasets on a share").unwrap(),
        Requirement::Infrastructure("datasets on a share".into())
    );
}

#[test]
fn requires_os_names_an_operating_system() {
    assert_eq!(
        Requirement::parse("os linux (the read: op reads /proc)").unwrap(),
        Requirement::Os {
            os: "linux".into(),
            reason: "(the read: op reads /proc)".into()
        }
    );
    assert_eq!(
        Requirement::parse("os macos").unwrap(),
        Requirement::Os {
            os: "macos".into(),
            reason: String::new()
        }
    );
    for unreadable in ["os", "os Linux", "os unix (any of them)"] {
        let refusal = Requirement::parse(unreadable).unwrap_err();
        assert!(
            refusal.contains("one of linux, macos, windows"),
            "{refusal}"
        );
    }
    assert_eq!(
        Requirement::parse("osquery on the host").unwrap(),
        Requirement::Infrastructure("osquery on the host".into())
    );
}

/// On the operating system a file requires, its declared cases run and
/// cover their scenarios as they would with no requirement.
#[test]
fn the_required_os_runs_the_declared_cases() {
    let plan = VerifyPlan::parse("#@ requires os linux (reads /proc)\n#@ expect ok\n").unwrap();
    let p = plan_floor_on(
        "linux",
        "w",
        "w.yaml",
        plan,
        &facts_of(runnable(&["default", "other"])),
    );
    assert_eq!(names(&p), ["default", "dryrun:other"]);
    assert!(skips(&p).is_empty(), "{:?}", skips(&p));
}

/// On another operating system the declared cases are skipped, saying
/// which was needed and which this is, and the floor still runs.
#[test]
fn another_os_skips_declared_cases_and_keeps_the_floor() {
    let plan = VerifyPlan::parse("#@ requires os linux (reads /proc)\n#@ expect ok\n").unwrap();
    let p = plan_floor_on(
        "macos",
        "w",
        "w.yaml",
        plan,
        &facts_of(runnable(&["default"])),
    );
    assert_eq!(names(&p), ["dryrun:default"]);
    assert_eq!(
        skips(&p),
        ["needs a linux host (reads /proc); this host is macos"]
    );
}

#[test]
fn requires_lines_accumulate() {
    let plan = VerifyPlan::parse("#@ requires backend\n#@ requires dataset {dataset}\n").unwrap();
    assert_eq!(plan.requires.len(), 2);
}

/// An absent dataset skips the declared cases; the floor still runs,
/// including the scenarios those cases ran.
#[test]
fn an_absent_dataset_skips_declared_cases_and_keeps_the_floor() {
    let plan = VerifyPlan::parse("#@ requires dataset {dataset}\n#@ expect ok\n").unwrap();
    let p = plan_floor(
        "w",
        "w.yaml",
        plan,
        &facts_of(runnable(&["default", "idx"])),
    );
    assert_eq!(names(&p), ["dryrun:default", "dryrun:idx"]);
    let s = skips(&p);
    assert!(
        s[0].contains("needs dataset 'example' (param `dataset`)"),
        "{s:?}"
    );
    assert_eq!(p.absent.len(), 1);
}

#[test]
fn infrastructure_skips_declared_cases_and_keeps_the_floor() {
    let plan = VerifyPlan::parse("#@ requires backend\n#@ expect ok\n").unwrap();
    let p = plan_floor("w", "w.yaml", plan, &facts_of(runnable(&["default"])));
    assert_eq!(names(&p), ["dryrun:default"]);
    assert_eq!(skips(&p), ["backend"]);
}

#[test]
fn a_floor_failure_on_the_absent_dataset_is_a_skip() {
    let absent = [DatasetProbe {
        param: "dataset".into(),
        name: "example".into(),
        resolves: Err("not found".into()),
        reason: String::new(),
    }];
    let by_name = "error: … dataset_group_open: failed to resolve 'example': not found";
    assert!(matches!(
        judge_floor_failure("w::dryrun:a", by_name, &absent),
        Outcome::Skip(_)
    ));
    let by_profile = "error: … dataset_open: failed to resolve 'example:default' facet=…";
    assert!(matches!(
        judge_floor_failure("w::dryrun:a", by_profile, &absent),
        Outcome::Skip(_)
    ));
    // Another dataset, or another error, is the floor's failure.
    for other in [
        "error: failed to resolve 'examples': not found",
        "error: V4: strategy `Extrema` cannot take this input",
    ] {
        assert!(matches!(
            judge_floor_failure("w::dryrun:a", other, &absent),
            Outcome::Fail(_)
        ));
    }
}
