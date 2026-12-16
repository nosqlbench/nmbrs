// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! What the runtime knows of a workload for the dry-run floor of
//! `nmbrs check` (SRD-126): its shape as a run loads it, and whether each
//! dataset it declares (`requires dataset {param}`) resolves.
//!
//! [`facts`] is the [`FactsFn`](nmbrs_workload::verify::floor::FactsFn)
//! every walker that checks a workload passes to the verifier, so the
//! planner in `nmbrs_workload::verify::floor` sees one account of each
//! workload.

use std::collections::HashMap;
use std::path::Path;

use nmbrs_workload::model::Workload;
use nmbrs_workload::verify::floor::{DatasetProbe, FloorFacts, WorkloadShape};

/// The floor facts of the workload `run_ref` (an absolute file path or a
/// catalog name), probing each of `datasets` (`(param, reason)`).
pub fn facts(run_ref: &str, datasets: &[(String, String)]) -> FloorFacts {
    let path = Path::new(run_ref);
    if is_driver_manifest(path) {
        let parsed = std::fs::read_to_string(path)
            .map_err(|e| format!("read {run_ref}: {e}"))
            .and_then(|src| nmbrs_workload::drivers::parse_driver_manifest(&src, run_ref))
            .map(|_| ());
        return FloorFacts {
            shape: Ok(WorkloadShape::DriverManifest(parsed)),
            datasets: Vec::new(),
        };
    }
    let no_params = HashMap::new();
    let loaded = if path.is_file() {
        crate::runner::load_bound_workload_from_path(path, &no_params)
            .map(|w| (w, std::fs::read_to_string(path).unwrap_or_default()))
    } else {
        match nmbrs_workload::catalog::lookup(run_ref) {
            Some(b) => crate::runner::load_bound_bundled_workload(b, &no_params)
                .map(|w| (w, b.source.to_string())),
            None => Err(format!("no workload file or bundled workload '{run_ref}'")),
        }
    };
    let (workload, source) = match loaded {
        Ok(l) => l,
        Err(e) => {
            return FloorFacts {
                shape: Err(e),
                datasets: Vec::new(),
            };
        }
    };
    let mut probes = Vec::new();
    for (param, reason) in datasets {
        let Some(name) = workload.params.get(param) else {
            return FloorFacts {
                shape: Err(format!(
                    "`requires dataset {{{param}}}`: the workload declares no param \
                     `{param}`"
                )),
                datasets: Vec::new(),
            };
        };
        probes.push(DatasetProbe {
            param: param.clone(),
            name: name.clone(),
            resolves: dataset_resolves(name),
            reason: reason.clone(),
        });
    }
    FloorFacts {
        shape: Ok(shape_of(&workload, &source)),
        datasets: probes,
    }
}

/// An SRD-109 driver manifest: `drivers/<name>/driver.yaml`.
fn is_driver_manifest(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n == "driver.yaml")
        && path
            .parent()
            .and_then(Path::parent)
            .and_then(Path::file_name)
            .is_some_and(|n| n == "drivers")
}

/// What `workload` is to the floor. `source` is the file's own text, read
/// for whether it declares `op_templates:`.
fn shape_of(workload: &Workload, source: &str) -> WorkloadShape {
    let unbound = nmbrs_workload::implements::unbound_abstract_slots(workload);
    if !unbound.is_empty() {
        return WorkloadShape::Blueprint { unbound };
    }
    if workload.ops.is_empty() && workload.phases.is_empty() {
        let declares_templates = serde_yaml::from_str::<serde_yaml::Value>(source)
            .ok()
            .is_some_and(|doc| doc.get("op_templates").is_some());
        return if declares_templates {
            WorkloadShape::Library
        } else {
            WorkloadShape::Empty
        };
    }
    // A workload that declares no `scenarios:` runs as `default`.
    let scenarios = if workload.scenarios.is_empty() {
        vec!["default".to_string()]
    } else {
        workload.scenarios.keys().cloned().collect()
    };
    WorkloadShape::Runnable { scenarios }
}

/// Whether the dataset `name` resolves, as a run's `dataset_group_open`
/// resolves it: polydat computes the call at build, and its error is the
/// reason when it does not.
fn dataset_resolves(name: &str) -> Result<(), String> {
    // The failure is returned here; polydat need not also print it.
    polydat::set_panic_reporting_downstream(true);
    let quoted = name.replace('\\', "\\\\").replace('"', "\\\"");
    let program = format!("const group := dataset_group_open(\"{quoted}\")\n");
    polydat::dsl::compile_interpreter(&program, &polydat::dsl::CompileOptions::default())
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_driver_manifest_is_known_by_its_place() {
        assert!(is_driver_manifest(Path::new(
            "/r/drivers/vendorx/driver.yaml"
        )));
        assert!(!is_driver_manifest(Path::new("/r/workloads/driver.yaml")));
        assert!(!is_driver_manifest(Path::new(
            "/r/drivers/vendorx/vector_impl.yaml"
        )));
    }

    #[test]
    fn an_absent_dataset_does_not_resolve() {
        let err = dataset_resolves("no-such-dataset-for-the-floor").unwrap_err();
        assert!(err.contains("no-such-dataset-for-the-floor"), "{err}");
    }
}
