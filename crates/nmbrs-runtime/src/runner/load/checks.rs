// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! What a loaded workload is checked for before a run starts: the
//! params it was given, the params it declares, and the names its
//! text reads.

use super::super::*;

/// Refuse a workload whose scenarios the parser could not make whole.
///
/// The parser collects every scenario node it cannot make: an unknown
/// node key, an iteration clause that does not parse. Such a node is
/// missing from the tree, so a run of the rest would be without the
/// phases under it, and what a later check says of the tree ("phase
/// not found", "undeclared placeholder") would hide the cause. These
/// are refused in every mode, before any check that reads the tree.
pub(super) fn refuse_malformed_scenarios(
    workload: &nmbrs_workload::model::Workload,
) -> Result<(), String> {
    let errors = &workload.scenario_parse_errors;
    if errors.is_empty() {
        return Ok(());
    }
    Err(format!(
        "scenario parse error{plural} — workload is malformed:\n  - {msgs}",
        plural = if errors.len() == 1 { "" } else { "s" },
        msgs = errors.join("\n  - "),
    ))
}

/// Check the command line's params against what the runner, the adapters
/// and the workload accept, and the workload's `{name}` placeholders
/// against what can supply them. Reads only the text and the arguments,
/// so it runs before the run has a session.
///
/// `workload_file` and `workload_source_text` place a finding in the
/// file; both are `None` for an inline `op=`.
pub(super) fn check_params_and_placeholders(
    args: &[String],
    params: &HashMap<String, String>,
    workload: &nmbrs_workload::model::Workload,
    workload_file: Option<&str>,
    workload_source_text: Option<&str>,
) -> Result<(), String> {
    // Validate CLI parameters (runner-known + adapter-registered + workload-declared).
    //
    // Allow-list = installed param vocabulary ∪ adapter-registered ∪
    // `workload.declared_params` (the original YAML keys from
    // the workload's `params:` block). We do **not** consult
    // `workload.params` here — `parse.rs` merges every CLI arg
    // into that map regardless of whether the workload declared
    // it, so checking against it would let any CLI param through
    // and silently drop typos like `profile=perf` (vs.
    // `profiler=perf`). `declared_params` preserves the user's
    // declared surface independent of CLI overlays, which is
    // what the closed-vocabulary check needs. Skipped entirely
    // when no CLI vocabulary is installed (library/test driver).
    crate::secret_params::check_declarations()?;
    if let Some(cli_params) = known_params() {
        let adapter_params = registered_adapter_params();
        let all_known: Vec<&str> = cli_params
            .iter()
            .copied()
            .chain(adapter_params.iter().copied())
            .chain(workload.declared_params.iter().map(|s| s.as_str()))
            .collect();
        for key in params.keys() {
            if !all_known.contains(&key.as_str()) {
                return Err(unrecognized_param_error(args, key, &all_known));
            }
        }
    }

    // Validate workload-declared params are actually referenced.
    // Unreferenced params can shadow runner params (e.g., a workload
    // declaring `concurrency` as a param masks the CLI parameter
    // validation, but if nothing in the workload uses `{concurrency}`
    // the value is silently ignored).
    //
    // AND the reverse direction (SRD-N param-reference validator):
    // every `{name}` placeholder in the workload must resolve to a
    // declared param, a known runner/adapter param, or an iter-var
    // introduced by some Comprehension in the scenario tree. A
    // stray `{undeclared}` would otherwise survive
    // `expand_workload_params` as a literal and trip the Polydat parser
    // later with a cryptic "expected expression, got LBrace" — that
    // surfaces too late and doesn't name the offender. The check
    // here points at the placeholder by name so the operator sees
    // what to fix.
    {
        // First — catch `{name}` placeholders that appear inside
        // Polydat expression bodies outside of string literals. The
        // Polydat grammar doesn't accept `{...}` as expression syntax;
        // a `{name}` there will always fail compile with a
        // cryptic "expected expression, got LBrace". Catch it
        // here with a targeted message naming the YAML file and
        // line so the operator can jump straight to it.
        let mut invalid_polydat_braces: Vec<PolydatBraceFinding> =
            collect_polydat_brace_refs(workload);
        if !invalid_polydat_braces.is_empty() {
            invalid_polydat_braces.sort();
            invalid_polydat_braces.dedup();
            let file_path = workload_file.unwrap_or("<inline>");
            let lines: Vec<String> = invalid_polydat_braces
                .iter()
                .map(|f| {
                    let yaml_line = workload_source_text
                        .and_then(|src| find_yaml_line_for_brace(src, &f.placeholder));
                    let prefix = match yaml_line {
                        Some(n) => format!("{file_path}:{n}"),
                        None => file_path.to_string(),
                    };
                    format!(
                        "  {prefix}: in {} — `{{{}}}`. Use bare `{}`.",
                        f.location, f.placeholder, f.placeholder
                    )
                })
                .collect();
            return Err(format!(
                "`{{...}}` braces in Polydat expression context (invalid syntax).\n\
                 Polydat accepts bare identifiers; braces are only for YAML string\n\
                 interpolation (op `prepared:`/`raw:`, `cycles:`, etc.).\n{}",
                lines.join("\n"),
            ));
        }

        crate::params::check_param_names(workload.declared_params.iter())?;

        // A phase's `errors:` with nothing to fill is the spec itself,
        // and is checked before any phase runs. One with a placeholder
        // is checked when its phase resolves it. Phases are named in
        // sorted order, so two runs name the same one.
        let mut declared_specs: Vec<(&String, &String)> = workload
            .phases
            .iter()
            .filter_map(|(name, phase)| phase.errors.as_ref().map(|spec| (name, spec)))
            .filter(|(_, spec)| crate::phase_errors::scope_reads(Some(spec.as_str())).is_empty())
            .collect();
        declared_specs.sort_unstable();
        for (name, spec) in declared_specs {
            crate::phase_errors::check(spec).map_err(|e| {
                format!("phase '{name}': `errors: \"{spec}\"` is not an error spec: {e}")
            })?;
        }

        let referenced = collect_param_references(workload);
        let adapter_params: std::collections::HashSet<&'static str> =
            registered_adapter_params().into_iter().collect();
        let iter_var_names = collect_iter_var_names(workload);
        let wire_names = collect_polydat_binding_names(workload);

        // Declared/known direction: every declared param must be
        // referenced — except adapter-registered params, which
        // the driver consumes directly from the merged params
        // (e.g. `host`/`port`/`consistency` for CQL). Declaring
        // one in `params:` is how a workload surfaces the knob
        // with a default in `describe workloads` without a
        // textual `{name}` reference.
        // Every offender is named, in sorted order, so one run shows
        // the whole list and two runs show the same one.
        let mut unreferenced: Vec<&str> = workload
            .declared_params
            .iter()
            .map(|s| s.as_str())
            .filter(|name| !is_cli_param(name) && !adapter_params.contains(name))
            .filter(|name| !referenced.contains(name))
            .collect();
        unreferenced.sort_unstable();
        unreferenced.dedup();
        match unreferenced.as_slice() {
            [] => {}
            [name] => {
                return Err(format!(
                    "workload declares param '{name}' but it is never referenced as \
                     '{{{name}}}' in any op, phase, scenario, or binding. Remove it or use it."
                ));
            }
            names => {
                return Err(format!(
                    "workload declares params [{}] but none of them is ever referenced \
                     (as '{{name}}' or by bare name) in any op, phase, scenario, or \
                     binding. Remove them or use them.",
                    names.join(", ")
                ));
            }
        }

        // Undeclared direction: every curly-brace placeholder
        // must resolve. The legitimate-name set spans every
        // declaration site the runtime can satisfy:
        //   - workload.declared_params (the `params:` block)
        //   - the installed CLI param vocabulary (`cycles`, `concurrency`, …)
        //   - adapter-registered params (driver-specific config)
        //   - iter-vars from Comprehensions in the scenario tree
        //     (`k`, `limit`, `profile` from `for_each: "k in …"`)
        let declared_set: std::collections::HashSet<&str> = workload
            .declared_params
            .iter()
            .map(|s| s.as_str())
            .collect();
        let mut undeclared: Vec<&str> = referenced
            .placeholders
            .iter()
            .map(|s| s.as_str())
            .filter(|name| !declared_set.contains(*name))
            .filter(|name| !is_cli_param(name))
            .filter(|name| !adapter_params.contains(name))
            .filter(|name| !iter_var_names.contains(*name))
            .filter(|name| !wire_names.contains(*name))
            .collect();
        if !undeclared.is_empty() {
            undeclared.sort();
            return Err(format!(
                "workload references undeclared placeholder{plural} {names} — \
                 add to the `params:` block, or check for a typo. Recognised \
                 sources for `{{name}}` placeholders: workload `params:`, \
                 runner/adapter built-ins, scenario-tree iter-vars from \
                 `for_each:`/`for_combinations:`, and the names Polydat \
                 `bindings:` declare or read. A `{{name}}` refers to a name \
                 that exists; for an input that nothing declares, write it as \
                 an expression (`{{{{name}}}}`) or declare it in `bindings:` \
                 (`input name: u64`).",
                plural = if undeclared.len() == 1 { "" } else { "s" },
                names = undeclared
                    .iter()
                    .map(|n| format!("`{{{n}}}`"))
                    .collect::<Vec<_>>()
                    .join(", "),
            ));
        }
    }
    Ok(())
}
