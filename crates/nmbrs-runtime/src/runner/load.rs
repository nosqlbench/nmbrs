// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Loading one execution's workload from its arguments, before the
//! execution touches its session.

use super::*;

mod checks;
use checks::{check_params_and_placeholders, refuse_malformed_scenarios};

/// One execution's workload and the settings read from its arguments:
/// everything a run knows before it touches its session.
pub(super) struct LoadedExecution {
    /// The arguments, with the scenario shorthand written out.
    pub(super) args: Vec<String>,
    /// The `key=value` params of the command line, after any driver manifest's defaults.
    pub(super) params: HashMap<String, String>,
    /// The workload: parsed, bound to its blueprint, synthesized where it declared no phases.
    pub(super) workload: nmbrs_workload::model::Workload,
    /// Its path or catalog name; `None` for an inline `op=`.
    pub(super) workload_file: Option<String>,
    /// Whether it came from the bundled catalog.
    pub(super) workload_is_bundled: bool,
    /// Its text as written, for placing a diagnostic.
    pub(super) workload_source_text: Option<String>,
    /// The workload's params with the command line's laid over them.
    pub(super) merged_params: HashMap<String, String>,
    /// The adapter the run uses where an op names none.
    pub(super) driver: String,
    /// `cycles=`, when given.
    pub(super) explicit_cycles: Option<u64>,
    /// `concurrency=`.
    pub(super) concurrency: usize,
    /// `rate=`, when given.
    pub(super) rate: Option<f64>,
    /// `tries=`, when given.
    pub(super) tries: Option<u32>,
    /// `tags=`, when given.
    pub(super) tag_filter: Option<String>,
    /// `seq=`.
    pub(super) seq_type: SequencerType,
    /// The `errors=` spec.
    pub(super) error_spec: String,
    /// `error_rate_max=`, when given.
    pub(super) error_rate_max: Option<f64>,
    /// Whether failed phases are retried on a resume.
    pub(super) force_retry_failed: bool,
}

/// Load the workload `args` name and read the run's settings from them
/// (SRD-88 §9): resolve a driver manifest, parse the workload or
/// synthesize it from `op=`, bind an implementation to its blueprint, lay
/// the command line's params over the workload's, and check every param
/// and placeholder that can be checked from the text alone. Nothing here
/// reads or writes a session, so a single run loads before its session
/// exists, and a workload that is refused leaves none behind.
pub(super) fn load_execution(args: &[String]) -> Result<LoadedExecution, String> {
    // Detect scenario shorthand: `workload.yaml <scenario_name>` → `scenario=<name>`
    let args = normalize_args(args);
    let mut params = parse_params(&args);

    // ── SRD-109 Part 2 — driver-manifest resolution ──
    //
    // `driver=<name>` resolves a driver manifest (local
    // `drivers/<name>/driver.yaml` under the cwd first, then the
    // bundled catalog entry `drivers/<name>/driver`; both at once
    // favors the local one, with a warning). The manifest supplies
    // the implementation library (as workload= when none was
    // given, else as impl=), the backing adapter, and default
    // params at lowest precedence. A `driver=` value matching no
    // manifest is an error: `driver=` never names an adapter.
    if let Some(driver_name) = params.get("driver").cloned() {
        let (manifest, library_ref) = resolve_driver_manifest(&driver_name)?;
        // A positional `<file>.yaml` argument counts as a given
        // workload — the manifest's library must not displace it.
        let workload_given = params.contains_key("workload")
            || args
                .iter()
                .any(|a| a.ends_with(".yaml") || a.ends_with(".yml"));
        apply_driver_manifest(
            &mut params,
            &driver_name,
            manifest,
            library_ref,
            workload_given,
        )?;
    }
    let params = params;

    // Load workload — from inline op= or YAML file.
    let mut workload_file: Option<String> = None;
    // SRD-85: true when the workload came from the bundled
    // catalog — its identity is a catalog name, not a path, and
    // relative resolution context falls back to the cwd.
    let mut workload_is_bundled = false;
    let mut workload_source_text: Option<String> = None;
    let mut workload = if let Some(op_str) = params.get("op") {
        if params.contains_key("workload") {
            crate::diag!(
                crate::observer::LogLevel::Warn,
                "warning: op= overrides workload="
            );
        }
        nmbrs_workload::inline::synthesize_inline_workload(op_str)
            .map_err(|e| format!("inline workload: {e}"))?
    } else {
        let workload_raw = params
            .get("workload")
            .cloned()
            .or_else(|| {
                args.iter()
                    .find(|a| a.ends_with(".yaml") || a.ends_with(".yml"))
                    .cloned()
            })
            .ok_or("no workload specified. Use workload=file.yaml or op=\"...\"")?;

        // SRD-85 resolution: local files first (as-is, with
        // extensions, under cwd `workloads/`), then the bundled
        // catalog by exact name. Both at once is a hard error.
        match resolve_workload(&workload_raw)? {
            ResolvedWorkload::Path(workload_path) => {
                workload_file = Some(workload_path.clone());

                // SRD-72: parse_workload_from_path resolves any
                // `extends:` chain before delegating to parse_workload.
                // The merged YAML text is what the parser consumes; the
                // raw on-disk text is still kept for diagnostic
                // `<path>:<line>:<col>` reporting (no source-map across
                // include boundaries today — diagnostics on inherited
                // fields point at the merged-output position).
                let yaml_source = std::fs::read_to_string(&workload_path)
                    .map_err(|e| format!("read workload '{workload_path}': {e}"))?;
                let workload = nmbrs_workload::parse::parse_workload_from_path(
                    std::path::Path::new(&workload_path),
                    &params,
                )
                .map_err(|e| format!("parse workload: {e}"))?;
                workload_source_text = Some(yaml_source);
                workload
            }
            ResolvedWorkload::Bundled(bundled) => {
                // Catalog name is the workload identity for the
                // session (session.log, summaries, phase
                // outcomes) — bundled runs have no path.
                workload_file = Some(bundled.name.to_string());
                workload_is_bundled = true;
                // SRD-72 + SRD-85: a bundled workload's
                // `extends:` chain resolves through the catalog
                // (no directory context).
                let (merged, res_warnings) =
                    nmbrs_workload::extends::load_and_merge_bundled(bundled)
                        .map_err(|e| format!("bundled workload `{}`: {e}", bundled.name))?;
                let mut workload = nmbrs_workload::parse::parse_workload(&merged, &params)
                    .map_err(|e| format!("parse bundled workload `{}`: {e}", bundled.name))?;
                workload.resolution_warnings.extend(res_warnings);
                workload_source_text = Some(bundled.source.to_string());
                workload
            }
        }
    };

    // ── SRD-108 Part B — implementation binding (load time) ──
    //
    // Two invocation forms:
    //   workload=<impl>                  — the impl's `implements:`
    //       pulls its blueprint; the BLUEPRINT becomes the
    //       effective workload with the impl's op bodies bound in.
    //   workload=<blueprint> impl=<impl> — the blueprint is the
    //       entry point; `impl=` names the implementation, whose
    //       own `implements:` must resolve to the same blueprint.
    // All rules are load errors; by the time synthesis runs the
    // workload is ordinary and fully concrete.
    let impl_param = params.get("impl").cloned();
    if let Some(target) = workload.implements.clone() {
        if impl_param.is_some() {
            return Err(format!(
                "workload '{}' is an implementation (declares \
                 `implements:`), so `impl=` does not apply — invoke \
                 either the implementation directly or the blueprint \
                 with impl=",
                workload_file.as_deref().unwrap_or("<inline>")
            ));
        }
        workload = bind_into_declared_blueprint(
            workload,
            &target,
            workload_file.as_deref(),
            workload_is_bundled,
            &params,
        )?;
    } else if let Some(impl_ref) = impl_param {
        let base_dir = (!workload_is_bundled)
            .then(|| {
                workload_file
                    .as_deref()
                    .map(std::path::Path::new)
                    .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            })
            .flatten();
        let bundled_origin = workload_is_bundled
            .then_some(workload_file.as_deref())
            .flatten();
        let (implementation, impl_id) =
            load_secondary_workload(&impl_ref, &params, base_dir.as_deref(), bundled_origin)?;
        let declared = implementation.implements.clone().ok_or_else(|| {
            format!(
                "impl='{impl_ref}' resolves to '{impl_id}', which declares no \
             `implements:` — an implementation module must name its \
             blueprint"
            )
        })?;
        // The impl's declared target must be the SAME document the
        // operator invoked as workload=.
        // The impl doc's `implements:` resolves relative to the
        // IMPL doc's own directory (extends precedent).
        let impl_dir = std::path::Path::new(&impl_id)
            .parent()
            .map(|d| d.to_path_buf());
        let declared_id =
            workload_ref_identity(&declared, impl_dir.as_deref(), Some(impl_id.as_str()))?;
        let invoked_id = workload_file
            .clone()
            .map(|f| canonical_identity(&f))
            .unwrap_or_default();
        if declared_id != invoked_id {
            return Err(format!(
                "impl='{impl_id}' declares implements='{declared}' \
                 (resolves to '{declared_id}'), which is not the invoked \
                 workload '{invoked_id}'"
            ));
        }
        crate::diag!(
            crate::observer::LogLevel::Info,
            "implements: binding '{impl_id}' into blueprint '{invoked_id}'"
        );
        nmbrs_workload::implements::bind_implementation(&mut workload, implementation)
            .map_err(|e| format!("implements binding: {e}"))?;
    }
    {
        let unbound = nmbrs_workload::implements::unbound_abstract_slots(&workload);
        if !unbound.is_empty() {
            return Err(format!(
                "abstract op slot(s) [{}] unbound — pass impl=<workload> \
                 or invoke an implementing workload (SRD-108)",
                unbound.join(", ")
            ));
        }
    }

    // Overlay CLI params on the workload's declared params (CLI wins) so
    // synthesis (next) can read the operator's `cycles=N` / `concurrency=N`
    // overrides and promote them onto the synthetic phase. Same precedence
    // rule the session-tier services use via [`effective_params`], so a key
    // means the same thing whether declared in the workload or on the CLI.
    // Also covers the inline (`op=`) path that loaded empty params.
    workload.params = overlay_cli_params(std::mem::take(&mut workload.params), &params);

    // SRD-122: the workload's text is stored with the session, so it may
    // not give a secret param a value.
    crate::secret_params::check_workload_defaults(&workload.param_defaults)?;

    // Unification: the scenario-tree executor is the sole
    // execution path. Workloads that arrive without an
    // explicit `phases:` block (the `op=` inline form, the
    // `blocks:` shorthand, top-level `ops:` lists) get an
    // implicit `main` phase + `default` scenario synthesized
    // here. Idempotent on workloads that already declare
    // phases. See [`nmbrs_workload::model::Workload::synthesize_default_phase`].
    workload.synthesize_default_phase();

    // `{workload_dir}`: the directory the workload file is in, so a
    // workload can name a file kept beside it (the logfile adapter's
    // fixture logs, SRD-117 §3.2). It is supplied as a param, and only
    // to a workload that reads it, so every scope resolves it as it
    // does any param and a workload that never mentions it is
    // untouched. A workload that declares the name itself keeps its
    // own value. Bundled and inline workloads have no directory of
    // their own and get the working directory, as relative paths in
    // them already do.
    if !workload.params.contains_key(WORKLOAD_DIR_PARAM)
        && collect_param_references(&workload)
            .placeholders
            .contains(WORKLOAD_DIR_PARAM)
    {
        let dir = workload_file
            .as_deref()
            .filter(|_| !workload_is_bundled)
            .and_then(|file| std::path::Path::new(file).parent())
            .filter(|dir| !dir.as_os_str().is_empty())
            .map_or_else(|| ".".to_string(), |dir| dir.to_string_lossy().into_owned());
        workload.params.insert(WORKLOAD_DIR_PARAM.to_string(), dir);
        if !workload
            .declared_params
            .iter()
            .any(|p| p == WORKLOAD_DIR_PARAM)
        {
            workload
                .declared_params
                .push(WORKLOAD_DIR_PARAM.to_string());
        }
    }

    let merged_params = workload.params.clone();

    // A workload's own `driver:` param is not an adapter selector
    // (only a CLI `driver=` names a manifest, resolved above).
    if merged_params.contains_key("driver") && !params.contains_key("driver") {
        return Err(format!(
            "workload param `driver: {}` does not select an adapter; write `adapter: {}`",
            merged_params["driver"], merged_params["driver"]
        ));
    }

    // Extract core config
    let driver = merged_params
        .get("adapter")
        .cloned()
        .unwrap_or_else(|| "stdout".into());
    let explicit_cycles: Option<u64> = merged_params.get("cycles").and_then(|s| parse_count(s));
    let concurrency: usize = match merged_params.get("concurrency") {
        Some(s) => s
            .parse()
            .map_err(|_| format!("concurrency value '{s}' is not a valid integer"))?,
        None => 1,
    };
    let rate: Option<f64> = match merged_params.get("rate") {
        Some(s) => Some(
            s.parse()
                .map_err(|_| format!("rate value '{s}' is not a valid number"))?,
        ),
        None => None,
    };
    // Workload-root total-attempts budget — the `tries` sigil for the
    // conditional TriesDispenser (SRD-82 Part 3b). Absent = ops without
    // their own `tries:` run single-attempt with no retry wrapper. `N ≥ 2`
    // retries adapter-retryable op errors (CQL timeouts/overloads) up to N
    // total attempts before the failure propagates to the result level;
    // `1` = explicit single-attempt; `0` = ops fail without executing.
    let tries: Option<u32> = match merged_params.get("tries") {
        Some(s) => Some(
            s.parse()
                .map_err(|_| format!("tries value '{s}' is not a valid integer"))?,
        ),
        None => None,
    };
    let tag_filter = merged_params.get("tags").cloned();
    let seq_type = merged_params
        .get("seq")
        .map(|s| SequencerType::parse(s).unwrap_or(SequencerType::Bucket))
        .unwrap_or(SequencerType::Bucket);
    let error_spec = merged_params
        .get(crate::phase_errors::ERRORS_PARAM)
        .cloned()
        .unwrap_or_else(|| crate::phase_errors::DEFAULT_SPEC.to_string());
    crate::phase_errors::check(&error_spec)
        .map_err(|e| format!("errors=\"{error_spec}\" is not an error spec: {e}"))?;
    // `error_rate_max` — the OPT-IN session-wide error-rate circuit
    // breaker. When set, a phase fails once >this share of its ops error
    // (after a 50-op floor); per-phase `error_rate_max:` overrides it.
    // NO default (SRD-82 §"AggregateGuard retired as a default"): the
    // former silent 0.1 default was hidden, non-optional, and possibly
    // not what the operator wanted — operators built duplicate
    // `stop_when` backstops precisely because this one was invisible.
    // Aggregate health belongs to visible, workload-authored `stop_when`
    // conditions (SRD-83); this knob remains only as an explicit opt-in.
    let error_rate_max: Option<f64> = match merged_params.get("error_rate_max") {
        Some(s) => match s.trim().parse::<f64>() {
            Ok(v) if v >= 0.0 => Some(v),
            _ => {
                eprintln!(
                    "error: error_rate_max must be a non-negative number \
                           (e.g. 0.1 = 10%); got '{s}'"
                );
                std::process::exit(2);
            }
        },
        None => None,
    };
    // SRD-44 §"--force-retry-failed": when set on a resume
    // invocation, prepend a `.*:retry,warn` rule to the errors
    // cascade so any failure surfaces a retry rather than the
    // workload's normal stop / fail behaviour. Idempotent: when
    // set on a fresh run, it still applies (doesn't gate on
    // is_resume) — operators who want the override on a fresh
    // run get it; operators who pass it accidentally without
    // resume= get the same generous-retry policy they'd see on
    // resume.
    let force_retry_failed = params.get("force_retry_failed").map_or(Ok(false), |s| {
        nmbrs_workload::boolean::parse_bool("force_retry_failed", s)
    })? || args.iter().any(|a| a == "--force-retry-failed");
    if force_retry_failed {
        crate::diag!(
            crate::observer::LogLevel::Info,
            "--force-retry-failed: every phase's errors cascade is prefixed with '{}'",
            crate::phase_errors::FORCED_RETRY_RULE
        );
    }

    // Before any check that reads the scenario tree: a node the
    // parser could not make is missing from it, and what a later
    // check says of the tree would be said of the wrong one.
    refuse_malformed_scenarios(&workload)?;

    check_params_and_placeholders(
        &args,
        &params,
        &workload,
        workload_file.as_deref(),
        workload_source_text.as_deref(),
    )?;

    // SRD-113: every `@<view>` the report names is a view a scenario
    // node declares, and a table keyed by one is well formed with the
    // view's labels. A report that names none asks nothing of the
    // anchors here; what is wrong with them is its synthesized
    // report's to say.
    if workload.report.names_views() {
        let views = nmbrs_workload::report_synth::anchor_views(&workload)?;
        workload.report.check_views(&views)?;
    }

    Ok(LoadedExecution {
        args,
        params,
        workload,
        workload_file,
        workload_is_bundled,
        workload_source_text,
        merged_params,
        driver,
        explicit_cycles,
        concurrency,
        rate,
        tries,
        tag_filter,
        seq_type,
        error_spec,
        error_rate_max,
        force_retry_failed,
    })
}
