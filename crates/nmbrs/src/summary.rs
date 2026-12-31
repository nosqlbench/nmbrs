// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! `nmbrs summary` — render a summary report from any
//! `metrics.db` produced by a previous run.
//!
//! Internally calls the same
//! [`nmbrs_metrics::reporters::sqlite::SqliteReporter::format_summary`]
//! that the workload-end-of-run path uses (via
//! [`nmbrs_runtime::runner::report_config_from_summary`]). Two
//! call sites, one source of truth for what a summary looks
//! like.
//!
//! Usage:
//!
//! ```text
//!   nmbrs summary                                # list stored
//!   nmbrs summary all                            # render every stored
//!   nmbrs summary --name recall_v1               # render stored by name
//!   nmbrs summary "recall; mean(recall) over profile~label"
//!   nmbrs summary "*"                            # all-metrics ad-hoc
//!   nmbrs summary --name recall_v1 --create "recall; mean(recall)"
//!                                               # persist + render
//!   nmbrs summary --db /path/to/metrics.db ...   # override db
//!   nmbrs summary --format csv --output out.csv  # ad-hoc with format
//! ```
//!
//! Defaults:
//! - `--db`: `logs/latest/metrics.db` (the symlink the runner
//!   refreshes after each session — same path the in-run
//!   summary picks up).
//! - `--format`: `md` (Markdown table; matches what the runner
//!   produces today). Override per-call with `--format md|csv`.
//! - `--output`: `<db_dir>/<basename>_summary.<format>`. A
//!   bare basename in `--output` gets the format-derived
//!   extension appended; a path with an extension is used
//!   verbatim.
//!
//! Five resolution modes:
//!
//! 1. **Bare** (`nmbrs summary`) — list every stored named
//!    summary in the db so the user can pick (or hint at
//!    literal-spec usage when the db has none).
//! 2. **All stored** (`summary all`) — render every stored
//!    table: those the session's report declares, and those a
//!    `--create` stored in the session. Format and output
//!    filename derive from each stored name (e.g.
//!    `recallnmore.csv` → CSV).
//! 3. **Stored by name** (`summary --name <NAME>`) —
//!    regenerate that single named report. Errors if no
//!    stored entry matches.
//! 4. **Ad-hoc literal spec** (`summary "<spec text>"` with
//!    no `--name`) — render a one-off report. `*` is just
//!    "all metrics" in the DSL and routes here.
//! 5. **Persist + render** (`summary --name <NAME> --create
//!    "<spec>"`) — saves the spec as the session's row
//!    `summary.<NAME>` and renders it. Future `summary --name
//!    <NAME>` calls replay it, and `summary all` renders it with
//!    the rest. A name the session's report already declares is
//!    refused: a stored table has a name of its own.

use std::path::{Path, PathBuf};

use nmbrs_metrics::reporters::sqlite::{SqliteReporter, derive_name_and_format};
use nmbrs_runtime::runner::report_config_from_summary;
use nmbrs_workload::model::SummaryConfig;

use crate::table_render::TableRendering;

/// Best-effort lookup of stored summary names from a metrics
/// db. Returns an empty Vec when the path doesn't exist or the
/// db can't be opened — callers (e.g. shell completion) read
/// this before any user action and shouldn't surface partial
/// failures.
pub fn list_stored_summary_names(db_path: &Path) -> Vec<String> {
    if !db_path.exists() {
        return Vec::new();
    }
    // TODO(SRD-93 A4): a read (shell completion) through the
    // read-write opener, which also runs `create_schema`. Owed the
    // same read-only reporter opener as `replay`.
    let Ok(reporter) = SqliteReporter::new(db_path) else {
        return Vec::new();
    };
    let mut names: Vec<String> = reporter
        .read_stored_summaries()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    for (name, _) in reporter.read_created_tables() {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// Best-effort lookup of named summaries declared in a workload
/// YAML's `summary:` block. Same shape as
/// [`list_stored_summary_names`] but sourced from the file —
/// useful for `nmbrs summary --name <TAB> workload=…` when no
/// matching session has been recorded yet.
pub fn list_workload_summary_names(workload_path: &Path) -> Vec<String> {
    load_workload_summaries(workload_path)
        .map(|specs| specs.into_iter().map(|(n, _)| n).collect())
        .unwrap_or_default()
}

/// Read a workload YAML's `report:` block and return
/// `(name, spec_text)` pairs for every `table` item, in
/// declaration order (SRD-46).
fn load_workload_summaries(path: &Path) -> Result<Vec<(String, String)>, String> {
    let workload = nmbrs_runtime::runner::load_bound_workload_from_path(
        path,
        &std::collections::HashMap::new(),
    )
    .map_err(|e| format!("parse: {e}"))?;
    let entries: Vec<(String, String)> = workload
        .report
        .items()
        .filter(|i| matches!(i.kind, nmbrs_workload::report::Kind::Table))
        .map(|i| (i.name.clone(), i.body.clone()))
        .collect();
    Ok(entries)
}

/// Render a table of MetricsQL columns (SRD-46 v2) over one session.
///
/// `format` is `md` or `csv`; anything else renders as markdown, the
/// convention of the older summary path.
///
/// `scope` is what the table's place in its report adds to each of
/// its queries (SRD-113): the labels of the views it is keyed by,
/// which its `group_by` already names, and the tuple one rendering of
/// a split is restricted to.
fn render_declared_table(
    db_path: &Path,
    cfg: &SummaryConfig,
    reference: &[nmbrs_workload::report::ReferenceSeries],
    format: &str,
    table_name: &str,
    scope: &crate::report_views::ViewScope,
) -> Result<TableRendering, String> {
    let selection = table_selection(&cfg.raw)?;
    match crate::report_source::ReportSource::open(db_path, selection, reference)? {
        Some(source) => crate::table_render::render(
            &source.within(scope.clone()),
            &cfg.table,
            format,
            table_name,
        ),
        // A session with no samples yet has no rows for any table.
        None => Ok(TableRendering::empty()),
    }
}

/// The executions a table reads (SRD-77): its `executions:`
/// directive's, and the latest of each instance when it has none. The
/// data source applies the selection, so nothing names an `exec_id`.
pub(crate) fn table_selection(
    raw: &str,
) -> Result<nmbrs_metrics::queryapi::sqlite::ExecutionSelection, String> {
    Ok(raw
        .lines()
        .find_map(|l| l.trim().strip_prefix("executions:"))
        .map(|v| crate::plot_metrics::parse_execution_selection(v.trim()))
        .transpose()?
        .unwrap_or(nmbrs_metrics::queryapi::sqlite::ExecutionSelection::LatestPerInstance))
}

/// Render the tables an invocation names.
///
/// Returns one message for each table that could not be rendered: a
/// column that did not evaluate, a unit that could not be converted.
/// Each is also printed where it happened. The caller decides what a
/// failure costs; a table with no rows is not one.
pub fn summary_command(args: &[String]) -> Vec<String> {
    summary_tables(args, None)
}

/// [`summary_command`], for a report that renders one of its tables.
///
/// `scope` is that table's, which the report resolved (SRD-113). With
/// `None` the command stands alone: a stored table it renders by name
/// is keyed by the views it was stored with, and one that is split is
/// refused, since laying out its renderings is the report's.
pub(crate) fn summary_tables(
    args: &[String],
    scope: Option<&crate::report_views::ViewScope>,
) -> Vec<String> {
    let opts = parse_args(args);

    // Resolve the effective db path. With one db (or none) the
    // path is used as-is. Several dbs are read as one store that
    // holds every session's series, each its own session's
    // (SRD-116 §13), built from copies that are removed when the
    // tables are drawn.
    let primary_db = opts
        .db
        .clone()
        .unwrap_or_else(nmbrs_runtime::session::latest_metrics_db);
    let effective_dbs: Vec<PathBuf> = if opts.dbs.is_empty() {
        vec![primary_db.clone()]
    } else {
        opts.dbs.clone()
    };
    for db in &effective_dbs {
        if !db.exists() {
            eprintln!(
                "nmbrs report table: metrics db not found at '{}'.",
                db.display()
            );
            eprintln!();
            eprintln!("Did a previous run finish? `logs/latest/` should be");
            eprintln!("a symlink to the most recent session directory.");
            eprintln!("Override with --db <path>.");
            crate::report_sessions::exit(1);
        }
    }
    let sessions_together: Option<crate::report_sessions::Snapshot> = if effective_dbs.len() > 1 {
        // A table is stored in a session's db, and the store the
        // sessions are read from together is no session's.
        if opts.create {
            eprintln!(
                "nmbrs report table: --create stores a table in one session's db; \
                 {} were given. Name the one to store it in.",
                effective_dbs.len()
            );
            crate::report_sessions::exit(1);
        }
        match crate::report_sessions::Snapshot::take(&effective_dbs) {
            Ok(snapshot) => Some(snapshot),
            Err(e) => {
                eprintln!("nmbrs report table: {e}");
                crate::report_sessions::exit(1);
            }
        }
    } else {
        None
    };
    let db_path: PathBuf = match &sessions_together {
        Some(snapshot) => snapshot.render_db.clone(),
        None => effective_dbs[0].clone(),
    };
    // Output paths anchor on the primary (first) db, not the
    // sessions' working copies — keeps artifacts alongside real
    // session data.
    let output_anchor: PathBuf = effective_dbs[0].clone();

    let mut reporter = match SqliteReporter::new(&db_path) {
        Ok(r) => r,
        Err(e) => {
            eprintln!(
                "nmbrs report table: failed to open '{}': {e}",
                db_path.display()
            );
            crate::report_sessions::exit(1);
        }
    };

    // Six cases, decided by combinations of `--name`,
    // `--create`, and the bare positional spec:
    //
    //   1. Bare `summary` (no flags, no positional)
    //                                          → error, list stored.
    //   2. `summary all` (positional only)     → every stored.
    //   3. `summary --name N` (no `--create`, no positional)
    //                                          → render stored N.
    //   4. `summary <spec>` (positional only)  → ad-hoc literal.
    //   5. `summary --name N --create <spec>`  → persist <spec>
    //      under N, then render the new entry.
    //   6. Combinations the contract forbids   → hard error.
    // Source named summaries: `workload=<path>` overrides the
    // metrics db's `session_metadata` table. Useful before any
    // run has happened, or when the workload's `summary:` block
    // has been edited and the user wants the new spec applied
    // to existing data.
    //
    // Either way the tables are resolved as `nmbrs report` resolves
    // them: the same items, with the params the session ran with, and
    // the reference series the report declares beside them. Tables a
    // workload does not declare but a report would synthesize from
    // its fixtures are that command's, and are not listed here.
    let resolved = match crate::report_cmd::resolve_items(
        opts.workload.as_deref(),
        Some(&output_anchor),
        false,
        &crate::report_cmd::ParamOverlay::of_cli(crate::report_inputs::cli_params(args)),
    ) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("nmbrs report table: {e}");
            crate::report_sessions::exit(1);
        }
    };
    let reference = resolved.reference;
    // What each stored table takes from the views of its report.
    let mut stored_keys: std::collections::HashMap<String, Vec<String>> = Default::default();
    let mut stored_split: std::collections::HashMap<String, Vec<String>> = Default::default();
    let declared: Vec<(String, String)> = if resolved.synthesized {
        Vec::new()
    } else {
        resolved
            .items
            .into_iter()
            .filter(|i| matches!(i.kind, nmbrs_workload::report::Kind::Table))
            .map(|i| {
                stored_keys.insert(i.name.clone(), i.view_keys);
                stored_split.insert(i.name.clone(), i.split_by);
                (i.name, i.body)
            })
            .collect()
    };
    // The stored tables: those the report declares, then those a
    // `--create` stored in the session. `--create` refuses a name the
    // report declares, so the two share one only where the report in
    // hand is not the one the table was created beside (`workload=`
    // names another, or a later execution declared the name). The
    // report's table is then the one of that name, and the note says
    // so.
    let mut stored = declared.clone();
    for (name, spec) in reporter.read_created_tables() {
        if declared
            .iter()
            .any(|(declared_name, _)| *declared_name == name)
        {
            eprintln!(
                "nmbrs report table: the report declares a table '{name}', and one of that \
                 name was stored in the session with --create: the report's is the one read"
            );
        } else {
            stored.push((name, spec));
        }
    }
    // A stored table is rendered as stored; a literal one has only
    // the scope it was handed.
    let renders_stored = matches!(
        (opts.name.as_deref(), opts.create, opts.spec.as_deref()),
        (Some(_), false, None) | (None, false, Some("all"))
    );
    let to_render: Vec<(String, SummaryConfig)> =
        match (opts.name.as_deref(), opts.create, opts.spec.as_deref()) {
            // Case 6a: --create without --name has no place to
            // store the spec. Reject early with a clear message.
            (None, true, _) => {
                eprintln!("nmbrs report table: --create requires --name <NAME>");
                crate::report_sessions::exit(1);
            }
            // Case 4b: --name + positional spec without --create
            // = render the ad-hoc spec under that name. The name
            // drives the standalone output filename
            // (`<name>_summary.md`) and the markdown report's
            // section identifier so concurrent ad-hoc renders
            // (e.g. SRD-46 companion tables, one per plot) get
            // distinct sections instead of stomping on a single
            // shared `default` slot. Add `--create` only when
            // you want the spec persisted to the db for replay.
            (Some(name), false, Some(spec_text)) => literal_spec(spec_text, Some(name)),
            // Case 5: persist + render.
            (Some(name), true, Some(spec_text)) => {
                if declared
                    .iter()
                    .any(|(declared_name, _)| declared_name == name)
                {
                    eprintln!(
                        "nmbrs report table: --create: the session's report already declares \
                         a table '{name}'. A stored table needs a name of its own."
                    );
                    crate::report_sessions::exit(1);
                }
                let cfg = parse_spec_or_exit(name, spec_text);
                // A stored table is a row of one session (SRD-77
                // §Invariants, 6), so the store must say which. It is
                // read back by `read_created_tables`.
                let stored = match reporter.sessions().as_slice() {
                    [session] => {
                        reporter.set_session_metadata(session, &format!("summary.{name}"), &cfg.raw)
                    }
                    [] => Err("the store names no session to keep the table for".to_string()),
                    several => Err(format!(
                        "the store holds {} sessions, and a stored table is one session's: \
                         name one session's own db",
                        several.len()
                    )),
                };
                if let Err(e) = stored {
                    eprintln!("nmbrs report table: --create: {e}");
                    crate::report_sessions::exit(1);
                }
                eprintln!(
                    "created: summary.{name} → {} (in {})",
                    cfg.raw.lines().next().unwrap_or("").trim(),
                    db_path.display()
                );
                vec![(name.to_string(), cfg)]
            }
            // Case 6c: --create --name N but no spec — nothing to
            // persist.
            (Some(_), true, None) => {
                eprintln!("nmbrs report table: --create --name <NAME> needs a positional spec");
                crate::report_sessions::exit(1);
            }
            // Case 3: render stored by name.
            (Some(name), false, None) => {
                let Some((found, raw)) = stored.iter().find(|(n, _)| n == name) else {
                    eprintln!(
                        "nmbrs report table: no stored summary named '{name}' in '{}'",
                        db_path.display()
                    );
                    if !stored.is_empty() {
                        eprintln!();
                        eprintln!("Available:");
                        for (n, _) in &stored {
                            eprintln!("  {n}");
                        }
                    }
                    crate::report_sessions::exit(1);
                };
                return_stored_or_literal(found, raw)
            }
            // Case 2: render every stored.
            (None, false, Some("all")) => {
                if stored.is_empty() {
                    eprintln!(
                        "nmbrs report table: '{}' has no stored named \
                           summaries to render. Use `nmbrs summary '*'` \
                           for an ad-hoc all-metrics report, or \
                           `--name <N> --create <spec>` to persist \
                           one first.",
                        db_path.display()
                    );
                    crate::report_sessions::exit(1);
                }
                stored
                    .into_iter()
                    .map(|(name, raw)| {
                        let cfg = parse_spec_or_exit(&name, &raw);
                        (name, cfg)
                    })
                    .collect()
            }
            // Case 4: ad-hoc literal spec (no `--name`, no
            // `--create`). Includes the `*` wildcard, which is just
            // a literal spec the DSL knows how to parse.
            (None, false, Some(spec_text)) => literal_spec(spec_text, None),
            // Case 1: bare. List stored, or hint at literal-spec
            // mode if nothing is persisted yet.
            (None, false, None) => {
                if stored.is_empty() {
                    eprintln!(
                        "nmbrs report table: '{}' has no stored named \
                           summaries.",
                        db_path.display()
                    );
                    eprintln!();
                    eprintln!("Pass a literal spec to render an ad-hoc report:");
                    eprintln!("  nmbrs summary '*'                  # all metrics");
                    eprintln!("  nmbrs summary 'recall; mean(...)'  # custom DSL");
                    eprintln!();
                    eprintln!("Use `--name <N> --create <spec>` to persist a");
                    eprintln!("spec into the db so future runs can replay it.");
                } else {
                    eprintln!(
                        "nmbrs report table: '{}' has stored named summaries —",
                        db_path.display()
                    );
                    eprintln!("pick one with --name, or use `summary all` for every.");
                    eprintln!();
                    eprintln!("Available:");
                    for (name, raw) in &stored {
                        let preview = raw.lines().next().unwrap_or("").trim();
                        let preview = if preview.len() > 60 {
                            format!("{}…", &preview[..60])
                        } else {
                            preview.to_string()
                        };
                        eprintln!("  {name:<24}  {preview}");
                    }
                    eprintln!();
                    eprintln!("Examples:");
                    eprintln!("  nmbrs summary all                       # render every stored");
                    eprintln!("  nmbrs summary --name {}", stored[0].0);
                }
                crate::report_sessions::exit(1);
            }
        };

    // When a single ad-hoc report is requested AND the user
    // gave `--output`, that path applies to the one report
    // (whether it has an extension or not). When multiple
    // reports are produced, `--output` would be ambiguous —
    // ignored with a warning.
    let multiple = to_render.len() > 1;
    if multiple && opts.output.is_some() {
        eprintln!(
            "warning: --output is ignored when multiple summaries \
                   are rendered; falling back to per-name filenames in \
                   the db's session directory."
        );
    }

    let cli_format = opts.format.clone();
    // SRD-46 routing, resolved once for this invocation. `none`
    // suppresses every sink — the item still resolves and still
    // reports "no rows" diagnostics, it just isn't delivered.
    let dests = opts.destinations();
    let to_session = dests.contains(&nmbrs_workload::report::Destination::SessionDir);
    let to_html = dests.contains(&nmbrs_workload::report::Destination::Html);
    let to_stdout = dests.contains(&nmbrs_workload::report::Destination::Stdout);
    let to_stderr = dests.contains(&nmbrs_workload::report::Destination::Stderr);
    let mut any_nonempty = false;
    let mut failures: Vec<String> = Vec::new();
    for (name, cfg) in &to_render {
        // Format precedence: CLI `--format` wins; otherwise
        // derive from the stored name's suffix; default to md.
        let (basename, derived_format) = derive_name_and_format(name);
        let format = cli_format.clone().unwrap_or(derived_format);
        // The table's scope (SRD-113): the one its report handed
        // over, or, standing alone, the views it was stored with.
        let own_scope;
        let scope = match scope {
            Some(given) => given,
            None => {
                if renders_stored
                    && let Some(split) = stored_split.get(name).filter(|s| !s.is_empty())
                {
                    let message = format!(
                        "table '{name}' is split by `{}`, one rendering for each tuple. \
                         `nmbrs report {name}` renders them",
                        split.join(", ")
                    );
                    eprintln!("nmbrs report table: {message}");
                    failures.push(message);
                    continue;
                }
                own_scope = crate::report_views::ViewScope {
                    by: renders_stored
                        .then(|| stored_keys.get(name).cloned())
                        .flatten()
                        .unwrap_or_default(),
                    only: Vec::new(),
                };
                &own_scope
            }
        };
        // SRD-46 v2: native metricsql tables route through a
        // dedicated renderer; legacy DSL tables stay on the
        // SqliteReporter path.
        let rendered = if !cfg.table.columns.is_empty() {
            match render_declared_table(&db_path, cfg, &reference, &format, name, scope) {
                Ok(s) => s,
                Err(e) => {
                    let message = format!("table '{name}': {e}");
                    eprintln!("nmbrs report table: {message}");
                    failures.push(message);
                    continue;
                }
            }
        } else if !scope.is_empty() {
            // The older form has no queries to key or restrict.
            let message = format!(
                "table '{name}' takes a view, and is written in the older `metric=` form, \
                 which has no queries to group by the view's labels. Write its columns as \
                 `query:` or `column` blocks"
            );
            eprintln!("nmbrs report table: {message}");
            failures.push(message);
            continue;
        } else {
            // SRD-77 — default to the latest execution's data
            // when the operator hasn't explicitly opted into an
            // aggregate read. Each session numbers its own
            // executions, so "latest" is each session's own, for
            // the one session of a metrics.db and for each of
            // several read together (SRD-116 §13). Emit the
            // multi-exec banner so the operator sees which
            // execution they're seeing.
            let session_dir = db_path
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_default();
            nmbrs_runtime::refine_plan::warn_multi_execution_default(&session_dir);
            let report_cfg = report_config_from_summary(
                cfg,
                nmbrs_metrics::reporters::sqlite::SummaryExecutions::LatestOfEachSession,
            );
            for unselected in reporter.unselected_columns(&report_cfg) {
                eprintln!(
                    "nmbrs report table: table '{name}': `{unselected}` selects no measure this \
                     session recorded; the table is drawn without it."
                );
            }
            // The legacy SQL renderer has one form, used for both destinations.
            let legacy = reporter.format_summary_with_format(&report_cfg, &format);
            TableRendering {
                html: crate::report_html::prose(&legacy),
                console: legacy.clone(),
                markdown: legacy,
            }
        };
        if rendered.is_empty() {
            eprintln!(
                "nmbrs report table: '{name}' produced no rows \
                       (db='{}').",
                db_path.display()
            );
            continue;
        }
        any_nonempty = true;
        let output_path = if !multiple && opts.output.is_some() {
            resolve_output_path(opts.output.as_deref(), &format, &output_anchor)
        } else {
            default_output_path(&basename, &format, &output_anchor)
        };
        if to_session {
            if let Some(parent) = output_path.parent()
                && !parent.as_os_str().is_empty()
                && !parent.exists()
                && let Err(e) = std::fs::create_dir_all(parent)
            {
                eprintln!(
                    "nmbrs report table: failed to create output dir '{}': {e}",
                    parent.display()
                );
                crate::report_sessions::exit(1);
            }
            // The artifact gets the GFM form — one header row, `<br>`-wrapped
            // headings — so it stays a real table when rendered. No fence needed.
            if let Err(e) = std::fs::write(&output_path, &rendered.markdown) {
                eprintln!(
                    "nmbrs report table: failed to write '{}': {e}",
                    output_path.display()
                );
                crate::report_sessions::exit(1);
            }
            nmbrs_runtime::report_manifest::wrote_artifact(&output_path);
            eprintln!("summary: {}", output_path.display());
        }

        // The table's section: in the framing markdown report (default
        // `<db_dir>/summary.md`), and in that file's HTML document.
        let report_path = opts.report.clone().unwrap_or_else(|| {
            let dir = output_anchor
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| PathBuf::from("."));
            dir.join("summary.md")
        });
        let label = opts
            .label
            .clone()
            .unwrap_or_else(|| nmbrs_workload::report::heading::prettify_name(&basename));
        let heading_display =
            crate::report::section_heading(opts.headings, &label, "table", opts.figure_num);
        if to_html {
            crate::report_html::section(
                &report_path,
                &basename,
                &heading_display,
                rendered.html.clone(),
            );
        }

        // Upsert into the markdown report. Only Markdown summaries embed
        // inline; CSV/other formats record a link to the file
        // since rendering them inline would be unreadable.
        if to_session && !opts.report_disabled {
            // Don't recursively upsert into the same file we're
            // rendering when --output happens to be summary.md.
            if report_path != output_path {
                let body = if format == "md" {
                    // Embedded in a markdown document, so the GFM form.
                    rendered.markdown.clone()
                } else {
                    let leaf = output_path
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| output_path.to_string_lossy().into_owned());
                    format!("[{leaf}]({leaf})\n")
                };
                let mode = opts.report_mode.unwrap_or(crate::report::WriteMode::Update);
                match crate::report::write_named_section(
                    &report_path,
                    &basename,
                    &heading_display,
                    &body,
                    mode,
                ) {
                    Ok(true) => {}
                    Ok(false) => eprintln!(
                        "report: {} (skipped — section exists, --add-to-markdown mode)",
                        report_path.display()
                    ),
                    Err(e) => eprintln!(
                        "warning: failed to update report '{}': {e}",
                        report_path.display()
                    ),
                }
            }
        }

        // Console form, on whichever stream the routing named.
        // With multiple reports, prefix each with a separator
        // banner so a piped consumer can distinguish them.
        if to_stdout {
            if multiple {
                println!("=== {name} → {} ===", output_path.display());
            }
            print!("{}", rendered.console);
        }
        if to_stderr {
            if multiple {
                eprintln!("=== {name} → {} ===", output_path.display());
            }
            eprint!("{}", rendered.console);
        }
    }
    if !any_nonempty && !opts.empty_ok {
        crate::report_sessions::exit(1);
    }
    failures
}

/// Default output path for a single summary: live in the db's
/// session directory, named `<basename>_summary.<format>`.
fn default_output_path(basename: &str, format: &str, db_path: &Path) -> PathBuf {
    let dir = db_path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    dir.join(format!("{basename}_summary.{format}"))
}

/// Wrap a stored hit into the `to_render` shape.
fn return_stored_or_literal(name: &str, raw: &str) -> Vec<(String, SummaryConfig)> {
    vec![(name.to_string(), parse_spec_or_exit(name, raw))]
}

/// Parse a table's spec, or say why it does not parse and exit.
///
/// A spec that does not parse is the operator's to fix: rendering
/// what could be read of it would show a table that is not the one
/// that was declared.
fn parse_spec_or_exit(name: &str, raw: &str) -> SummaryConfig {
    match SummaryConfig::parse(raw) {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("nmbrs report table: table '{name}': {e}");
            crate::report_sessions::exit(1);
        }
    }
}

/// Wrap an ad-hoc literal spec into the `to_render` shape, using
/// `override_name` if supplied (currently unused — the new CLI
/// reserves names for stored entries) else `"default"`.
fn literal_spec(spec: &str, override_name: Option<&str>) -> Vec<(String, SummaryConfig)> {
    let name = override_name.unwrap_or("default").to_string();
    let cfg = parse_spec_or_exit(&name, spec);
    vec![(name, cfg)]
}

/// Resolve the output path:
/// - `--output <path>`: as-is if it has any extension, otherwise
///   append `.{format}`.
/// - no `--output`: same directory as the metrics db, basename
///   `summary.{format}`.
fn resolve_output_path(
    user_output: Option<&str>,
    format: &str,
    db_path: &std::path::Path,
) -> PathBuf {
    match user_output {
        Some(path) => {
            let p = PathBuf::from(path);
            if p.extension().is_none() {
                let mut q = p;
                q.set_extension(format);
                q
            } else {
                p
            }
        }
        None => {
            let dir = db_path
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| PathBuf::from("."));
            dir.join(format!("summary.{format}"))
        }
    }
}

#[derive(Default)]
struct SummaryOpts {
    /// Bare positional. With `--create`, this is the spec to
    /// persist. Without `--name`, this is the ad-hoc literal
    /// spec to render. With `--name` and no `--create`, this
    /// must be empty (the user is referring to a stored name).
    spec: Option<String>,
    /// Reference to a stored named summary
    /// (`--name <NAME>`). Without `--create`, looks up the
    /// stored entry — error if missing. With `--create`,
    /// names the new entry being persisted from `spec`.
    name: Option<String>,
    /// Persist a new named summary (`--create`). Requires
    /// both `--name <NAME>` and a positional `<spec>`.
    create: bool,
    /// First-given db; preserved separately so the existing
    /// "single-db" diagnostic and default-output-path code
    /// works unchanged.
    db: Option<PathBuf>,
    /// Every db given via `--db` (repeatable, or
    /// comma-separated). When more than one is present, the
    /// tables read them as one store that holds every session's
    /// series, each with its `session` label (SRD-116 §13): an
    /// aggregation that leaves `session` out covers every
    /// session, and one that keeps it gives each session's.
    dbs: Vec<PathBuf>,
    format: Option<String>,
    output: Option<String>,
    /// Source named summaries from a workload YAML's
    /// `summary:` block instead of the metrics db's
    /// `session_metadata`. Useful before any run has happened,
    /// or to overlay a fresh spec set on existing data.
    workload: Option<PathBuf>,
    /// Path to the framing markdown report. Each rendered
    /// summary is upserted as a `## summary: <name>` section.
    /// Default: `<db_dir>/summary.md`. `--report=skip` to
    /// suppress.
    report: Option<PathBuf>,
    /// Collision policy. `--update-markdown` (default) replaces
    /// existing same-anchor sections in place; `--add-to-markdown`
    /// only appends when no section under the same anchor
    /// exists, leaving existing content untouched.
    report_mode: Option<crate::report::WriteMode>,
    /// True when `--report=skip` / `--no-report` is passed.
    report_disabled: bool,
    /// SRD-46: figure number injected by `nmbrs report` for
    /// markdown heading prefix.
    figure_num: Option<usize>,
    /// How the section heading is written (`--headings`, the
    /// report document's `headings` forwarded by `nmbrs report`).
    headings: nmbrs_workload::report::Headings,
    /// SRD-46: display label injected by `nmbrs report`. Falls
    /// back to a prettified name.
    label: Option<String>,
    /// `--empty-ok` — an all-empty render returns instead of
    /// `exit(1)`. Injected by the `nmbrs report` pipeline (and the
    /// post-run auto-render): a report table whose phases did not
    /// run this session legitimately has no rows, and one empty
    /// table must not abort the remaining items — or the process.
    empty_ok: bool,
    /// SRD-46 `--to` — where this render is delivered. `None` ⇒
    /// the historical default (session dir + stdout), which is
    /// what a hand-typed `nmbrs summary` should do. The `nmbrs
    /// report` pipeline forwards the workload's declared routing
    /// here for the automatic end-of-run render, where stdout is
    /// NOT part of the default.
    to: Option<Vec<nmbrs_workload::report::Destination>>,
}

impl SummaryOpts {
    /// The effective destination set: the declared routing, or
    /// the hand-typed default.
    fn destinations(&self) -> Vec<nmbrs_workload::report::Destination> {
        use nmbrs_workload::report::Destination as D;
        self.to
            .clone()
            .unwrap_or_else(|| vec![D::SessionDir, D::Stdout])
    }
}

/// Whether a token is a `key=value` run/read param (`phases=…`, `cycles=…`)
/// rather than a summary spec.
///
/// These reach the renderer because callers forward their whole argument tail.
/// Without this test the first one became `opts.spec` — an ad-hoc spec whose
/// directives are all unrecognised, which renders the DEFAULT summary table
/// under the requested item's name and file: `nmbrs report table compaction_shape
/// phases=load` produced a generic activity table titled "Summary" and
/// reported success. A key=value token is never a spec: a spec body starts with
/// a directive keyword, and `key=value` with no space is the param shape.
fn is_kv_param_token(tok: &str) -> bool {
    let Some((key, _)) = tok.split_once('=') else {
        return false;
    };
    !key.is_empty()
        && !key.contains(char::is_whitespace)
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
}

fn parse_args(args: &[String]) -> SummaryOpts {
    let mut opts = SummaryOpts::default();
    // `--session` / `--session-path` / `--session-name` resolve
    // to a session dir uniformly across read-side tools — see
    // `nmbrs_runtime::session::read_session_dir`. `--db` below
    // overrides this when it's given explicitly.
    if let Some(session_dir) = nmbrs_runtime::session::read_session_dir(args) {
        opts.db = Some(session_dir.join("metrics.db"));
    }
    let mut iter = args.iter().peekable();
    while let Some(a) = iter.next() {
        match a.as_str() {
            "--db" => {
                if let Some(v) = iter.next() {
                    for path in v.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        opts.dbs.push(PathBuf::from(path));
                    }
                    if opts.db.is_none() {
                        opts.db = opts.dbs.first().cloned();
                    }
                }
            }
            "--format" => {
                if let Some(v) = iter.next() {
                    opts.format = Some(v.clone());
                }
            }
            "--output" => {
                if let Some(v) = iter.next() {
                    opts.output = Some(v.clone());
                }
            }
            "--name" => {
                if let Some(v) = iter.next() {
                    opts.name = Some(v.clone());
                }
            }
            "--label" => {
                if let Some(v) = iter.next() {
                    opts.label = Some(v.clone());
                }
            }
            // SRD-46 output routing. Absent ⇒ the historical
            // default (session dir + stdout), which is what an
            // operator typing `nmbrs summary` expects to see.
            "--to" => {
                if let Some(v) = iter.next() {
                    match nmbrs_workload::report::Destination::parse_list(v) {
                        Ok(d) => opts.to = Some(d),
                        Err(e) => {
                            eprintln!("nmbrs report table: --to: {e}");
                            crate::report_sessions::exit(2);
                        }
                    }
                }
            }
            "--figure-num" => {
                if let Some(v) = iter.next()
                    && let Ok(n) = v.parse::<usize>()
                {
                    opts.figure_num = Some(n);
                }
            }
            "--headings" => match iter.next().map(|v| crate::report::parse_headings(v)) {
                Some(Ok(h)) => opts.headings = h,
                Some(Err(e)) => {
                    eprintln!("nmbrs report table: {e}");
                    crate::report_sessions::exit(2);
                }
                None => {
                    eprintln!("nmbrs report table: --headings takes numbered or plain");
                    crate::report_sessions::exit(2);
                }
            },
            "--create" => {
                opts.create = true;
            }
            "--report" | "--update-markdown" => {
                if let Some(v) = iter.next() {
                    if v == "skip" || v.is_empty() {
                        opts.report_disabled = true;
                    } else {
                        opts.report = Some(PathBuf::from(v));
                        opts.report_mode = Some(crate::report::WriteMode::Update);
                    }
                }
            }
            "--add-to-markdown" => {
                if let Some(v) = iter.next() {
                    opts.report = Some(PathBuf::from(v));
                    opts.report_mode = Some(crate::report::WriteMode::AddIfMissing);
                }
            }
            "--no-report" => opts.report_disabled = true,
            "--empty-ok" => opts.empty_ok = true,
            // Global session flags — already consumed by
            // `read_session_dir` above. Swallow the value so
            // it doesn't drift into `opts.spec` as a stray
            // positional.
            "--session"
            | "--session-name"
            | "--session-path"
            | "--session-reuse"
            | "--session-keep"
            | "--session-shelflife"
            | "--resume"
            | "--polydat-lib" => {
                let _ = iter.next();
            }
            "--strict" | "--no-prompt" | "--resume-latest" | "--force-retry-failed" => {}
            other => {
                if let Some(v) = other.strip_prefix("--db=") {
                    for path in v.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        opts.dbs.push(PathBuf::from(path));
                    }
                    if opts.db.is_none() {
                        opts.db = opts.dbs.first().cloned();
                    }
                } else if let Some(v) = other.strip_prefix("--format=") {
                    opts.format = Some(v.to_string());
                } else if let Some(v) = other.strip_prefix("--output=") {
                    opts.output = Some(v.to_string());
                } else if let Some(v) = other.strip_prefix("--name=") {
                    opts.name = Some(v.to_string());
                } else if let Some(v) = other.strip_prefix("workload=") {
                    let resolved =
                        crate::cli::resolve_workload_path(v).unwrap_or_else(|| v.to_string());
                    opts.workload = Some(PathBuf::from(resolved));
                } else if let Some(v) = other
                    .strip_prefix("--report=")
                    .or_else(|| other.strip_prefix("--update-markdown="))
                {
                    if v == "skip" || v.is_empty() {
                        opts.report_disabled = true;
                    } else {
                        opts.report = Some(PathBuf::from(v));
                        opts.report_mode = Some(crate::report::WriteMode::Update);
                    }
                } else if let Some(v) = other.strip_prefix("--add-to-markdown=") {
                    opts.report = Some(PathBuf::from(v));
                    opts.report_mode = Some(crate::report::WriteMode::AddIfMissing);
                } else if !other.starts_with("--")
                    && !is_kv_param_token(other)
                    && opts.spec.is_none()
                {
                    // First bare positional is the spec / stored
                    // name / `*` shortcut. Subsequent positionals
                    // are silently ignored; the previous CLI
                    // shape only ever accepted one.
                    opts.spec = Some(other.to_string());
                }
            }
        }
    }
    opts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> String {
        v.to_string()
    }

    #[test]
    fn bare_yields_no_spec() {
        let opts = parse_args(&[]);
        assert!(
            opts.spec.is_none(),
            "bare `summary` should leave spec as None (lists stored)"
        );
    }

    #[test]
    fn first_positional_becomes_spec() {
        let opts = parse_args(&[s("recall; mean(recall) over profile~label")]);
        assert_eq!(
            opts.spec.as_deref(),
            Some("recall; mean(recall) over profile~label")
        );
    }

    #[test]
    fn kv_param_tokens_do_not_become_spec() {
        // Callers forward their whole argument tail, so run/read params land
        // here. Taken as a spec, a `key=value` token renders the DEFAULT
        // summary table under the requested item's name and reports success —
        // a wrong table that looks right.
        for tok in ["phases=load", "cycles=1..10", "tries=3"] {
            let opts = parse_args(&[s(tok)]);
            assert!(
                opts.spec.is_none(),
                "`{tok}` is a param, not a spec (got {:?})",
                opts.spec
            );
        }
    }

    #[test]
    fn spec_with_an_equals_sign_still_parses_as_a_spec() {
        // A spec body contains `=` inside filters, so the param test must key
        // on the `key=` SHAPE (no whitespace before `=`), not on `=` presence.
        let spec = "recall; max(recall{phase=\"ann\"}) over profile";
        let opts = parse_args(&[s(spec)]);
        assert_eq!(opts.spec.as_deref(), Some(spec));
        let multi = "group_by: p\nquery: segments: max(compaction_input_segments) by (p)";
        assert_eq!(parse_args(&[s(multi)]).spec.as_deref(), Some(multi));
    }

    #[test]
    fn flags_do_not_become_spec() {
        let opts = parse_args(&[s("--db"), s("/tmp/m.db")]);
        assert!(
            opts.spec.is_none(),
            "flags must not be parsed as the spec positional"
        );
        assert_eq!(opts.db.as_deref(), Some(std::path::Path::new("/tmp/m.db")));
    }

    #[test]
    fn output_extension_added_when_basename_only() {
        let p = resolve_output_path(Some("report"), "md", std::path::Path::new("/tmp/m.db"));
        assert_eq!(p, PathBuf::from("report.md"));
    }

    #[test]
    fn output_extension_preserved_when_present() {
        let p = resolve_output_path(Some("/tmp/x.csv"), "md", std::path::Path::new("/tmp/m.db"));
        assert_eq!(
            p,
            PathBuf::from("/tmp/x.csv"),
            "explicit extension wins over --format default"
        );
    }

    #[test]
    fn default_output_lives_alongside_db() {
        let p = resolve_output_path(
            None,
            "md",
            std::path::Path::new("logs/session_1/metrics.db"),
        );
        assert_eq!(p, PathBuf::from("logs/session_1/summary.md"));
    }

    #[test]
    fn all_options_combined() {
        let opts = parse_args(&[
            s("recall"),
            s("--db"),
            s("/tmp/m.db"),
            s("--format"),
            s("md"),
            s("--output"),
            s("/tmp/out"),
        ]);
        assert_eq!(opts.spec.as_deref(), Some("recall"));
        assert_eq!(opts.db.as_deref(), Some(std::path::Path::new("/tmp/m.db")));
        assert_eq!(opts.format.as_deref(), Some("md"));
        assert_eq!(opts.output.as_deref(), Some("/tmp/out"));
    }

    #[test]
    fn name_alone_targets_stored() {
        let opts = parse_args(&[s("--name"), s("recall_v1")]);
        assert_eq!(opts.name.as_deref(), Some("recall_v1"));
        assert!(!opts.create);
        assert!(opts.spec.is_none());
    }

    #[test]
    fn name_with_create_and_spec() {
        let opts = parse_args(&[
            s("--name"),
            s("recall_v1"),
            s("--create"),
            s("recall; mean(recall)"),
        ]);
        assert_eq!(opts.name.as_deref(), Some("recall_v1"));
        assert!(opts.create);
        assert_eq!(opts.spec.as_deref(), Some("recall; mean(recall)"));
    }
}
