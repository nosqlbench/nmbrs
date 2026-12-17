// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The dry-run floor of `nmbrs check` (SRD-126).
//!
//! Every scenario of a checked workload that no declared case runs gets a
//! derived **floor case**, `dryrun:<scenario>`, which runs
//! `dryrun=phase scenario=<scenario>` and passes when the run exits 0.
//!
//! Some files cannot be dry-run, and each says why in an outcome: a
//! blueprint (unbound abstract slots), an op-template library, a driver
//! manifest (checked by parsing it). A file that declares
//! `requires dataset {param}` is probed for that dataset. Where the dataset
//! does not resolve, the file's declared cases are skipped. A floor case
//! still runs, and is a skip only when it fails because that dataset does
//! not resolve. A file that declares `requires os <name>` has its declared
//! cases run where the check's host is that operating system, and skipped
//! elsewhere.
//!
//! What a workload *is* (its scenarios as a run loads it, whether its
//! dataset resolves) is known only to the runtime. The runtime supplies it
//! as [`FloorFacts`] through a [`FactsFn`] (`nmbrs_runtime::check_floor`).
//! This module plans from those facts and judges floor failures, for every
//! walker that checks a workload.

use super::{Outcome, VerifyCase, VerifyPlan};

/// What a `requires` directive says the file's cases need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Requirement {
    /// Infrastructure a check does not have (a live target, a host
    /// feature). The file's declared cases are skipped, with this reason.
    Infrastructure(String),
    /// The dataset named by the workload param `param`. Probed: the
    /// declared cases are skipped only where it does not resolve.
    Dataset {
        /// The workload param whose value is the dataset.
        param: String,
        /// The rest of the line, said with the skip.
        reason: String,
    },
    /// The operating system the cases need. Tested: the declared cases
    /// are skipped only where the check's host is another one.
    Os {
        /// The operating system, as [`std::env::consts::OS`] names it.
        os: String,
        /// The rest of the line, said with the skip.
        reason: String,
    },
}

/// The operating systems `requires os` takes, as
/// [`std::env::consts::OS`] names them.
const KNOWN_OS: &[&str] = &["linux", "macos", "windows"];

/// `text` with `word` taken from its front, when `word` is a whole word
/// there: the rest, trimmed.
fn after_word<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(word)?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim_start())
}

impl Requirement {
    /// Read one `requires` condition. `dataset` must name its param as a
    /// `{placeholder}`, since that is what is probed, and `os` must name
    /// an operating system the check can compare its host with.
    pub fn parse(text: &str) -> Result<Requirement, String> {
        let text = text.trim();
        if let Some(rest) = after_word(text, "os") {
            return Self::parse_os(text, rest);
        }
        let Some(rest) = after_word(text, "dataset") else {
            return Ok(Requirement::Infrastructure(text.to_string()));
        };
        let param = rest
            .strip_prefix('{')
            .and_then(|r| r.split_once('}'))
            .map(|(p, tail)| (p.trim(), tail.trim()));
        match param {
            Some((p, tail)) if !p.is_empty() => Ok(Requirement::Dataset {
                param: p.to_string(),
                reason: tail.to_string(),
            }),
            _ => Err(format!(
                "`requires {text}`: `requires dataset` names the param that holds the \
                 dataset, as `requires dataset {{dataset}} (why)`, so the check can ask \
                 whether it resolves"
            )),
        }
    }

    /// Read what follows `requires os`: an operating system's name, then
    /// the reason.
    fn parse_os(text: &str, rest: &str) -> Result<Requirement, String> {
        let (os, reason) = match rest.split_once(char::is_whitespace) {
            Some((os, reason)) => (os, reason.trim()),
            None => (rest, ""),
        };
        if !KNOWN_OS.contains(&os) {
            return Err(format!(
                "`requires {text}`: `requires os` names the operating system the cases \
                 need, one of {}, as `requires os linux (why)`, so the check can compare \
                 it with its host",
                KNOWN_OS.join(", ")
            ));
        }
        Ok(Requirement::Os {
            os: os.to_string(),
            reason: reason.to_string(),
        })
    }

    /// Why the file's declared cases are skipped on a host whose
    /// operating system is `host_os`, when this requirement decides that
    /// without a probe: always for infrastructure, and for an operating
    /// system the host is not.
    fn skips_on(&self, host_os: &str) -> Option<String> {
        match self {
            Requirement::Infrastructure(reason) => Some(reason.clone()),
            Requirement::Os { os, .. } if os == host_os => None,
            Requirement::Os { os, reason } => {
                let why = if reason.is_empty() {
                    String::new()
                } else {
                    format!(" {reason}")
                };
                Some(format!("needs a {os} host{why}; this host is {host_os}"))
            }
            Requirement::Dataset { .. } => None,
        }
    }
}

/// What a workload is, as a run loads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkloadShape {
    /// A workload that runs: its scenario names, an implementation's
    /// being its blueprint's.
    Runnable {
        /// Every scenario of the bound workload.
        scenarios: Vec<String>,
    },
    /// A blueprint whose abstract op slots no implementation binds here.
    Blueprint {
        /// The unbound slots, `phase.op`.
        unbound: Vec<String>,
    },
    /// A file of `op_templates:` with no `ops:` or `phases:`.
    Library,
    /// A file that declares nothing to run and no op templates.
    Empty,
    /// An SRD-109 driver manifest, with the result of parsing it.
    DriverManifest(Result<(), String>),
}

/// Whether one declared dataset resolves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatasetProbe {
    /// The workload param named by `requires dataset {param}`.
    pub param: String,
    /// The param's value, the dataset probed.
    pub name: String,
    /// `Err` with polydat's reason when it does not resolve.
    pub resolves: Result<(), String>,
    /// What the `requires` line said of it.
    pub reason: String,
}

/// What the runtime knows of one workload, for the floor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FloorFacts {
    /// The workload's shape, or why it does not load.
    pub shape: Result<WorkloadShape, String>,
    /// One probe per `requires dataset {param}` of the file.
    pub datasets: Vec<DatasetProbe>,
}

/// Supplies [`FloorFacts`] for a run reference (an absolute file path or a
/// catalog name), given the `(param, reason)` of each declared dataset.
pub type FactsFn = dyn Fn(&str, &[(String, String)]) -> FloorFacts + Sync;

/// The scenario a declared case runs: `scenario=<s>` in its run args, or
/// `default`. A `check` case runs none of its own file's.
pub fn scenario_of(case: &VerifyCase) -> Option<String> {
    if case.check.is_some() {
        return None;
    }
    let named = case
        .run_args
        .iter()
        .find_map(|a| a.strip_prefix("scenario="))
        .map(String::from);
    Some(named.unwrap_or_else(|| "default".to_string()))
}

/// The floor case of `scenario`.
pub fn floor_case(scenario: &str) -> VerifyCase {
    let mut case = VerifyCase::new(format!("dryrun:{scenario}"));
    case.run_args = vec!["dryrun=phase".to_string(), format!("scenario={scenario}")];
    case
}

/// Whether `case` is a floor case (a derived one, not a declared one).
pub fn is_floor_case(case: &VerifyCase) -> bool {
    case.name.starts_with("dryrun:")
}

/// A workload's check, planned: the cases to run, in order (declared, then
/// floor), and the outcomes decided without running anything.
pub struct FloorPlan {
    /// The cases to run.
    pub cases: Vec<VerifyCase>,
    /// Outcomes already decided, labelled.
    pub decided: Vec<(String, Outcome)>,
    /// The declared datasets that do not resolve, for [`judge_floor_failure`].
    pub absent: Vec<DatasetProbe>,
}

/// Plan the check of one workload from its rules and the runtime's facts,
/// on this host.
pub fn plan_floor(label_root: &str, run_ref: &str, plan: VerifyPlan, facts: &FactsFn) -> FloorPlan {
    plan_floor_on(std::env::consts::OS, label_root, run_ref, plan, facts)
}

/// [`plan_floor`] for a host whose operating system is `host_os`.
fn plan_floor_on(
    host_os: &str,
    label_root: &str,
    run_ref: &str,
    plan: VerifyPlan,
    facts: &FactsFn,
) -> FloorPlan {
    let declared_datasets: Vec<(String, String)> = plan
        .requires
        .iter()
        .filter_map(|r| match r {
            Requirement::Dataset { param, reason } => Some((param.clone(), reason.clone())),
            Requirement::Infrastructure(_) | Requirement::Os { .. } => None,
        })
        .collect();
    let facts = facts(run_ref, &declared_datasets);
    let absent: Vec<DatasetProbe> = facts
        .datasets
        .iter()
        .filter(|p| p.resolves.is_err())
        .cloned()
        .collect();

    let mut decided = Vec::new();
    let skip_declared = plan
        .requires
        .iter()
        .find_map(|r| r.skips_on(host_os))
        .or_else(|| absent.first().map(dataset_skip));
    // A scenario is covered by a declared case that runs. One whose cases
    // are skipped falls to the floor: a dry run needs no target.
    let mut cases = Vec::new();
    match skip_declared {
        Some(reason) if !plan.cases.is_empty() => {
            decided.push((label_root.to_string(), Outcome::Skip(reason)));
        }
        _ => cases.extend(plan.cases),
    }
    let covered: Vec<String> = cases.iter().filter_map(scenario_of).collect();

    match facts.shape {
        Ok(WorkloadShape::Runnable { mut scenarios }) => {
            scenarios.sort();
            cases.extend(
                scenarios
                    .iter()
                    .filter(|s| !covered.contains(s))
                    .map(|s| floor_case(s)),
            );
        }
        Ok(WorkloadShape::Blueprint { unbound }) => decided.push((
            format!("{label_root}::dryrun"),
            Outcome::Skip(format!(
                "blueprint: unbound slots [{}]; its scenarios are dry-run through each \
                 implementation",
                unbound.join(", ")
            )),
        )),
        Ok(WorkloadShape::Library) => decided.push((
            format!("{label_root}::dryrun"),
            Outcome::Skip(
                "op-template library: checked through the workloads that extend it".into(),
            ),
        )),
        Ok(WorkloadShape::Empty) => decided.push((
            format!("{label_root}::dryrun"),
            Outcome::Fail(format!(
                "{label_root}::dryrun: the workload declares no `ops:`, no `phases:` and no \
                 `op_templates:`; there is nothing to run or extend"
            )),
        )),
        Ok(WorkloadShape::DriverManifest(parsed)) => decided.push((
            format!("{label_root}::manifest"),
            match parsed {
                Ok(()) => Outcome::Pass,
                Err(e) => Outcome::Fail(format!("{label_root}::manifest: {e}")),
            },
        )),
        // A file that does not load with its defaults: a declared case that
        // runs it is held to its own expectations (it may expect exactly
        // this failure); with none, the floor fails with the load error.
        Err(e) if covered.is_empty() => decided.push((
            format!("{label_root}::dryrun"),
            Outcome::Fail(format!(
                "{label_root}::dryrun: the workload does not load: {e}"
            )),
        )),
        Err(e) => decided.push((
            format!("{label_root}::dryrun"),
            Outcome::Skip(format!(
                "the workload does not load with its defaults ({}); its declared cases \
                 decide",
                e.lines().next().unwrap_or_default()
            )),
        )),
    }
    FloorPlan {
        cases,
        decided,
        absent,
    }
}

/// The skip a declared case gets when a declared dataset does not resolve.
fn dataset_skip(p: &DatasetProbe) -> String {
    let why = if p.reason.is_empty() {
        String::new()
    } else {
        format!(" {}", p.reason)
    };
    let reason = p.resolves.as_ref().err().map(String::as_str).unwrap_or("");
    format!(
        "needs dataset '{}' (param `{}`){why}, which does not resolve here: {}",
        p.name,
        p.param,
        reason.lines().next().unwrap_or_default()
    )
}

/// The outcome of a floor case that failed with `error`: a skip when the
/// error is that a declared, absent dataset does not resolve, and a
/// failure otherwise.
pub fn judge_floor_failure(label: &str, error: &str, absent: &[DatasetProbe]) -> Outcome {
    for p in absent {
        let whole = format!("failed to resolve '{}'", p.name);
        let profile = format!("failed to resolve '{}:", p.name);
        if error.contains(&whole) || error.contains(&profile) {
            return Outcome::Skip(dataset_skip(p));
        }
    }
    Outcome::Fail(format!("{label}: {error}"))
}

#[cfg(test)]
#[path = "floor_tests.rs"]
mod tests;
