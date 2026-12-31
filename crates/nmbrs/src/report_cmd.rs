// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! `nmbrs report` — list and render report items defined in a
//! workload's `report:` block (SRD-46).
//!
//! Subcommands:
//!
//! - `nmbrs report` (no args) — list every defined item.
//! - `nmbrs report all` — render every item.
//! - `nmbrs report <glob>` — render items whose names match the
//!   glob.
//! - `nmbrs report figure <N>` — render by global index.
//! - `nmbrs report plot <glob>` / `nmbrs report table <glob>` —
//!   kind-filtered name lookup.
//!
//! All forms accept `workload=<file>` positionally, falling back
//! to `logs/latest/metrics.db`'s persisted items when no source
//! is given.

use std::path::{Path, PathBuf};

use crate::report_item_source::ItemSource;

/// Top-level dispatch for `nmbrs report ...`.
///
/// The `workload=<file>` token may appear anywhere in the args
/// list — it's pulled out for source resolution, then re-injected
/// when forwarding render commands to plot_metrics / summary.
pub fn report_command(args: &[String], kind_filter: KindFilter) {
    let (mut workload_path, rest) = extract_workload(args);
    // SRD-109 — `--synthesized`: resolve items from the SYNTHESIZED
    // section irrespective of any explicit `report:` block. The
    // affine mirror is always renderable, not just dumpable. Exact
    // spelling only — near-misses are rejected by the kindless
    // flag-form path's closed-surface check with a "did you mean",
    // never silently accepted or silently forwarded.
    let synthesized_only = rest.iter().any(|a| a == "--synthesized");
    let rest: Vec<String> = rest.into_iter().filter(|a| a != "--synthesized").collect();
    // Promote `nmbrs report plot ...` / `nmbrs report table ...` to
    // the kind-filtered form, peeling the kind keyword off so the
    // remaining arg list is the kind's own argument list.
    let (kind_filter, rest) = if matches!(kind_filter, KindFilter::Any) {
        match rest.first().map(String::as_str) {
            Some("plot") => (KindFilter::Plot, rest[1..].to_vec()),
            Some("table") => (KindFilter::Table, rest[1..].to_vec()),
            Some("stat") => (KindFilter::Stat, rest[1..].to_vec()),
            _ => (kind_filter, rest),
        }
    } else {
        (kind_filter, rest)
    };

    // Kindless with a leading `--token`: that shape routes to the
    // flag-form arm, whose classification is only honest for flags
    // the surface actually has. Check the closed set NOW — before
    // resolving items and printing the preamble — so a typo'd flag
    // is the first and only thing reported.
    if matches!(kind_filter, KindFilter::Any)
        && let Some(first) = rest.first().filter(|a| a.starts_with("--"))
    {
        reject_if_unknown_flag(first);
    }

    // Resolve `--session` once at the top so every downstream
    // path (item lookup in db, forwarded render commands,
    // markdown output, text-section writes) sees the same
    // session dir. Read-side only — never mutates `logs/latest`.
    let flagged_session: Option<PathBuf> = nmbrs_runtime::session::read_session_dir(args);
    // An explicit `--db <path>` names a session as surely as `--session <dir>`
    // does — the db's directory IS the session. Considering only `--session*`
    // before, a `--db` invocation resolved items and wrote output under
    // `sessions/latest` while the renderer read data from the named db: two
    // different sessions in one command, with the item list from the wrong one.
    // `--session` still wins when both appear, being the more explicit intent.
    let flagged_db: Option<PathBuf> = db_flag_path(args);
    // The db path is carried, not rebuilt from the session dir: a `--db` need
    // not be named `metrics.db`, and rebuilding would point at a sibling that
    // may not exist.
    let session_db: Option<PathBuf> = match (&flagged_session, &flagged_db) {
        (Some(dir), _) => Some(dir.join("metrics.db")),
        (None, Some(db)) => Some(db.clone()),
        (None, None) => None,
    };
    let session_dir: Option<PathBuf> = flagged_session.or_else(|| {
        flagged_db
            .as_deref()
            .and_then(Path::parent)
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
    });
    let output_root: PathBuf = session_dir
        .clone()
        .unwrap_or_else(nmbrs_runtime::session::latest_session_dir);
    // The SESSION root, kept separate from the render output root
    // below. Rendered report artifacts may be redirected into
    // `<session>/report/`, but session-local machinery — the
    // `scratch/` area, `metrics.db`, workload resolution for
    // `--add` / `rename` — is anchored to the session itself and
    // must not follow that redirect.
    let session_root: PathBuf = output_root.clone();

    // `--out <dir>` renders into a directory of its own and reads
    // copies of the sessions, so nothing is written into or beside
    // one. Several sessions are rendered no other way (SRD-116 §13).
    let out_dir = crate::report_args::out_dir(args).unwrap_or_else(|e| usage_exit(&e));
    let renders_report = match rest.first().map(String::as_str) {
        Some("all" | "figure" | "show") => true,
        None | Some("list" | "scratch" | "rename" | "synth") => false,
        Some(arg) if arg.starts_with("--") => false,
        Some(_) => {
            !(matches!(kind_filter, KindFilter::Plot | KindFilter::Table)
                && tail_has_vocab_flag(&rest))
        }
    };
    // A render hands what follows its selector to each item's
    // renderer. A word there that no renderer reads is refused here,
    // once, and not passed over by each of them.
    if renders_report {
        let selector_words = match rest.first().map(String::as_str) {
            Some("figure" | "show") => 2,
            _ => 1,
        };
        let after_selector = rest.get(selector_words..).unwrap_or(&[]);
        if let Some(word) = crate::report_args::stray_word(after_selector) {
            usage_exit(&format!(
                "unexpected argument '{word}': a render takes one selector (all, an item's \
                 name, a glob, or a figure number), then flags and name=value params"
            ));
        }
    }
    let named_dbs = crate::report_args::named_dbs(args);
    let named_sessions: String = named_dbs
        .iter()
        .map(|db| db.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    // `--clean` removes what an earlier render wrote and this report no
    // longer declares, so it belongs to a render and to nothing else.
    let clean = is_clean_mode(args);
    if clean && !renders_report {
        usage_exit(
            "--clean applies to rendering a session's report: all, an item's name, a glob, or a figure number",
        );
    }
    let snapshot: Option<crate::report_sessions::Snapshot> = match (&out_dir, renders_report) {
        (Some(_), false) => usage_exit(
            "--out applies to rendering a session's report: all, an item's name, a glob, or a figure number",
        ),
        (None, true) if named_dbs.len() > 1 => usage_exit(
            "several sessions are rendered into a directory of their own, and into none of the sessions: add --out <dir>",
        ),
        (None, _) => None,
        (Some(out), true) => {
            let dbs = if named_dbs.is_empty() {
                vec![
                    session_db
                        .clone()
                        .unwrap_or_else(nmbrs_runtime::session::latest_metrics_db),
                ]
            } else {
                named_dbs
            };
            if let Err(e) = std::fs::create_dir_all(out) {
                usage_exit(&format!("cannot create {}: {e}", out.display()));
            }
            Some(crate::report_sessions::Snapshot::take(&dbs).unwrap_or_else(|e| usage_exit(&e)))
        }
    };
    // From here on the db that is read and the directory that is
    // written are the render's own, whichever they are; the session's
    // own directory stays `session_root`.
    let (session_db, output_root, rest) = match (&snapshot, &out_dir) {
        (Some(snapshot), Some(out)) => (
            Some(snapshot.render_db.clone()),
            out.clone(),
            crate::report_args::without_source_flags(&rest),
        ),
        _ => (session_db, output_root, rest),
    };
    let discard_snapshot = || {
        if let Some(snapshot) = &snapshot {
            snapshot.discard();
        }
    };

    // `--synthesized` synthesizes from workload FIXTURES, which live
    // in the yaml — session-db report.* rows can't provide them.
    // Without an explicit `workload=`, resolve the yaml the session
    // itself records (`workload_file` execution metadata) rather than
    // silently falling back to the db rows the flag exists to bypass.
    if synthesized_only && workload_path.is_none() {
        let db_path = session_db
            .clone()
            .unwrap_or_else(|| output_root.join("metrics.db"));
        match workload_recorded_in(&db_path) {
            Some(p) if p.exists() => {
                eprintln!(
                    "nmbrs report: --synthesized — using the session's \
                    recorded workload ({})",
                    p.display()
                );
                workload_path = Some(p);
            }
            Some(p) => {
                eprintln!(
                    "nmbrs report: --synthesized needs the workload yaml \
                    (the session records `{}`, which does not exist from this \
                    directory). Pass workload=<file>.",
                    p.display()
                );
                crate::report_sessions::exit(2);
            }
            None => {
                eprintln!(
                    "nmbrs report: --synthesized needs the workload yaml \
                    and the session db ({}) records no workload_file. \
                    Pass workload=<file>.",
                    db_path.display()
                );
                crate::report_sessions::exit(2);
            }
        }
    }
    let workload_arg = workload_path
        .as_ref()
        .map(|p| format!("workload={}", p.display()));

    // Artifact accounting: snapshot the output dir before dispatch so
    // the closing summary can name exactly the files this invocation
    // created or updated — regardless of which renderer wrote them.
    let mut overlay = ParamOverlay::of_cli(crate::report_inputs::cli_params(&rest));
    if let Some(snapshot) = snapshot.as_ref().filter(|s| s.session_dbs.len() > 1) {
        match crate::report_sessions::ParamsAcross::read(&snapshot.session_dbs) {
            Ok(across) => {
                overlay.differing = across
                    .differing
                    .into_iter()
                    .filter(|(name, _)| !overlay.cli.contains_key(name))
                    .collect();
            }
            Err(e) => {
                discard_snapshot();
                usage_exit(&e);
            }
        }
    }
    let resolved = match resolve_items(
        workload_path.as_deref(),
        session_db.as_deref(),
        synthesized_only,
        &overlay,
    ) {
        Ok(v) => v,
        Err(e) => {
            discard_snapshot();
            usage_exit(&e);
        }
    };
    let title_faults = resolved.title_faults;
    let (document, reference) = (resolved.document, resolved.reference);
    let (mut items, items_synthesized) = (resolved.items, resolved.synthesized);
    let source_kind = resolved.source.describe(items_synthesized);
    let stored_tables = resolved.stored;
    stored_tables.note_shadowed("nmbrs report");

    // SRD-46 routing — EXPLICIT invocation. `to:` governs the
    // automatic end-of-run render; typing `nmbrs report` is a
    // request to SEE the report, so the declaration is dropped
    // here and the renderer's own default (session dir + stdout)
    // applies. An operator who wants something else says so with
    // `--to`, which reaches the renderer through `passthrough`.
    // Without this, a workload declaring `to: sessiondir` would
    // make an explicit report command print nothing at all.
    //
    // One part of a declaration is kept. An item whose `to` names
    // `html` is in the document beside the page, and a render that
    // rewrote the page and left the document would make the two
    // disagree: such an item goes to the document as well.
    for it in &mut items {
        use nmbrs_workload::report::Destination as D;
        it.destinations = it
            .destinations
            .take()
            .filter(|declared| declared.contains(&D::Html))
            .map(|_| vec![D::SessionDir, D::Stdout, D::Html]);
    }
    let items = items;

    // Synthesized reports land in `<session>/report/` — disentangled
    // from tables and plots earlier hand-written renders left in the
    // session root. Explicit `report:` blocks keep their historical
    // root placement.
    let output_root: PathBuf = if items_synthesized && snapshot.is_none() {
        let dir = output_root.join("report");
        if let Err(e) = std::fs::create_dir_all(&dir) {
            eprintln!("nmbrs report: cannot create {}: {e}", dir.display());
            crate::report_sessions::exit(2);
        }
        dir
    } else {
        output_root
    };

    // What this render writes is recorded as it is written (SRD-116 §6).
    let recording =
        renders_report.then(|| nmbrs_runtime::report_manifest::Recording::begin(&output_root));

    // Operator-visible summary of what's about to happen.
    // The prior silent zero-items behaviour was the
    // load-bearing UX bug — `nmbrs report all` against a
    // live session (whose sqlite has yet to flush its
    // report-items rows) produced no output AND no
    // diagnostic. Surface every relevant input now so the
    // operator can correct course without guessing.
    // (`report synth` is a pure stdout dump — it renders
    // nothing and touches no session dir, so the resolved/
    // output preamble would only mislead.)
    let is_synth_dump = rest.first().map(String::as_str) == Some("synth");
    let source_path: String = workload_path
        .as_deref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| {
            // A render from copies names the sessions it copied.
            Some(named_sessions.clone())
                .filter(|named| snapshot.is_some() && !named.is_empty())
                .or_else(|| session_db.as_deref().map(|p| p.display().to_string()))
                .unwrap_or_else(|| {
                    nmbrs_runtime::session::latest_metrics_db()
                        .display()
                        .to_string()
                })
        });
    if !is_synth_dump {
        eprintln!(
            "nmbrs report: {} item(s) resolved from {} ({}){}",
            items.len(),
            source_kind,
            source_path,
            stored_tables.described()
        );
        eprintln!("nmbrs report: output → {}", output_root.display());
    }
    if items.is_empty() {
        // The two paths that yield zero items are
        // distinguishable; flag the most common one so the
        // operator can act.
        if workload_path.is_none() {
            eprintln!(
                "nmbrs report: hint — no report.* rows in \
                the session db yet. For a LIVE session (sqlite \
                flushes on its own cadence — see SRD-40b), pass \
                `workload=<file>` to resolve items from the \
                YAML source instead. Example: \
                `nmbrs report all workload=path/to/<workload>.yaml`"
            );
        } else {
            eprintln!(
                "nmbrs report: hint — the workload yaml \
                has no `report:` items declared. Add a \
                `report:` block to surface plots / tables."
            );
        }
    }

    // `--rebuild` (or `NMBRS_REPORT_REBUILD=true`) wipes the
    // declared target markdown files before any renderer
    // touches them. The set comes from the resolved item
    // list — files outside the declared targets stay
    // intact. Idempotent: missing files are silently
    // skipped (a fresh session has nothing to wipe).
    if is_rebuild_mode(args) {
        rebuild_wipe_targets(&items, &output_root);
    }

    // SRD-15 strict mode: when `--strict` is on the arg list
    // (or `NMBRS_STRICT=true`), figure-render no-data errors
    // remain hard failures. Without strict mode, "no-data"
    // results from incremental / auto-render paths are
    // downgraded to warnings so a workload reporting before
    // its data has accumulated doesn't fail the run.
    let strict = is_strict_mode(args);

    let failures: Vec<String> = match rest.first().map(String::as_str) {
        // Listing form — no selector after the (optional) kind
        // keyword. `list` is an explicit alias for the bare
        // form: `nmbrs report list` and `nmbrs report` produce
        // the same output.
        None | Some("list") => {
            print_listing(&items, kind_filter, &stored_tables);
            Vec::new()
        }
        Some("all") => render_all(
            &items,
            kind_filter,
            &rest[1..],
            workload_arg.as_deref(),
            &output_root,
            session_db.as_deref(),
            &reference,
            strict,
        ),
        Some("figure") => {
            let n_arg = rest.get(1).cloned().unwrap_or_default();
            let pass = rest.get(2..).unwrap_or(&[]);
            render_by_index(
                &items,
                kind_filter,
                &n_arg,
                pass,
                workload_arg.as_deref(),
                &output_root,
                session_db.as_deref(),
                &reference,
                strict,
            )
        }
        Some("scratch") => {
            crate::report_scratch::scratch_subcommand(&session_root, &rest[1..]);
            Vec::new()
        }
        // Declared subcommand `show`: render one stored item by name.
        // (Previously fell through to the glob arm carrying the literal
        // token "show", which matched nothing.)
        Some("show") => match rest.get(1).cloned() {
            Some(name) => render_by_glob(
                &items,
                kind_filter,
                &name,
                &rest[2..],
                workload_arg.as_deref(),
                &output_root,
                session_db.as_deref(),
                &reference,
                strict,
            ),
            None => {
                eprintln!("nmbrs report show: needs an item name");
                crate::report_sessions::exit(2);
            }
        },
        Some("rename") => {
            run_rename(&rest[1..], &session_root, workload_path.as_deref());
            Vec::new()
        }
        // SRD-109 — dump the synthesized report section as a
        // `report:` YAML block: the affine round-trip surface. Copy
        // it into the workload and edit to hand-tune. An explicit
        // block suppresses only the IMPLICIT render path — this dump
        // (and `--synthesized` rendering) always reflect the fixtures.
        Some("synth") => {
            match workload_path.as_deref() {
                None => {
                    eprintln!("nmbrs report synth: needs workload=<file>");
                    crate::report_sessions::exit(2);
                }
                Some(p) => {
                    match nmbrs_runtime::runner::load_bound_workload_from_path(
                        p,
                        &std::collections::HashMap::new(),
                    )
                    .and_then(|w| nmbrs_workload::report_synth::synthesize_yaml(&w))
                    {
                        // Forced by design: the affine mirror dumps even when
                        // an explicit report: block exists (which suppresses
                        // only the IMPLICIT render path, not inspection).
                        Ok(yaml) => print!("{yaml}"),
                        Err(e) => eprintln!("nmbrs report synth: {e}"),
                    }
                }
            }
            Vec::new()
        }
        // Flag-form: `nmbrs report plot --name X --series Y ...` — the
        // user is driving the renderer directly with its own
        // flags. Pass the whole arg list straight through
        // without trying to interpret any token as a glob.
        // Equivalent to the positional form for stored-name
        // selection (`nmbrs report plot X`) but lets the user supply
        // ad-hoc `--metric`/`--filter`/etc.
        Some(arg) if arg.starts_with("--") => {
            forward_renderer_flags(
                kind_filter,
                &rest,
                workload_arg.as_deref(),
                session_db.as_deref(),
            );
            Vec::new()
        }
        // SRD-64 flag-form: `nmbrs report <kind> <name> [--<flag> ...]`.
        // When a vocab-defined `--flag` appears anywhere in the
        // argument tail, the user is constructing a new item from
        // CLI flags rather than selecting an existing stored one.
        // Route through the Phase A vocab-driven builder + Phase C
        // scratch render path.
        Some(_name)
            if matches!(kind_filter, KindFilter::Plot | KindFilter::Table)
                && tail_has_vocab_flag(&rest) =>
        {
            let kind = match kind_filter {
                KindFilter::Plot => nmbrs_workload::report::Kind::Plot,
                KindFilter::Table => nmbrs_workload::report::Kind::Table,
                _ => unreachable!(),
            };
            dispatch_new_item(kind, &rest, &session_root, workload_path.as_deref());
            Vec::new()
        }
        Some(arg) => {
            // Numeric-selector forms (`5`, `2-4`, `2..4`,
            // `2..=4`, `1,3-5,7`) route through the figure
            // index path. Item names follow the OpenMetrics
            // metric-name ABNF which forbids hyphens / dots /
            // commas, so a bare `2-4` can't be a literal item
            // name — safe to reinterpret as a figure
            // selector.
            if let Some(indices) = parse_figure_selector(arg) {
                render_by_indices(
                    &items,
                    kind_filter,
                    &indices,
                    &rest[1..],
                    workload_arg.as_deref(),
                    &output_root,
                    session_db.as_deref(),
                    &reference,
                    strict,
                )
            } else {
                render_by_glob(
                    &items,
                    kind_filter,
                    arg,
                    &rest[1..],
                    workload_arg.as_deref(),
                    &output_root,
                    session_db.as_deref(),
                    &reference,
                    strict,
                )
            }
        }
    };

    // Frame the files this report targets: the document's title, and
    // Run Details from the session's stored facts wherever the
    // document's frame puts it. Every render frames, so a re-rendered
    // file carries the block the run's own render gave it (SRD-46,
    // SRD-116 §1).
    let frame_failures: Vec<String> = {
        let db = session_db
            .clone()
            .unwrap_or_else(|| session_root.join("metrics.db"));
        // Each session's own facts: its copy when the render reads
        // copies, the session's db otherwise.
        let sessions: Vec<PathBuf> = match &snapshot {
            Some(snapshot) => snapshot.session_dbs.clone(),
            None => vec![db.clone()],
        };
        let names: Vec<Option<String>> = snapshot
            .as_ref()
            .map(|snapshot| snapshot.names_in_order())
            .unwrap_or_default();
        let (document, value_faults) =
            crate::report_frame::document_with_values(&document, &db, &reference);
        let framed = crate::report_frame::frame(&crate::report_frame::Framing {
            sessions: &sessions,
            names: &names,
            out_dir: &output_root,
            document: &document,
            files: crate::report_frame::target_files(&items),
            create_summary: false,
        });
        // A title or subtitle that could not be filled is a failure
        // of the files that show it, and of no others.
        title_faults.or(value_faults).shown(framed)
    };
    for failure in &frame_failures {
        eprintln!("ERROR: {failure}");
    }

    // Refresh the session directory's `index.md` after every
    // `nmbrs report` invocation — even on partial-failure runs.
    // The index is a flat catalog of every artifact in the
    // directory (markdown reports, CSV data, plot images,
    // tables, JSON, logs, etc.), so operators can navigate the
    // session contents without `ls`. Best-effort: a write
    // failure logs at stderr but does not affect the
    // report-command exit code.
    if let Err(e) = refresh_session_index(&output_root) {
        eprintln!(
            "nmbrs report: failed to update {}: {e}",
            output_root.join("index.md").display()
        );
    }

    // Close the render's record: store the manifest, and with `--clean`
    // remove what it holds that the report no longer declares.
    if let Some(recording) = recording {
        close_recording(recording, clean, &items, &output_root);
    }

    // SRD: figure-render failures are not skip-overable. The
    // workload defined a figure; the operator asked for it; the
    // run produced no output. That is a defect worth a nonzero
    // exit, even if the rest of the batch produced their
    // markdown/png artifacts. Each failure was already printed
    // line-by-line as `ERROR: ...` above; the trailing summary
    // gives the count and the exit-time signal.
    discard_snapshot();
    let failures: Vec<String> = failures.into_iter().chain(frame_failures).collect();
    if !failures.is_empty() {
        eprintln!();
        eprintln!("nmbrs report: {} item(s) failed to render:", failures.len());
        for f in &failures {
            eprintln!("  - {f}");
        }
        crate::report_sessions::exit(2);
    }
}

/// Walk the session directory once and write a categorised
/// `index.md` that links to every artifact in it. Idempotent
/// (overwrites the prior index), top-level only (no recursion
/// into subdirectories), and best-effort (returns
/// [`std::io::Error`] on failure so the caller can warn).
///
/// Categorisation by extension:
/// - **Reports** (`.md` excluding `index.md` itself, `.txt`)
/// - **Tables / data** (`.csv`, `.tsv`, `.json`, `.jsonl`,
///   `.parquet`)
/// - **Figures** (`.png`, `.svg`, `.jpg`, `.jpeg`, `.gif`,
///   `.webp`, `.pdf`)
/// - **Logs** (`.log`)
/// - **Database** (`.db`, `.sqlite`, `.sqlite3`)
/// - **Other** — anything that didn't match. Always last; a
///   future artifact type lands here without breaking the
///   index.
///
/// Within each category, entries sort by filename for stable
/// diffs across invocations. Each entry renders as a markdown
/// link `[filename.ext](filename.ext)` so clicking from a
/// markdown preview opens the file relative to the index.
fn refresh_session_index(output_root: &Path) -> std::io::Result<()> {
    use std::fmt::Write as _;
    use std::io::Write as _;

    // Resolve through any symlinks once at the top. If
    // `output_root` is a broken / self-looping symlink (which
    // happens when an external process mismanages
    // `logs/latest`), `canonicalize` returns an error AND the
    // `read_dir` below would loop with `Too many levels of
    // symbolic links (os error 40)`. Treat the resolution
    // failure as a best-effort no-op — refusing to crash the
    // report-command path that's about to run against the
    // user's actual plot data. The error message identifies
    // the path so the operator can fix the symlink.
    let resolved = match std::fs::canonicalize(output_root) {
        Ok(p) => p,
        Err(e) => {
            return Err(std::io::Error::new(
                e.kind(),
                format!(
                    "cannot resolve session directory '{}': {e} \
                    (a broken or self-looping symlink? — index skipped)",
                    output_root.display()
                ),
            ));
        }
    };

    // Top-level scan only — subdirectories aren't part of the
    // report-artifact contract; their indexing is a future
    // concern if one ever lands.
    let mut entries: Vec<(String, String)> = Vec::new();
    let dir = std::fs::read_dir(&resolved)?;
    for entry in dir {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if !file_type.is_file() && !file_type.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let name = match name.to_str() {
            Some(s) => s.to_string(),
            None => continue, // skip non-UTF8 filenames
        };
        // Skip the index itself so a future re-run doesn't
        // self-list with a relative loop. Also skip dotfiles
        // and lockfiles — operator clutter.
        if name == "index.md" {
            continue;
        }
        if name.starts_with('.') {
            continue;
        }
        if name.ends_with(".lock") {
            continue;
        }
        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        let category = match ext.as_str() {
            // A report is a page or the document beside it (SRD-116 §7).
            "md" | "txt" | "html" => "reports",
            "csv" | "tsv" | "json" | "jsonl" | "parquet" => "data",
            "png" | "svg" | "jpg" | "jpeg" | "gif" | "webp" | "pdf" => "figures",
            "log" => "logs",
            "db" | "sqlite" | "sqlite3" | "shm" | "wal" => "database",
            _ => "other",
        };
        entries.push((category.to_string(), name));
    }
    // Stable order within each category for diff-friendly output.
    entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut by_category: std::collections::BTreeMap<&str, Vec<&str>> =
        std::collections::BTreeMap::new();
    // Preserve a fixed display order via this explicit list;
    // BTreeMap above guarantees stable iteration but in
    // alphabetical key order, which doesn't match the
    // doc-section narrative ("read the reports first, then
    // figures, then data, then logs, then everything else").
    let display_order = ["reports", "figures", "data", "logs", "database", "other"];
    for (cat, name) in &entries {
        by_category
            .entry(cat.as_str())
            .or_default()
            .push(name.as_str());
    }

    // Build the markdown body once, then write atomically via
    // a tmp file + rename so a concurrent reader never sees a
    // half-written index. (Same pattern the cadence sqlite
    // writer uses.)
    let mut body = String::new();
    let dir_name = output_root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("session");
    writeln!(body, "# Index — `{dir_name}`").unwrap();
    writeln!(body).unwrap();
    writeln!(
        body,
        "Auto-generated by `nmbrs report`. Re-runs of \
        any `nmbrs report` subcommand refresh this index."
    )
    .unwrap();
    writeln!(body).unwrap();

    let mut wrote_anything = false;
    for cat in display_order {
        let Some(names) = by_category.get(cat) else {
            continue;
        };
        if names.is_empty() {
            continue;
        }
        let heading = match cat {
            "reports" => "Reports",
            "figures" => "Figures",
            "data" => "Tables / data",
            "logs" => "Logs",
            "database" => "Database",
            "other" => "Other",
            _ => cat,
        };
        writeln!(body, "## {heading}").unwrap();
        writeln!(body).unwrap();
        for name in names {
            // Inline figures (images) get an embedded preview
            // so the markdown renderer shows them in place; the
            // bracket form (without the leading `!`) is a plain
            // link used for everything else.
            let ext = name
                .rsplit_once('.')
                .map(|(_, e)| e.to_ascii_lowercase())
                .unwrap_or_default();
            let is_image = matches!(
                ext.as_str(),
                "png" | "svg" | "jpg" | "jpeg" | "gif" | "webp"
            );
            if is_image {
                writeln!(body, "- [`{name}`]({name})  ").unwrap();
                writeln!(body, "  ![{name}]({name})").unwrap();
            } else {
                writeln!(body, "- [`{name}`]({name})").unwrap();
            }
        }
        writeln!(body).unwrap();
        wrote_anything = true;
    }
    if !wrote_anything {
        writeln!(body, "_(no artifacts in this session directory)_").unwrap();
    }

    // Write through the RESOLVED path so a symlink loop or
    // a moving `logs/latest` target can't redirect us
    // mid-write.
    let index_path = resolved.join("index.md");
    let tmp_path = resolved.join(".index.md.tmp");
    {
        let mut f = std::fs::File::create(&tmp_path)?;
        f.write_all(body.as_bytes())?;
    }
    std::fs::rename(&tmp_path, &index_path)?;
    nmbrs_runtime::report_manifest::wrote_target(&index_path);
    Ok(())
}

/// True if `args` contains at least one `--<flag>` token that
/// the SRD-64 vocab recognises. Used by the dispatcher to
/// distinguish "new item from CLI flags" from "select existing
/// stored item by name."
fn tail_has_vocab_flag(args: &[String]) -> bool {
    args.iter().any(|a| {
        a.starts_with("--") && nmbrs_workload::report::vocab::directive_by_cli_flag(a).is_some()
    })
}

/// SRD-64 flag-form dispatch for `nmbrs report <kind> <name>
/// [flags]`. Builds a [`ReportItem`](nmbrs_workload::report::ReportItem) from the CLI flag list,
/// renders to the session's scratch directory, and (when
/// `--add` is set) routes through the workload-edit primitive.
///
/// Phase C lands the build + scratch render. Phase D wires the
/// `--add` path; until then `--add` errors with a pending
/// message so the user-facing surface is visible.
fn dispatch_new_item(
    kind: nmbrs_workload::report::Kind,
    args: &[String],
    session_dir: &std::path::Path,
    workload_path: Option<&std::path::Path>,
) {
    let mut result = match crate::report_build::build_item(kind, args) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("nmbrs report {}: {e}", kind.as_str());
            crate::report_sessions::exit(2);
        }
    };
    // `extract_workload` peels `workload=<path>` off the
    // top-level args before dispatch, so the builder never sees
    // it. Fill the dispatch's `workload` field from the captured
    // path so `--add`'s workload-resolution can use it.
    result.dispatch.workload = workload_path.map(|p| p.to_string_lossy().into_owned());

    if result.dispatch.add {
        run_add(&result, session_dir);
        return;
    }

    if result.dispatch.dry_run {
        println!("# dry-run: would render to scratch (no workload edit, --add not set)");
        println!("{}", result.item.to_yaml_directive_string());
        return;
    }

    let paths = match crate::report_scratch::scratch_paths(session_dir, &result.item) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("nmbrs report {}: scratch path: {e}", kind.as_str());
            crate::report_sessions::exit(2);
        }
    };

    let stub = format!(
        "<!-- {} {} -->\n\n```yaml\n{}```\n",
        kind.as_str(),
        result.item.name,
        result.item.to_yaml_directive_string(),
    );

    if result.dispatch.stdout {
        if matches!(kind, nmbrs_workload::report::Kind::Plot) && !result.dispatch.ascii {
            eprintln!(
                "--stdout is not compatible with `plot` kind; \
                 use --ascii for terminal rendering"
            );
            crate::report_sessions::exit(2);
        }
        print!("{stub}");
        return;
    }

    if let Err(e) = std::fs::write(&paths.md, &stub) {
        eprintln!(
            "nmbrs report {}: write '{}': {e}",
            kind.as_str(),
            paths.md.display()
        );
        crate::report_sessions::exit(2);
    }
    eprintln!("scratch render: {}", paths.md.display());
    if let Some(png) = &paths.png {
        eprintln!(
            "(png path reserved — renderer integration lands in Phase D): {}",
            png.display()
        );
    }
}

/// Phase D `--add` driver: parse the dispatch's anchor flag,
/// resolve the anchor against the active session, discover the
/// workload to mutate, and route through
/// [`nmbrs_workload::edit::add_item`].
fn run_add(result: &crate::report_build::BuildResult, session_dir: &std::path::Path) {
    use nmbrs_runtime::report_anchor::{self, AnchorFlag};

    // The builder enforced `--at` and `--contextual` are
    // mutually exclusive; here we just translate the captured
    // strings into the typed enum.
    let flag = match (&result.dispatch.at, &result.dispatch.contextual) {
        (Some(at), None) => match AnchorFlag::parse_at(at) {
            Ok(f) => f,
            Err(e) => die("nmbrs report --add", &e),
        },
        (None, Some(ctx)) => match AnchorFlag::parse_contextual(ctx) {
            Ok(f) => f,
            Err(e) => die("nmbrs report --add", &e),
        },
        (None, None) => AnchorFlag::None,
        (Some(_), Some(_)) => unreachable!("builder enforces mutual exclusion"),
    };

    let db_path = session_dir.join("metrics.db");
    let resolution = match report_anchor::resolve(&db_path, &result.item, &flag) {
        Ok(r) => r,
        Err(e) => die("nmbrs report --add", &e),
    };

    eprintln!("{}", resolution.diagnostic);

    let workload_path =
        match resolve_workload_for_add(result.dispatch.workload.as_deref(), session_dir) {
            Ok(p) => p,
            Err(e) => die("nmbrs report --add", &e),
        };

    if result.dispatch.dry_run {
        // SRD-64 §6.1 dry-run: print the chosen anchor + the
        // emit body that would land. Nothing on disk changes.
        println!("# dry-run: would write to {}", workload_path.display());
        println!("# anchor:  {}", resolution.diagnostic);
        println!("# group:   {}", result.dispatch.group);
        println!("# replace: {}", result.dispatch.replace);
        println!("---");
        println!("{}", result.item.to_yaml_directive_string());
        return;
    }

    let outcome = match nmbrs_workload::edit::add_item(
        &workload_path,
        &resolution.anchor,
        &result.dispatch.group,
        &result.item,
        result.dispatch.replace,
    ) {
        Ok(o) => o,
        Err(e) => die("nmbrs report --add", &e.to_string()),
    };

    let verb = match outcome {
        nmbrs_workload::edit::AddOutcome::Inserted => "inserted",
        nmbrs_workload::edit::AddOutcome::Replaced => "replaced",
    };
    eprintln!(
        "{verb} `{}` in {} (backup at {}.bak)",
        result.item.name,
        workload_path.display(),
        workload_path.display(),
    );
}

fn die(prefix: &str, msg: &str) -> ! {
    eprintln!("{prefix}: {msg}");
    crate::report_sessions::exit(2);
}

/// Phase E `nmbrs report rename <old> <new> [flags]` driver.
///
/// SRD-64 §6.6: pure metadata edit through the Phase B
/// workload-edit primitive. Anchor stays at the existing
/// site. Collision policy:
/// - default: error if `<new>` is already in use;
/// - `--replace`: destructive overwrite of the existing
///   `<new>` item.
///
/// Flags accepted:
/// - `workload=<path>` — explicit workload override (peeled by
///   `extract_workload`).
/// - `--replace` — destructive overwrite.
/// - `--dry-run` — print intended change, don't write.
///
/// Session-resolution flags (`--session-path`, `--session`,
/// `--session-name`) are honoured for the workload-discovery
/// fallback (via `<session>/checkpoint.jsonl::workload_path`).
fn run_rename(
    args: &[String],
    session_dir: &std::path::Path,
    extracted_workload: Option<&std::path::Path>,
) {
    let parsed = match parse_rename_args(args) {
        Ok(p) => p,
        Err(e) => die("nmbrs report rename", &e),
    };
    // `extract_workload` peels `workload=<path>` off before
    // dispatch reaches us.
    let workload = extracted_workload.map(|p| p.to_string_lossy().into_owned());

    let workload_path = match resolve_workload_for_add(workload.as_deref(), session_dir) {
        Ok(p) => p,
        Err(e) => die("nmbrs report rename", &e),
    };

    if parsed.dry_run {
        println!(
            "# dry-run: would rename '{}' → '{}' in {}",
            parsed.old,
            parsed.new,
            workload_path.display()
        );
        if parsed.replace {
            println!("# replace: drop existing '{}' if present", parsed.new);
        }
        return;
    }

    if let Err(e) =
        nmbrs_workload::edit::rename_item(&workload_path, &parsed.old, &parsed.new, parsed.replace)
    {
        die("nmbrs report rename", &e.to_string());
    }
    eprintln!(
        "renamed `{}` → `{}` in {} (backup at {}.bak)",
        parsed.old,
        parsed.new,
        workload_path.display(),
        workload_path.display(),
    );
}

#[derive(Debug)]
struct RenameArgs {
    old: String,
    new: String,
    replace: bool,
    dry_run: bool,
}

fn parse_rename_args(args: &[String]) -> Result<RenameArgs, String> {
    let mut old: Option<String> = None;
    let mut new: Option<String> = None;
    let mut replace = false;
    let mut dry_run = false;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--replace" => {
                replace = true;
                i += 1;
            }
            "--dry-run" => {
                dry_run = true;
                i += 1;
            }
            // Session-resolution flags pass through (consumed
            // by the top-level resolver before run_rename is
            // called).
            "--session" | "--session-path" | "--session-name" | "--db" => {
                i += 2;
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown flag '{other}'"));
            }
            _ => {
                if old.is_none() {
                    old = Some(arg.clone());
                } else if new.is_none() {
                    new = Some(arg.clone());
                } else {
                    return Err(format!(
                        "unexpected positional '{arg}'; \
                         usage: nmbrs report rename <old> <new> [flags]"
                    ));
                }
                i += 1;
            }
        }
    }

    Ok(RenameArgs {
        old: old.ok_or("missing <old> name; usage: nmbrs report rename <old> <new>")?,
        new: new.ok_or("missing <new> name; usage: nmbrs report rename <old> <new>")?,
        replace,
        dry_run,
    })
}

/// Resolve which workload YAML the `--add` should mutate.
///
/// Order of precedence:
/// 1. `workload=<path>` if explicitly passed.
/// 2. `<session>/checkpoint.jsonl::workload_path`, when the
///    session was launched with a workload-file invocation
///    that recorded the path.
/// 3. Error with a remediation hint.
fn resolve_workload_for_add(
    explicit: Option<&str>,
    session_dir: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    if let Some(p) = explicit {
        let path = std::path::PathBuf::from(p);
        if !path.exists() {
            return Err(format!("workload={} does not exist", path.display()));
        }
        return Ok(path);
    }
    // Pre-SRD-44a, this fallback tried to read a
    // `workload_path` field from `checkpoint.json`, but the
    // checkpoint schema (then or now) never carries that
    // field, so the fallback path could only ever return an
    // error. SRD-44a converted the file to a JSONL event log,
    // which makes a one-shot `serde_json::from_slice` parse
    // wrong anyway. Surface the missing-flag diagnostic
    // directly until a future event type carries the workload
    // path explicitly.
    Err(format!(
        "no workload given; pass workload=<file.yaml> to \
         point at the workload to mutate (session at {})",
        session_dir.display(),
    ))
}

/// Pass-through for the flag-form invocation: the user typed
/// `nmbrs report plot --name X` (or `nmbrs report table --filter k=v`). Forward
/// everything to the renderer, including the workload= token
/// if present.
fn forward_renderer_flags(
    kind_filter: KindFilter,
    args: &[String],
    workload_arg: Option<&str>,
    session_db: Option<&Path>,
) {
    let mut full: Vec<String> = Vec::new();
    if let Some(w) = workload_arg {
        full.push(w.to_string());
    }
    // Re-inject the resolved session db as an explicit `--db`
    // (overridable by anything in `args` that supplies its own
    // `--db`) so the downstream renderer doesn't fall back to
    // `logs/latest/metrics.db` after we stripped `--session`
    // out of `args` in `extract_workload`.
    if let Some(db) = session_db {
        let already_has_db = args.iter().any(|a| a == "--db" || a.starts_with("--db="));
        if !already_has_db {
            full.push("--db".to_string());
            full.push(db.to_string_lossy().into_owned());
        }
    }
    full.extend(args.iter().cloned());
    match kind_filter {
        KindFilter::Plot => crate::plot_metrics::plot_metrics_command(&full),
        KindFilter::Table => {
            if !crate::summary::summary_command(&full).is_empty() {
                crate::report_sessions::exit(1);
            }
        }
        KindFilter::Stat => {
            // A stat has no renderer of its own to hand flags to.
            eprintln!(
                "nmbrs report stat: a row of stats is rendered by the name of a stat in it \
                 (`nmbrs report stat <name>`), and takes `--to` after the name"
            );
            crate::report_sessions::exit(2);
        }
        KindFilter::Any => {
            // Normally pre-empted by the dispatch-time check in
            // `report_command`; kept for callers that reach the
            // kindless arm some other way. Same contract: an unknown
            // flag is named as the mistake, not wrapped in dispatch
            // guidance about a form the user wasn't using.
            if let Some(first) = args.iter().find(|a| a.starts_with("--")) {
                reject_if_unknown_flag(first);
            }
            eprintln!(
                "nmbrs report: flag-form selection requires a kind \
                (use `nmbrs report plot --<flag>...` or `nmbrs report table --<flag>...`)"
            );
            crate::report_sessions::exit(2);
        }
    }
}

/// Exit(2) with an "unknown option" error when `token` (a `--flag` or
/// `--flag=value` spelling) is in NO vocabulary the CLI accepts —
/// checked against the derived closed surface
/// ([`crate::completion::known_flags`]: the spec walk, the SRD-64
/// report vocab, and the renderer flag lists), with prefix
/// suggestions drawn from that same set. No-op for known flags.
fn reject_if_unknown_flag(token: &str) {
    let flag = token.split('=').next().unwrap_or(token);
    if crate::completion::known_flags().contains(flag) {
        return;
    }
    let mut hits: Vec<String> = crate::completion::known_flags()
        .iter()
        .filter(|c| c.starts_with(flag))
        .cloned()
        .collect();
    hits.sort();
    eprintln!(
        "nmbrs report: unknown option '{flag}'.{}",
        nmbrs_workload::suggest::did_you_mean(&hits)
    );
    crate::report_sessions::exit(2);
}

#[derive(Debug, Clone, Copy)]
pub enum KindFilter {
    Any,
    Plot,
    Table,
    Stat,
}

impl KindFilter {
    fn matches(&self, k: nmbrs_workload::report::Kind) -> bool {
        use nmbrs_workload::report::Kind;
        matches!(
            (self, k),
            (KindFilter::Any, _)
                | (KindFilter::Plot, Kind::Plot)
                | (KindFilter::Table, Kind::Table)
                | (KindFilter::Stat, Kind::Stat)
        )
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ResolvedItem {
    pub name: String,
    pub kind: nmbrs_workload::report::Kind,
    pub label: Option<String>,
    pub body: String,
    /// Resolved palette name/index after the cascade (workload
    /// `defaults` → group `defaults` → item style). `None` ⇒ no
    /// override; renderer uses the default palette.
    pub palette: Option<String>,
    /// SRD-46 line dash style (`solid`, `dashed`, `dotted`,
    /// `none`).
    pub line: Option<String>,
    /// Stroke width in pixels.
    pub width: Option<f32>,
    /// Marker shape (`none`, `circle`, `square`, `triangle`,
    /// `diamond`, `plus`, `cross`).
    pub marker: Option<String>,
    /// Marker size (radius in pixels).
    pub marker_size: Option<f32>,
    /// One color for every series of a plot (`color=#RRGGBB`).
    pub color: Option<String>,
    /// The image's width and height in pixels (`figure_width=`,
    /// `figure_height=`). `None` is the renderer's own.
    pub figure_width: Option<u32>,
    pub figure_height: Option<u32>,
    /// SRD-46 target output file. `None` ⇒ default
    /// `summary.md`. Set by a preceding `file <filename>`
    /// directive in the same group.
    pub target_file: Option<String>,
    /// `as <stem>`: the stem of the figure's own files, in place of
    /// its name (SRD-46 §"The files of a figure"). `None` for the
    /// default names.
    pub stem: Option<String>,
    /// Per-series style overrides — one entry per `series
    /// <key>=<value>:<directives>` body line. Each entry binds a
    /// (key, value) discriminator to a `Style` with the same
    /// fields the item-level cascade uses (line / width /
    /// marker / size / color / palette). Forwarded to the plot
    /// renderer via `--series-override key=value:k=v k=v` so
    /// the per-series loop in `draw_chart` can substitute the
    /// override for the matching series's palette default.
    pub series_overrides: Vec<nmbrs_workload::report::SeriesOverride>,
    /// SRD-46 plot-only `with-table: true` directive — when
    /// set on a `Kind::Plot` item, the renderer emits a
    /// companion table immediately after the plot in the
    /// same markdown file. The table reuses the plot's
    /// query data (each series query becomes one column).
    pub with_table: bool,
    /// `with-tables: [label1, label2, …]` faceting list —
    /// when non-empty, the renderer fans out one companion
    /// table per distinct value tuple of the listed labels
    /// (in addition to / replacing the singular form).
    pub with_tables: Vec<String>,
    /// SRD-46 output routing after the cascade (workload
    /// `defaults` → group `defaults` → item `to`). `None` ⇒
    /// nothing declared it; the render entry point supplies
    /// the default, which differs between automatic
    /// end-of-run rendering and an explicit `nmbrs report`.
    pub destinations: Option<Vec<nmbrs_workload::report::Destination>>,
    /// How the item's section heading is written: the document's
    /// `headings` (SRD-116 §1).
    pub headings: nmbrs_workload::report::Headings,
    /// The labels of the views the item is keyed by (SRD-113): a
    /// table's rows, where its body's `group_by:` already names them
    /// first, and a plot's series. Each is added to the `by (…)` list
    /// of every aggregation of the item's queries.
    pub view_keys: Vec<String>,
    /// The labels the item is rendered once per tuple of
    /// (`split_by:`). Empty for an item that is not split, and for
    /// one rendering of a split.
    pub split_by: Vec<String>,
    /// The tuple this rendering of a split is restricted to. Empty
    /// for an item that is not split.
    pub split: Vec<(String, String)>,
    /// A stat's row: the name of the row's first stat (SRD-116 §4).
    /// The stats of a row are one item by the time a report renders
    /// ([`crate::report_stat::rows`]), named for the row.
    pub row: Option<String>,
    /// Why the item cannot be rendered, when resolving it found a
    /// reason: a computed value in its label or body that did not
    /// evaluate to one value. Rendering the item reports this and
    /// renders nothing, and the other items render.
    pub error: Option<String>,
}

impl ResolvedItem {
    /// What this rendering reads of each query: keyed by the item's
    /// views, restricted to its tuple (SRD-113).
    pub(crate) fn scope(&self) -> crate::report_views::ViewScope {
        crate::report_views::ViewScope {
            by: self.view_keys.clone(),
            only: self.split.clone(),
        }
    }

    /// What a split adds to the item's name in its files and sections
    /// (SRD-113): for one rendering, its tuple
    /// (`__ds_small__tier_1m`); for the item before it is split, the
    /// pattern its renderings follow (`__ds_*__tier_*`), which is what
    /// a listing can say of files only a render finds. Nothing for an
    /// item that is not split.
    fn split_suffix(&self) -> String {
        if self.split_by.is_empty() {
            crate::report_views::tuple_suffix(&self.split)
        } else {
            crate::report_views::pattern_suffix(&self.split_by)
        }
    }

    /// The item's name as its files and sections carry it: the name,
    /// and what its split adds after it (`sweep__ds_small__tier_1m`).
    pub(crate) fn name_in_files(&self) -> String {
        format!("{}{}", self.name, self.split_suffix())
    }

    /// What the figure's companion files are named from: its `as`
    /// stem, or its name, with a split rendering's tuple after it.
    fn stem_or_name(&self) -> String {
        match &self.stem {
            Some(stem) => {
                let (base, _) = Self::stem_and_extension(stem);
                format!("{base}{}", self.split_suffix())
            }
            None => self.name_in_files(),
        }
    }

    /// A stem, and the image extension it ends with when it names the
    /// plot's format (`curve.svg`).
    fn stem_and_extension(stem: &str) -> (&str, Option<&str>) {
        for ext in [".svg", ".png"] {
            if let Some(base) = stem.strip_suffix(ext) {
                return (base, Some(ext));
            }
        }
        (stem, None)
    }

    /// The file a table is written to: `<stem>.md`, or
    /// `<name>_table.md` (SRD-46 §"The files of a figure"), a split
    /// rendering's tuple after the stem or the name.
    fn table_file(&self) -> String {
        match &self.stem {
            Some(_) => format!("{}.md", self.stem_or_name()),
            None => format!("{}_table.md", self.name_in_files()),
        }
    }

    /// The file a plot's image is written to: `<stem>.png`, the stem
    /// itself when it ends `.svg` or `.png`, or `<name>_plot.png`. A
    /// split rendering's tuple comes after the stem or the name, ahead
    /// of the extension.
    fn image_file(&self) -> String {
        match &self.stem {
            Some(stem) => {
                let (_, ext) = Self::stem_and_extension(stem);
                format!("{}{}", self.stem_or_name(), ext.unwrap_or(".png"))
            }
            None => crate::plot_metrics::stored_output_name(&self.name_in_files()),
        }
    }
}

/// Say what is wrong with the command line and exit as a usage error.
fn usage_exit(message: &str) -> ! {
    eprintln!("nmbrs report: {message}");
    crate::report_sessions::exit(2);
}

/// The first db named by a `--db` flag, or `None`.
///
/// Accepts `--db <path>` and `--db=<path>`, and takes the first entry of a
/// comma-separated list — the same spellings the downstream renderer's parser
/// accepts, and the same "first is primary" rule it uses to anchor output.
fn db_flag_path(args: &[String]) -> Option<PathBuf> {
    let mut iter = args.iter();
    while let Some(a) = iter.next() {
        let list = if a == "--db" {
            iter.next().map(String::as_str)
        } else {
            a.strip_prefix("--db=")
        };
        if let Some(list) = list
            && let Some(first) = list.split(',').map(str::trim).find(|s| !s.is_empty())
        {
            return Some(PathBuf::from(first));
        }
    }
    None
}

/// The workload yaml a session's runs recorded. `workload_file`
/// (a path, persisted at end-of-run) wins; a LIVE session only has
/// the start-of-run `workload` row — the arg as passed, often a
/// bare name — which goes through the same name→path search `nmbrs
/// run` uses (cwd, `workloads/`, `examples/workloads/`). `None` when
/// the db is absent/unreadable
/// or no run recorded either row; an unresolvable name is returned
/// as-is so the caller's error can say what the session recorded.
fn workload_recorded_in(db_path: &Path) -> Option<PathBuf> {
    if !db_path.exists() {
        return None;
    }
    let conn = crate::report_inputs::open_read_only(db_path).ok()?;
    let meta =
        |key: &str| nmbrs_metrics::reporters::sqlite::latest_execution_metadata_value(&conn, key);
    if let Some(path) = meta("workload_file") {
        return Some(PathBuf::from(path));
    }
    let name = meta("workload")?;
    Some(PathBuf::from(
        crate::cli::resolve_workload_path(&name).unwrap_or(name),
    ))
}

fn extract_workload(args: &[String]) -> (Option<PathBuf>, Vec<String>) {
    // Global flags consumed elsewhere (`--session*` by
    // `read_session_dir`, `workload=` here, lifecycle flags by
    // `purge_stale_sessions_at_startup`). Peel them so the
    // dispatch loop's `rest.first()` classification sees only
    // the report-subcommand vocabulary (`all`, `figure`,
    // glob, `--name`, etc.). Without this, `nmbrs report
    // --session local/foo` would route to flag-form because
    // `--session` is `--`-prefixed.
    const FLAGS_WITH_VALUES: &[&str] = &[
        "--session",
        "--session-name",
        "--session-path",
        "--session-reuse",
        "--session-keep",
        "--session-shelflife",
        "--resume",
        "--polydat-lib",
        // Where the render is written, read by
        // `report_args::out_dir`.
        "--out",
    ];
    const BOOL_FLAGS: &[&str] = &[
        "--strict",
        "--no-prompt",
        "--resume-latest",
        "--force-retry-failed",
        // `--rebuild` wipes the report markdown files that
        // the workload's `report:` block declares before
        // rendering, so a workload that *removed* a plot
        // since the last `nmbrs report` doesn't leave the
        // stale section sitting in summary.md. Consumed by
        // `is_rebuild_mode`; stripped here so it doesn't
        // confuse the dispatch loop.
        "--rebuild",
        // `--clean` (only honored alongside `all`) wipes
        // every `.png` and `.md` file in the session output
        // directory before rendering. Stronger than
        // `--rebuild` — sweeps individual artifact files
        // too. Consumed by `is_clean_mode`.
        "--clean",
    ];
    let mut workload_path: Option<PathBuf> = None;
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        // The workload path is `workload=<path>`, the same kv every
        // command takes. `--workload` is not a flag.
        if let Some(p) = a.strip_prefix("workload=") {
            workload_path = Some(PathBuf::from(p));
            i += 1;
            continue;
        }
        if a == "--workload" || a.starts_with("--workload=") {
            let value = a
                .strip_prefix("--workload=")
                .or_else(|| args.get(i + 1).map(String::as_str))
                .unwrap_or("<file>");
            eprintln!("error: unrecognized flag '--workload'. Did you mean 'workload={value}'?");
            crate::report_sessions::exit(2);
        }
        if FLAGS_WITH_VALUES.contains(&a.as_str()) {
            // Skip the flag and its value.
            i += 2;
            continue;
        }
        if FLAGS_WITH_VALUES
            .iter()
            .any(|f| a.starts_with(&format!("{f}=")))
        {
            i += 1;
            continue;
        }
        if BOOL_FLAGS.contains(&a.as_str()) {
            i += 1;
            continue;
        }
        rest.push(a.clone());
        i += 1;
    }
    (workload_path, rest)
}

/// Map a parsed [`nmbrs_workload::report::ReportItem`] (plus its
/// effective style and a param map for `{name}` substitution)
/// into a [`ResolvedItem`]. Single conversion site shared by
/// both the workload-source path and the session-db fallback —
/// any new field on `ReportItem` needs to be threaded through
/// here exactly once.
/// Resolve one item for rendering.
///
/// `style` is what the cascade gives the item, its views among it, and
/// `views` what each `@<view>` stands for (SRD-113). A table that is
/// keyed by a view has the view's labels written into its body's
/// `group_by:`, so everything that reads the body reads an ordinary
/// table.
pub(crate) fn resolve_item(
    item: &nmbrs_workload::report::ReportItem,
    style: &nmbrs_workload::report::Style,
    params: &std::collections::HashMap<String, String>,
    overlay: &ParamOverlay,
    views: &nmbrs_workload::report::ViewSet,
) -> ResolvedItem {
    use nmbrs_workload::report::Kind;
    let expand = |s: &str| nmbrs_runtime::runner::expand_workload_params(s, params);
    let texts = [
        item.label.as_deref(),
        Some(item.body.as_str()),
        item.target_file.as_deref(),
    ];
    let named = |why: String| format!("{} '{}': {why}", item.kind.as_str(), item.name);
    let (labels, view_error) = match style.views.for_kind(item.kind).labels(item.kind, views) {
        Ok(labels) => (labels, None),
        Err(e) => (Default::default(), Some(named(e))),
    };
    let error = overlay
        .differing_in(texts.into_iter().flatten())
        .map(named)
        .or(view_error);
    let body = match item.kind {
        Kind::Table => {
            nmbrs_workload::report::table_spec::under_view(&expand(&item.body), &labels.keys)
        }
        _ => expand(&item.body),
    };
    ResolvedItem {
        name: item.name.clone(),
        kind: item.kind,
        label: item.label.as_deref().map(expand),
        body,
        palette: style.palette.clone(),
        line: style.line.clone(),
        width: style.width,
        marker: style.marker.clone(),
        marker_size: style.size,
        color: style.color.clone(),
        figure_width: style.figure_width,
        figure_height: style.figure_height,
        target_file: item.target_file.as_deref().map(expand),
        stem: item.as_stem.clone(),
        series_overrides: style.series.clone(),
        with_table: item.with_table,
        with_tables: item.with_tables.clone(),
        destinations: style.destinations.clone(),
        headings: Default::default(),
        view_keys: labels.keys,
        split_by: labels.split_by,
        split: Vec::new(),
        row: item.row.clone(),
        error,
    }
}

/// An item resolved with no params, no overlay and no views: what a
/// test of what happens to resolved items starts from.
#[cfg(test)]
pub(crate) fn resolve_item_for_test(
    item: &nmbrs_workload::report::ReportItem,
    style: &nmbrs_workload::report::Style,
) -> ResolvedItem {
    resolve_item(
        item,
        style,
        &Default::default(),
        &ParamOverlay::default(),
        &Default::default(),
    )
}

/// What a render adds to the params its session recorded.
#[derive(Default)]
pub(crate) struct ParamOverlay {
    /// Params given on the command line. They win over a recorded
    /// value.
    pub cli: std::collections::HashMap<String, String>,
    /// Params the sessions of one render recorded different values
    /// for, with each session's value in the order the sessions were
    /// given (SRD-116 §13). A text that reads one cannot be filled,
    /// and what reads it is not rendered. A param the command line
    /// gives a value has one value, and is not among them.
    pub differing: std::collections::BTreeMap<String, Vec<Option<String>>>,
}

impl ParamOverlay {
    /// The params of this command line, and no sessions to disagree.
    pub(crate) fn of_cli(cli: std::collections::HashMap<String, String>) -> Self {
        Self {
            cli,
            differing: Default::default(),
        }
    }

    /// Why `texts` cannot be filled: the first param they read that
    /// the sessions disagree about. `None` when they read none.
    fn differing_in<'a>(&self, texts: impl Iterator<Item = &'a str>) -> Option<String> {
        let texts: Vec<&str> = texts.collect();
        self.differing.iter().find_map(|(name, values)| {
            let placeholder = format!("{{{name}}}");
            if !texts.iter().any(|t| t.contains(&placeholder)) {
                return None;
            }
            let values: Vec<String> = values
                .iter()
                .map(|v| match v {
                    Some(v) => format!("`{v}`"),
                    None => "none".to_string(),
                })
                .collect();
            Some(format!(
                "param `{name}` differs between the sessions ({}). What differs between sessions belongs in a label; or give `{name}=<value>` on the command line",
                values.join(", ")
            ))
        })
    }
}

/// A report's plot as `nmbrs report plot` renders it by name.
pub(crate) struct NamedPlot {
    /// The item's name.
    pub name: String,
    /// Its body, the per-series styles written back into it.
    pub body: String,
    /// The labels of the views its series are keyed by (SRD-113).
    pub view_keys: Vec<String>,
    /// The labels it is rendered once per tuple of. A plot that has
    /// any is the report's to render (`nmbrs report <name>`).
    pub split_by: Vec<String>,
}

/// Filter the resolved items to `Kind::Plot` and project to what
/// `plot_metrics` consumes when looking up a named plot by `--name`
/// or by `all`.
/// Single source of truth: both the report-rendering pipeline
/// and the plot-rendering pipeline route through
/// [`resolve_items`], so `with-table` / `target` / style
/// directive stripping happens in exactly one place.
pub(crate) fn plot_body_specs(
    workload_path: Option<&Path>,
    session_db: Option<&Path>,
) -> Result<Vec<NamedPlot>, String> {
    use nmbrs_workload::report::Kind;
    let report = resolve_items(workload_path, session_db, false, &ParamOverlay::default())?;
    Ok(report
        .items
        .into_iter()
        .filter(|i| matches!(i.kind, Kind::Plot))
        .map(|i| {
            // The report parser tokenizes `style key=value:...`
            // lines OUT of the body into `series_overrides` —
            // the report-cmd path then converts them into
            // `--style` CLI args at dispatch. But the
            // `nmbrs report plot --name X workload=Y` path goes
            // directly to `parse_spec(body)` and would miss
            // them. Re-append in the canonical
            // `style key=value:k=v k=v` shape so the
            // plot-body parser (which now recognises this
            // form) picks them up.
            let mut body = i.body;
            for so in &i.series_overrides {
                if !body.ends_with('\n') && !body.is_empty() {
                    body.push('\n');
                }
                body.push_str("style ");
                body.push_str(&so.key);
                body.push('=');
                body.push_str(&so.value);
                body.push(':');
                let mut first = true;
                for line in so.style.scalar_directive_lines() {
                    if !first {
                        body.push(' ');
                    }
                    first = false;
                    body.push_str(&line);
                }
                body.push('\n');
            }
            NamedPlot {
                name: i.name,
                body,
                view_keys: i.view_keys,
                split_by: i.split_by,
            }
        })
        .collect())
}

/// A report as it will be rendered: its items, and what the report
/// declares around them.
pub(crate) struct ResolvedReport {
    /// The items, in declaration order, with params filled.
    pub items: Vec<ResolvedItem>,
    /// Whether the items were synthesized from the workload's
    /// fixtures (SRD-109), the workload declaring no `report:` items.
    pub synthesized: bool,
    /// Where the items were read from.
    pub source: ItemSource,
    /// Which of the items are tables stored in the session (SRD-64).
    pub stored: crate::report_stored::StoredTables,
    /// The document the report renders into (SRD-116 §1), its title
    /// and subtitle with params filled.
    pub document: nmbrs_workload::report::Document,
    /// The reference series the report's expressions read
    /// (SRD-116 §12).
    pub reference: Vec<nmbrs_workload::report::ReferenceSeries>,
    /// Why the document's title or its subtitle could not be filled
    /// with params, when it could not. That part keeps its words as
    /// declared, and a render that shows it counts a failure.
    pub title_faults: crate::report_frame::TitleFaults,
}

impl ResolvedReport {
    fn empty() -> Self {
        Self {
            items: Vec::new(),
            synthesized: false,
            source: ItemSource::Nothing,
            stored: Default::default(),
            document: Default::default(),
            reference: Vec::new(),
            title_faults: Default::default(),
        }
    }

    /// Give every item what it takes from the report around it: the
    /// stats of a row are put together, and each item is given the
    /// document's heading style and the values its words quote from
    /// the session at `db_path` (SRD-116 §3).
    fn finish(mut self, db_path: &Path) -> Self {
        // The stats of a row are one item from here on (SRD-116 §4).
        self.items = crate::report_stat::rows(std::mem::take(&mut self.items));
        for item in &mut self.items {
            item.headings = self.document.headings;
        }
        crate::computed::fill_items(&mut self.items, db_path, &self.reference);
        self
    }
}

/// A document with the params of its title and subtitle filled, and
/// why either could not be when the sessions disagree about a param
/// it reads. Each is filled by itself: one that cannot be keeps its
/// words as declared, and the other is filled all the same.
fn expand_document(
    document: &nmbrs_workload::report::Document,
    params: &std::collections::HashMap<String, String>,
    overlay: &ParamOverlay,
) -> (
    nmbrs_workload::report::Document,
    crate::report_frame::TitleFaults,
) {
    let fill = |text: &Option<String>, what: &str| -> (Option<String>, Option<String>) {
        let Some(text) = text else {
            return (None, None);
        };
        match overlay.differing_in(std::iter::once(text.as_str())) {
            Some(why) => (
                Some(text.clone()),
                Some(format!("the document's {what}: {why}")),
            ),
            None => (
                Some(nmbrs_runtime::runner::expand_workload_params(text, params)),
                None,
            ),
        }
    };
    let (title, title_fault) = fill(&document.title, "title");
    let (subtitle, subtitle_fault) = fill(&document.subtitle, "subtitle");
    (
        nmbrs_workload::report::Document {
            title,
            subtitle,
            ..document.clone()
        },
        crate::report_frame::TitleFaults {
            title: title_fault,
            subtitle: subtitle_fault,
        },
    )
}

/// Resolve the report a parsed workload declares, with the workload's
/// params filled.
///
/// Shared by both resolution paths so an item resolved from a stored
/// `workload_yaml` is identical to one resolved from the file on disk — the two
/// must not drift, or the same report would render differently depending on how
/// it was reached.
fn report_from_workload(
    source: ItemSource,
    workload: &nmbrs_workload::model::Workload,
    synthesized_only: bool,
    scenario: Option<&str>,
    overlay: &ParamOverlay,
) -> Result<ResolvedReport, String> {
    // Report items routinely contain `{cql_dialect}`-style placeholders that
    // operators expect rendered with the workload's declared values. Expand once
    // here so every downstream consumer (markdown assembler, plot renderer) sees
    // resolved literals.
    let params: std::collections::HashMap<String, String> = workload.params.clone();
    // SRD-109 — no explicit `report:` block ⇒ SYNTHESIZE one from the
    // workload's structural fixtures (key_metrics designations +
    // anchors) and feed it through the SAME parse_report entry the
    // YAML path uses. Well-formedness violations (unknown family,
    // silent flatten through a non-anchored sweep) are report-time
    // errors by contract — never warnings.
    let synthesized;
    let was_synthesized = synthesized_only || workload.report.groups.is_empty();
    let report: &nmbrs_workload::report::Report =
        if synthesized_only || workload.report.groups.is_empty() {
            let mapping = nmbrs_workload::report_synth::synthesize_forced_for(workload, scenario)?;
            let parsed = nmbrs_workload::report::parse_report(&mapping).map_err(|e| {
                format!(
                    "synthesized report failed its own \
                                      grammar (bug in synthesis): {e}"
                )
            })?;
            synthesized = parsed.report;
            &synthesized
        } else {
            &workload.report
        };
    // What each `@<view>` of the report stands for (SRD-113): the
    // anchors of the workload's scenarios. A report that names none
    // asks nothing of them.
    let views = if report.names_views() {
        let views = nmbrs_workload::report_synth::anchor_views(workload)?;
        report.check_views(&views)?;
        views
    } else {
        Default::default()
    };
    let mut items: Vec<ResolvedItem> = Vec::new();
    for group in &report.groups {
        for item in &group.items {
            let style = report.effective_style(group, item);
            items.push(resolve_item(item, &style, &params, overlay, &views));
        }
    }
    // The document and the reference series are the workload's own
    // even when its items are synthesized: a workload may declare
    // what its report is titled and stands beside, and leave the
    // tables to its fixtures.
    let (document, title_faults) = expand_document(&workload.report.document, &params, overlay);
    Ok(ResolvedReport {
        items,
        synthesized: was_synthesized,
        source,
        stored: Default::default(),
        document,
        reference: workload.report.reference.clone(),
        title_faults,
    })
}

/// Resolve the report to render.
///
/// With `workload_path` the report is the file's, loaded as the
/// session ran it: each param takes the value the session recorded,
/// unless the command line gives it another. Without, it is what the
/// session stored: its `report.<name>` rows, or, while a run is still
/// going and has stored none, the workload source the run started
/// from.
pub(crate) fn resolve_items(
    workload_path: Option<&Path>,
    session_db: Option<&Path>,
    synthesized_only: bool,
    overlay: &ParamOverlay,
) -> Result<ResolvedReport, String> {
    use crate::report_inputs;
    let cli = &overlay.cli;
    let db_path: PathBuf = session_db
        .map(Path::to_path_buf)
        .unwrap_or_else(nmbrs_runtime::session::latest_metrics_db);
    let conn = db_path
        .exists()
        .then(|| report_inputs::open_read_only(&db_path).ok())
        .flatten();
    // The executed scenario, when a session db is reachable: scopes
    // synthesis to what actually ran, so views don't carry
    // structurally-empty columns from sibling scenarios.
    let scenario: Option<String> = conn.as_ref().and_then(|c| {
        nmbrs_metrics::reporters::sqlite::latest_execution_metadata_value(c, "scenario")
    });
    let scenario = scenario.as_deref();
    if let Some(p) = workload_path {
        let resolved = crate::cli::resolve_workload_path(&p.to_string_lossy())
            .map(PathBuf::from)
            .unwrap_or_else(|| p.to_path_buf());
        if !resolved.exists() {
            return Err(format!("workload '{}' not found", resolved.display()));
        }
        // The workload a report reads is the bound workload: an
        // implementation is resolved into its blueprint exactly as
        // `nmbrs run` resolves it (SRD-108), so the items are the ones
        // the run of this same file rendered. Its params are the
        // session's: a report is about a session, and `{table}` in a
        // query means the table that session wrote.
        let workload = report_inputs::load_workload_for_session(&resolved, Some(&db_path), cli)?;
        let report = report_from_workload(
            ItemSource::WorkloadFile,
            &workload,
            synthesized_only,
            scenario,
            overlay,
        )?;
        return Ok(with_stored_tables(report, conn.as_ref(), overlay, &db_path));
    }
    // Db fallback: read `report.<name>` rows from the session db
    // (SRD-46). Each value carries the kind keyword + name + optional
    // `label "..."` + spec body — the same shape the report parser
    // ingests.
    let Some(conn) = conn else {
        return Ok(ResolvedReport::empty());
    };
    // The session's recorded params fill `{name}` placeholders in the
    // stored items, as the workload's params do on the file path; a
    // param given on this command line wins.
    let mut params = report_inputs::session_params(&conn);
    params.extend(cli.iter().map(|(k, v)| (k.clone(), v.clone())));
    let rows = nmbrs_metrics::reporters::sqlite::latest_execution_metadata_like(&conn, "report.%");
    // What each `@<view>` of a stored item stands for (SRD-113).
    let views = report_inputs::stored_views(&db_path)?;
    let mut out: Vec<(Option<usize>, ResolvedItem)> = Vec::new();
    for row in rows {
        // The db value is one item's persisted form (header line +
        // indented directives, per
        // `ReportItem::to_yaml_directive_string`). Delegate to the
        // workload-side parser so directive handling lives in one
        // place and stays in lockstep with the YAML path. An item
        // that no longer parses is named, not dropped: the report
        // would otherwise be short by one item with nothing said.
        if row.0.strip_prefix("report.").is_none() {
            continue;
        }
        match nmbrs_workload::report::parse_persisted_item(&row.1) {
            // A stored item carries the style the cascade gave it
            // (SRD-46 "Persistence"); the session holds no `defaults`.
            Ok(item) => out.push((
                item.order,
                resolve_item(&item, &item.style, &params, overlay, &views),
            )),
            Err(e) => eprintln!(
                "nmbrs report: stored item `{}` does not parse and is left out: {e}",
                row.0
            ),
        }
    }
    if !out.is_empty() {
        // Restore declaration order from the persisted `order <n>`
        // directive; legacy rows without it keep their key order,
        // after every ordered item (stable sort).
        out.sort_by_key(|(order, _)| order.unwrap_or(usize::MAX));
        let (document, title_faults) =
            expand_document(&report_inputs::stored_document(&db_path)?, &params, overlay);
        let report = ResolvedReport {
            items: out.into_iter().map(|(_, item)| item).collect(),
            synthesized: false,
            source: ItemSource::StoredItems,
            stored: Default::default(),
            document,
            reference: report_inputs::stored_reference(&db_path)?,
            title_faults,
        };
        return Ok(with_stored_tables(report, Some(&conn), overlay, &db_path));
    }
    // LIVE-SESSION fallback: no `report.*` rows yet. Those are persisted when
    // a run ENDS, so during a run the db has none — which used to force
    // `workload=<file>` and made the same report reachable one way live and
    // another way afterwards.
    //
    // The run start already stored the entire workload source under
    // `workload_yaml`, so nothing new is needed: parse the report block out of
    // that. The command therefore behaves identically at any point in a run's
    // life, and resolves against the workload as it was WHEN THE RUN STARTED
    // rather than whatever the file says now — which is the more truthful
    // source for a report about that run.
    let yaml =
        nmbrs_metrics::reporters::sqlite::latest_execution_metadata_value(&conn, "workload_yaml");
    if let Some(yaml) = yaml {
        let recorded = report_inputs::session_params(&conn);
        let loaded = report_inputs::with_session_params(&recorded, cli, |params| {
            nmbrs_workload::parse::parse_workload(&yaml, params)
        });
        match loaded {
            Ok(w) => {
                let report =
                    report_from_workload(ItemSource::StoredWorkload, &w, false, scenario, overlay)?;
                return Ok(with_stored_tables(report, Some(&conn), overlay, &db_path));
            }
            Err(e) => {
                eprintln!(
                    "nmbrs report: stored workload_yaml did not parse \
                               ({e}); pass `workload=<file>` to override"
                );
            }
        }
    }
    // No report of its own: the session's stored tables are its items.
    Ok(with_stored_tables(
        ResolvedReport::empty(),
        Some(&conn),
        overlay,
        &db_path,
    ))
}

/// A resolved report with the session's stored tables after its own
/// items (SRD-64, `report_stored`), and every item given what it takes
/// from the report around it.
fn with_stored_tables(
    mut report: ResolvedReport,
    conn: Option<&rusqlite::Connection>,
    overlay: &ParamOverlay,
    db_path: &Path,
) -> ResolvedReport {
    if let Some(conn) = conn {
        crate::report_stored::append(&mut report, conn, overlay);
    }
    report.finish(db_path)
}

/// One-line content hint for a figure whose author gave no
/// label: tables show their grouping and column names, plots
/// their axis metrics and series keys — the listing must say
/// what each item REPORTS, not just what it is called.
fn content_hint(item: &ResolvedItem) -> String {
    use nmbrs_workload::report::Kind;
    match item.kind {
        Kind::Table => {
            // A body that does not parse is listed as such: the
            // listing is where an operator looks to see what a
            // report holds, and the render will refuse the item.
            let cfg = match nmbrs_workload::model::SummaryConfig::parse(&item.body) {
                Ok(cfg) => cfg,
                Err(e) => return format!("does not parse: {e}"),
            };
            let cols: Vec<&str> = if cfg.table.columns.is_empty() {
                cfg.columns.iter().map(String::as_str).collect()
            } else {
                cfg.table.columns.iter().map(|c| c.name.as_str()).collect()
            };
            let cols = if cols.is_empty() {
                "(all gauges)".to_string()
            } else {
                cols.join(", ")
            };
            let mut shape = String::new();
            if !cfg.table.group_by.is_empty() {
                shape.push_str(&format!("by {}", cfg.table.group_by.join(",")));
            }
            if !cfg.table.pivot.is_empty() {
                if !shape.is_empty() {
                    shape.push(' ');
                }
                shape.push_str(&format!("across {}", cfg.table.pivot.join(",")));
            }
            if cfg.table.transpose {
                if !shape.is_empty() {
                    shape.push(' ');
                }
                shape.push_str("turned");
            }
            if shape.is_empty() {
                format!("columns: {cols}")
            } else {
                format!("{shape}: {cols}")
            }
        }
        Kind::Plot => {
            let mut axes: Vec<String> = Vec::new();
            let mut series = String::new();
            for line in item.body.lines() {
                let l = line.trim();
                if let Some(rest) = l.strip_prefix("series") {
                    series = rest.trim_start_matches([':', ' ']).to_string();
                }
                for prefix in ["y1:", "y2:", "y3:", "y4:", "y:", "x1:", "x:"] {
                    if let Some(expr) = l.strip_prefix(prefix) {
                        // Pull up to two metric identifiers (paired
                        // mode carries x and y in one tuple).
                        let mut rest = expr;
                        for _ in 0..2 {
                            match crate::plot_metrics::metric_name_from_query(rest) {
                                Some(m) => {
                                    let idx =
                                        rest.find(&m).map(|i| i + m.len()).unwrap_or(rest.len());
                                    axes.push(m);
                                    rest = &rest[idx..];
                                }
                                None => break,
                            }
                        }
                    }
                }
            }
            axes.dedup();
            let mut hint = axes.join(" vs ");
            if hint.is_empty() {
                hint = "(no axis queries)".to_string();
            }
            if !series.is_empty() {
                hint.push_str(&format!("; series {series}"));
            }
            hint
        }
        _ => String::new(),
    }
}

/// Wrap a listing hint at its comma boundaries so long column lists
/// never wrap mid-name in the terminal; continuation lines align
/// under the hint column. Width comes from the tty (single line when
/// stderr isn't one — piped output stays grep-friendly).
fn wrap_hint(text: &str, indent: usize) -> String {
    match nmbrs_runtime::activity::terminal_cols() {
        Some(width) => wrap_hint_to(text, indent, width),
        None => text.to_string(),
    }
}

fn wrap_hint_to(text: &str, indent: usize, width: usize) -> String {
    let avail = width.saturating_sub(indent).max(20);
    if text.chars().count() <= avail {
        return text.to_string();
    }
    let mut out = String::new();
    let mut line_len = 0usize;
    for (i, part) in text.split(", ").enumerate() {
        let plen = part.chars().count();
        if i > 0 {
            if line_len + 2 + plen > avail {
                out.push_str(",\n");
                out.push_str(&" ".repeat(indent));
                line_len = 0;
            } else {
                out.push_str(", ");
                line_len += 2;
            }
        }
        out.push_str(part);
        line_len += plen;
    }
    out
}

fn print_listing(
    items: &[ResolvedItem],
    filter: KindFilter,
    stored: &crate::report_stored::StoredTables,
) {
    use nmbrs_workload::report::Kind;
    let kind_label = match filter {
        KindFilter::Any => "items",
        KindFilter::Plot => "plots",
        KindFilter::Table => "tables",
        KindFilter::Stat => "rows of stats",
    };
    let total = items.iter().filter(|i| filter.matches(i.kind)).count();
    if total == 0 {
        eprintln!("(no report items defined)");
        return;
    }
    println!("# Report {kind_label} ({total} total)");

    // Figure numbers count only plot+table; text/file are
    // skipped (SRD-46). The number prints alongside each
    // figure; text shows a `T` prefix; file shows the section
    // header.
    let mut fig_num: usize = 0;
    let mut last_target: Option<String> = None;
    for item in items.iter() {
        if !filter.matches(item.kind) {
            // Bump fig counter to keep numbering stable even
            // when the listing is filtered.
            if item.kind.is_figure() {
                fig_num += 1;
            }
            continue;
        }
        // Section banner when target_file changes.
        let this_target = item.target_file.clone();
        if this_target != last_target {
            match this_target.as_deref() {
                Some(t) => println!("\nfile {t}:"),
                None => println!("\n(default → summary.md):"),
            }
            last_target = this_target;
        }
        match item.kind {
            Kind::Plot | Kind::Table => {
                fig_num += 1;
                let hint = content_hint(item);
                let mut display = match item.label.as_deref() {
                    Some(l) if !l.is_empty() => format!("\"{l}\" — {hint}"),
                    _ => hint,
                };
                // What the item takes from the workload's views.
                if !item.view_keys.is_empty() {
                    display.push_str(&format!(" — keyed by {}", item.view_keys.join(", ")));
                }
                if !item.split_by.is_empty() {
                    display.push_str(&format!(" — one for each {}", item.split_by.join(", ")));
                }
                if stored.holds(&item.name) {
                    display.push_str(" — stored in the session with --create");
                }
                let prefix = format!(
                    "  {fig_num:3} — {name:24} {kind:6} ",
                    name = item.name,
                    kind = item.kind.as_str()
                );
                let indent = prefix.chars().count();
                println!("{prefix}{}", wrap_hint(&display, indent));
            }
            Kind::Text => {
                let label = item.label.as_deref().unwrap_or("");
                let preview = item.body.lines().next().unwrap_or("").trim();
                let preview = if preview.len() > 40 {
                    format!("{}…", &preview[..40])
                } else {
                    preview.to_string()
                };
                let display = if !label.is_empty() {
                    label.to_string()
                } else {
                    preview
                };
                println!(
                    "    T — {name:24} {kind:6} \"{display}\"",
                    name = item.name,
                    kind = item.kind.as_str()
                );
            }
            Kind::Stat => {
                // A row of stats, named for its first: its heading,
                // then the stats in it.
                let label = item.label.as_deref().unwrap_or("");
                let mut display = format!(
                    "\"{label}\" — {}",
                    crate::report_stat::members(item).join(", ")
                );
                if !item.split_by.is_empty() {
                    display.push_str(&format!(" — one for each {}", item.split_by.join(", ")));
                }
                let prefix = format!(
                    "    S — {name:24} {kind:6} ",
                    name = item.name,
                    kind = item.kind.as_str()
                );
                let indent = prefix.chars().count();
                println!("{prefix}{}", wrap_hint(&display, indent));
            }
            Kind::File => {
                let label = item.label.as_deref().unwrap_or("");
                println!(
                    "    F — {name:24} {kind:6} \"{label}\"",
                    name = item.name,
                    kind = item.kind.as_str()
                );
            }
            Kind::Details => {
                let label = item.label.as_deref().unwrap_or("run details");
                println!(
                    "    D — {name:24} {kind:6} \"{label}\"",
                    name = item.name,
                    kind = item.kind.as_str()
                );
            }
        }
    }

    // Closing summary: what this report will actually produce —
    // figure counts by kind, total table columns, and text
    // sections — so the listing reads as a report inventory, not
    // just a name index.
    let shown: Vec<&ResolvedItem> = items.iter().filter(|i| filter.matches(i.kind)).collect();
    let tables = shown
        .iter()
        .filter(|i| matches!(i.kind, Kind::Table))
        .count();
    let plots = shown
        .iter()
        .filter(|i| matches!(i.kind, Kind::Plot))
        .count();
    let texts = shown
        .iter()
        .filter(|i| matches!(i.kind, Kind::Text))
        .count();
    let files = shown
        .iter()
        .filter(|i| matches!(i.kind, Kind::File))
        .count();
    let columns: usize = shown
        .iter()
        .filter(|i| matches!(i.kind, Kind::Table))
        .map(
            |i| match nmbrs_workload::model::SummaryConfig::parse(&i.body) {
                Ok(cfg) if cfg.table.columns.is_empty() => cfg.columns.len(),
                Ok(cfg) => cfg.table.columns.len(),
                Err(_) => 0,
            },
        )
        .sum();
    let mut parts: Vec<String> = Vec::new();
    if tables > 0 {
        parts.push(format!("{tables} table(s) totalling {columns} column(s)"));
    }
    if plots > 0 {
        parts.push(format!("{plots} plot(s)"));
    }
    let stat_rows = shown
        .iter()
        .filter(|i| matches!(i.kind, Kind::Stat))
        .count();
    if stat_rows > 0 {
        parts.push(format!("{stat_rows} row(s) of stats"));
    }
    if texts > 0 {
        parts.push(format!("{texts} text section(s)"));
    }
    if files > 0 {
        parts.push(format!("{files} named report file(s)"));
    }
    if !parts.is_empty() {
        println!("\n{} figure(s): {}", tables + plots, parts.join(", "));
    }

    // Name the files rendering will produce: every item's target
    // markdown (default summary.md) plus each table's own
    // `<name>_table.md`. Plot image names depend on renderer flags,
    // so they are counted, not guessed.
    let mut outputs: Vec<String> = Vec::new();
    for i in &shown {
        let target = i
            .target_file
            .clone()
            .unwrap_or_else(|| "summary.md".to_string());
        if !outputs.contains(&target) {
            outputs.push(target);
        }
        if matches!(i.kind, Kind::Table) {
            // A table that is split writes a file for each tuple the
            // session holds, which only a render finds: the listing
            // names them by their pattern.
            // (`by_lane__depth_*_table.md`).
            let t = i.table_file();
            if !outputs.contains(&t) {
                outputs.push(t);
            }
        }
    }
    if !outputs.is_empty() {
        outputs.sort();
        let listing = outputs.join(", ");
        let prefix = "renders to: ";
        let mut tail = String::new();
        if plots > 0 {
            tail = format!(" (+{plots} plot image(s), named per figure)");
        }
        println!(
            "{prefix}{}{tail}",
            wrap_hint(&listing, prefix.chars().count())
        );
    }
}

// Selector + render context threaded explicitly; the sibling
// `render_by_*` helpers share this shape.
#[allow(clippy::too_many_arguments)]
fn render_all(
    items: &[ResolvedItem],
    filter: KindFilter,
    passthrough: &[String],
    workload_arg: Option<&str>,
    output_root: &Path,
    session_db: Option<&Path>,
    reference: &[nmbrs_workload::report::ReferenceSeries],
    strict: bool,
) -> Vec<String> {
    // SRD-46: figure numbers count only plot+table items, in
    // their order across the whole resolved item list. The
    // counter advances even when the kind filter excludes the
    // item, so numbers stay stable regardless of which subset
    // the operator renders.
    let mut fig_num: usize = 0;
    let mut failures: Vec<String> = Vec::new();
    let to_render: usize = items.iter().filter(|i| filter.matches(i.kind)).count();
    if to_render == 0 {
        // Items resolved but the kind filter excluded all of
        // them — distinguishable from the "no items at all"
        // case the caller already warned about.
        eprintln!(
            "nmbrs report: 0 of {} item(s) match the kind filter \
             (rendering nothing)",
            items.len(),
        );
        return failures;
    }
    eprintln!("nmbrs report: rendering {} item(s)…", to_render);
    // A render of every item is a render of the whole report, which is
    // what an HTML document is written from (SRD-116 §7).
    if matches!(filter, KindFilter::Any) {
        crate::report_html::begin();
    }
    let mut idx = 0;
    for item in items.iter() {
        if item.kind.is_figure() {
            fig_num += 1;
        }
        if !filter.matches(item.kind) {
            continue;
        }
        idx += 1;
        // Per-item heading so the operator can map the
        // downstream renderer output (plot points, table
        // rows, error lines) back to the item it came from.
        // The figure-number prefix matches `nmbrs report list`
        // / `nmbrs report figure N` so cross-referencing
        // works.
        let fig_label = if item.kind.is_figure() {
            format!("[fig {}] ", fig_num)
        } else {
            String::new()
        };
        eprintln!(
            "  ({}/{}) {}{} {}",
            idx,
            to_render,
            fig_label,
            item.kind.as_str(),
            item.name
        );
        if let Err(e) = nmbrs_runtime::report_manifest::Recording::item(&item.name, || {
            render_one(
                fig_num,
                item,
                passthrough,
                workload_arg,
                output_root,
                session_db,
                reference,
            )
        }) {
            classify_render_error(e, strict, &mut failures);
        }
    }
    eprintln!(
        "nmbrs report: rendered {} item(s); {} failure(s)",
        to_render,
        failures.len()
    );
    failures
}

/// Detect SRD-15 strict mode from the args passed to
/// `report_command`. Mirrors the convention used by the
/// runner: `--strict` literally on the arg list, or
/// `NMBRS_STRICT=true`. When strict is on, no-data
/// figure-render errors keep their hard-failure semantics.
fn is_strict_mode(args: &[String]) -> bool {
    args.iter().any(|a| a == "--strict") || env_flag_or_exit("NMBRS_STRICT")
}

/// Read a boolean `NMBRS_*` env flag (unset = `false`; set =
/// `true` / `false`). Any other value is a usage error: print it
/// and exit 2 rather than guess.
pub(crate) fn env_flag_or_exit(name: &str) -> bool {
    nmbrs_workload::boolean::env_flag(name).unwrap_or_else(|e| {
        eprintln!("error: {e}");
        crate::report_sessions::exit(2);
    })
}

/// True when `--rebuild` is on the arg list. Activates the
/// "fresh markdown" code path that deletes every report file
/// the workload would write to *before* the renderer runs.
/// Use case: the operator removed a plot from the workload's
/// `report:` block and wants the resulting markdown to match
/// the new declaration set without orphan sections from the
/// previous render.
fn is_rebuild_mode(args: &[String]) -> bool {
    args.iter().any(|a| a == "--rebuild") || env_flag_or_exit("NMBRS_REPORT_REBUILD")
}

/// True when `--clean` is on the arg list (or `NMBRS_REPORT_CLEAN`
/// is set): the render ends by removing the report artifacts an
/// earlier render recorded in the directory's manifest and the
/// current report no longer declares (SRD-64 §2.0, SRD-116 §6).
fn is_clean_mode(args: &[String]) -> bool {
    args.iter().any(|a| a == "--clean") || env_flag_or_exit("NMBRS_REPORT_CLEAN")
}

/// Close a render's record into `output_root`'s manifest, and say what
/// the render wrote and what `--clean` removed.
fn close_recording(
    recording: nmbrs_runtime::report_manifest::Recording,
    clean: bool,
    items: &[ResolvedItem],
    output_root: &Path,
) {
    let mut targets: std::collections::BTreeSet<String> = crate::report_frame::target_files(items)
        .into_keys()
        .collect();
    // The default report file and the index are the render's own.
    targets.insert(crate::report_frame::DEFAULT_FILE.to_string());
    targets.insert("index.md".to_string());
    let remove_section =
        |file: &Path, anchor: &str| crate::report::remove_named_section(file, anchor).map(|_| ());
    let declared = nmbrs_runtime::report_manifest::Declared {
        items: items.iter().map(|i| i.name.clone()).collect(),
        targets,
        remove_section: &remove_section,
    };
    let finished = recording.finish(clean.then_some(&declared));
    // The closing inventory. The index is rewritten by every render,
    // so naming it each time says nothing.
    let written: Vec<&str> = finished
        .written
        .iter()
        .map(String::as_str)
        .filter(|name| *name != "index.md")
        .collect();
    if !written.is_empty() {
        let listing = written.join(", ");
        let prefix = format!(
            "nmbrs report: wrote {} file(s) under {}: ",
            written.len(),
            output_root.display()
        );
        eprintln!("{prefix}{}", wrap_hint(&listing, prefix.chars().count()));
    }
    for note in &finished.notes {
        eprintln!("nmbrs report: {note}");
    }
    if clean {
        for path in &finished.removed {
            eprintln!(
                "nmbrs report: --clean removed {}",
                output_root.join(path).display()
            );
        }
        for (path, anchor) in &finished.removed_sections {
            eprintln!(
                "nmbrs report: --clean removed section '{anchor}' of {}",
                output_root.join(path).display()
            );
        }
        eprintln!(
            "nmbrs report: --clean removed {} file(s) and {} section(s) the report no longer declares",
            finished.removed.len(),
            finished.removed_sections.len()
        );
    }
}

/// Delete every report markdown file that the resolved
/// items would write to. Called before rendering when
/// `--rebuild` is set so a re-render reflects the *current*
/// workload declaration set, not a union of every prior
/// run's sections.
///
/// The wipe is scoped to declared-target files only: items
/// without a `target_file` set fall through to the default
/// `summary.md`, and that's deleted exactly once even when
/// many items share it. Files outside the resolved-target
/// set are left untouched — ad-hoc `nmbrs report scratch`
/// output, hand-edited notes, prior-run images, all
/// preserved.
fn rebuild_wipe_targets(items: &[ResolvedItem], output_root: &Path) {
    use std::collections::HashSet;
    let mut targets: HashSet<PathBuf> = HashSet::new();
    for item in items {
        let target = item.target_file.as_deref().unwrap_or("summary.md");
        targets.insert(output_root.join(target));
    }
    for path in &targets {
        match std::fs::remove_file(path) {
            Ok(()) => eprintln!("nmbrs report: --rebuild removed '{}'", path.display()),
            // ENOENT is expected — first-run rebuild has
            // nothing to wipe; that's fine. Other errors
            // (permission, I/O) print so the operator
            // notices, but don't abort the render — the
            // renderer will fail with a clearer message
            // if it can't write.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => eprintln!(
                "nmbrs report: --rebuild: could not remove '{}': {e}",
                path.display(),
            ),
        }
    }
}

/// Classify a render error as a warning vs failure based on
/// strict-mode and the `[no-data]` sentinel. In strict mode
/// every error is a failure (legacy behaviour); otherwise
/// no-data errors print as warnings and don't trigger a
/// nonzero exit. Used by every render-batch entry point.
/// Post-run entry (SRD-46 auto-render): render every report item
/// the runner persisted into the session db — plots, tables, text
/// sections, and `file` targets — through the SAME pipeline as
/// `nmbrs report all`, but non-exiting: the run's outcome is
/// already decided, so no-data conditions downgrade to warnings
/// (unless NMBRS_STRICT) and real render failures come back to the
/// caller instead of `process::exit`-ing.
pub fn render_session_reports(db_path: &Path) -> Result<usize, Vec<String>> {
    let resolved =
        resolve_items(None, Some(db_path), false, &ParamOverlay::default()).map_err(|e| vec![e])?;
    let resolved_reference = resolved.reference;
    let mut items = resolved.items;
    if items.is_empty() {
        return Ok(0);
    }
    // SRD-46 routing — AUTOMATIC end-of-run render. This is the
    // path the workload governs: an item goes where its `to:`
    // says, and an item that declared nothing goes to the session
    // directory ONLY. stdout is never implied here, because a
    // run's stdout is its op output — appending a report that
    // carries wall-clock values would make that output
    // non-reproducible for anything comparing two runs.
    for it in &mut items {
        it.destinations = Some(
            it.destinations
                .clone()
                .unwrap_or_else(|| vec![nmbrs_workload::report::Destination::SessionDir]),
        );
    }
    let items = items;
    let output_root = db_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let strict = env_flag_or_exit("NMBRS_STRICT");
    let failures = render_all(
        &items,
        KindFilter::Any,
        &[],
        None,
        &output_root,
        Some(db_path),
        &resolved_reference,
        strict,
    );
    if failures.is_empty() {
        Ok(items.len())
    } else {
        Err(failures)
    }
}

fn classify_render_error(e: String, strict: bool, failures: &mut Vec<String>) {
    let is_no_data = crate::plot_metrics::is_no_data_error(&e);
    let display = crate::plot_metrics::strip_no_data_prefix(&e);
    if is_no_data && !strict {
        eprintln!("WARNING: {display}");
    } else {
        eprintln!("ERROR: {display}");
        failures.push(display);
    }
}

// Selector + render context threaded explicitly; the sibling
// `render_by_*` helpers share this shape.
#[allow(clippy::too_many_arguments)]
fn render_by_index(
    items: &[ResolvedItem],
    filter: KindFilter,
    n_arg: &str,
    passthrough: &[String],
    workload_arg: Option<&str>,
    output_root: &Path,
    session_db: Option<&Path>,
    reference: &[nmbrs_workload::report::ReferenceSeries],
    strict: bool,
) -> Vec<String> {
    let indices = match parse_figure_selector(n_arg) {
        Some(v) if !v.is_empty() => v,
        _ => {
            eprintln!(
                "nmbrs report figure: argument must be a positive integer, range, or list (got '{n_arg}')\n  \
                 accepted forms: `5`, `2-4`, `2..4`, `2..=4`, `1,3,5`, `1,3-5,7`"
            );
            crate::report_sessions::exit(2);
        }
    };
    render_by_indices(
        items,
        filter,
        &indices,
        passthrough,
        workload_arg,
        output_root,
        session_db,
        reference,
        strict,
    )
}

// Selector + render context threaded explicitly; the sibling
// `render_by_*` helpers share this shape.
#[allow(clippy::too_many_arguments)]
fn render_by_indices(
    items: &[ResolvedItem],
    filter: KindFilter,
    indices: &[usize],
    passthrough: &[String],
    workload_arg: Option<&str>,
    output_root: &Path,
    session_db: Option<&Path>,
    reference: &[nmbrs_workload::report::ReferenceSeries],
    strict: bool,
) -> Vec<String> {
    let mut failures: Vec<String> = Vec::new();
    // Walk in given order so the user sees output in the
    // order they requested (`5,3,1` renders 5 then 3 then 1).
    for &n in indices {
        let Some(item) = items.get(n.saturating_sub(1)) else {
            eprintln!("nmbrs report: figure {n} out of range (1..{})", items.len());
            crate::report_sessions::exit(2);
        };
        if !filter.matches(item.kind) {
            eprintln!(
                "nmbrs report: figure {n} is a {} but the kind filter requires {:?}",
                item.kind.as_str(),
                filter,
            );
            crate::report_sessions::exit(2);
        }
        if let Err(e) = nmbrs_runtime::report_manifest::Recording::item(&item.name, || {
            render_one(
                n,
                item,
                passthrough,
                workload_arg,
                output_root,
                session_db,
                reference,
            )
        }) {
            classify_render_error(e, strict, &mut failures);
        }
    }
    failures
}

/// Parse a figure-number selector into a list of 1-based
/// indices. Accepted forms (mix-and-match):
///
/// - `5` — single index
/// - `2-4` — inclusive range (hyphen)
/// - `2..4` — inclusive range (Rust-style; both `..` and `..=`
///   are inclusive in this CLI surface — the human-typing
///   convention overrides the Rust half-open convention here)
/// - `1,3,5` — explicit list
/// - `1,3-5,7` — list with embedded ranges
///
/// Returns `None` if any token isn't numeric / range-shaped.
/// Out-of-order ranges (`5-2`) error rather than treating as
/// reversed iteration. Empty input → `None`.
fn parse_figure_selector(s: &str) -> Option<Vec<usize>> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let mut out: Vec<usize> = Vec::new();
    for token in s.split(',') {
        let token = token.trim();
        if token.is_empty() {
            return None;
        }
        // Try Rust-style range first so `2..4` doesn't get
        // hyphen-split. `..=` is the inclusive form; for this
        // CLI we treat `..` as inclusive too — humans typing
        // `2..4` usually mean "2 through 4."
        let (lo, hi) = if let Some((l, r)) = token.split_once("..=") {
            (l.trim(), Some(r.trim()))
        } else if let Some((l, r)) = token.split_once("..") {
            (l.trim(), Some(r.trim()))
        } else if let Some((l, r)) = token.split_once('-') {
            // `-` ambiguity: the empty-LHS case (`-5`) would be
            // a negative literal — figure indices are positive,
            // so reject it.
            if l.is_empty() {
                return None;
            }
            (l.trim(), Some(r.trim()))
        } else {
            (token, None)
        };
        let lo: usize = lo.parse().ok()?;
        if lo == 0 {
            return None;
        }
        match hi {
            Some(h) => {
                let hi: usize = h.parse().ok()?;
                if hi < lo {
                    return None;
                }
                for i in lo..=hi {
                    out.push(i);
                }
            }
            None => out.push(lo),
        }
    }
    Some(out)
}

// Selector + render context threaded explicitly; the sibling
// `render_by_*` helpers share this shape.
#[allow(clippy::too_many_arguments)]
fn render_by_glob(
    items: &[ResolvedItem],
    filter: KindFilter,
    glob: &str,
    passthrough: &[String],
    workload_arg: Option<&str>,
    output_root: &Path,
    session_db: Option<&Path>,
    reference: &[nmbrs_workload::report::ReferenceSeries],
    strict: bool,
) -> Vec<String> {
    // Build (figure_num, item) pairs for figures that pass the
    // kind filter and the glob. Counter advances over every
    // figure in declaration order so the numbers stay stable.
    let mut fig_num: usize = 0;
    let mut matches: Vec<(usize, &ResolvedItem)> = Vec::new();
    for item in items.iter() {
        if item.kind.is_figure() {
            fig_num += 1;
        }
        if !filter.matches(item.kind) {
            continue;
        }
        // A row of stats is selected by the name of any stat in it.
        let named = glob_matches(glob, &item.name)
            || (item.kind == nmbrs_workload::report::Kind::Stat
                && crate::report_stat::members(item)
                    .iter()
                    .any(|stat| glob_matches(glob, stat)));
        if !named {
            continue;
        }
        matches.push((fig_num, item));
    }
    if matches.is_empty() {
        eprintln!("nmbrs report: no items match '{glob}'");
        crate::report_sessions::exit(2);
    }
    let mut failures: Vec<String> = Vec::new();
    for (n, item) in matches {
        if let Err(e) = nmbrs_runtime::report_manifest::Recording::item(&item.name, || {
            render_one(
                n,
                item,
                passthrough,
                workload_arg,
                output_root,
                session_db,
                reference,
            )
        }) {
            classify_render_error(e, strict, &mut failures);
        }
    }
    failures
}

/// Render a single resolved item. Returns `Err(message)`
/// when a plot fails to render — the caller is responsible
/// for surfacing the failure and exiting nonzero. Plot
/// failures must not be silently dropped: a missing figure
/// is a real defect in the workload or its data, not a
/// recoverable condition (see "Never Ignore Silently"
/// guidance). Tables route through `summary_command`,
/// which currently exits the process on its own errors —
/// when that gets refactored to return Result, table
/// failures should funnel through the same path as plots.
#[allow(clippy::too_many_arguments)]
fn render_one(
    n: usize,
    item: &ResolvedItem,
    passthrough: &[String],
    workload_arg: Option<&str>,
    output_root: &Path,
    session_db: Option<&Path>,
    reference: &[nmbrs_workload::report::ReferenceSeries],
) -> Result<(), String> {
    use nmbrs_workload::report::Kind;
    // File items are scope directives — they don't render
    // anything themselves; their children do (during normal
    // iteration through the items list).
    if matches!(item.kind, Kind::File) {
        return Ok(());
    }
    if let Some(error) = &item.error {
        return Err(error.clone());
    }
    if matches!(item.kind, Kind::Text) {
        render_text(item, routed(item, passthrough)?.as_deref(), output_root);
        return Ok(());
    }
    // An item that is split is rendered once for each tuple of its
    // split labels (SRD-113). Each rendering is the item restricted to
    // its tuple, and renders as an item does: its own section, its own
    // files, the item's figure number.
    if !item.split_by.is_empty() {
        let db = session_db
            .map(Path::to_path_buf)
            .unwrap_or_else(nmbrs_runtime::session::latest_metrics_db);
        let renderings = crate::report_views::renderings(item, &db, reference)
            .map_err(|e| format!("{} '{}': {e}", item.kind.as_str(), item.name))?;
        let mut rendered = 0usize;
        let mut empty: Vec<(String, String)> = Vec::new();
        let mut failed: Vec<String> = Vec::new();
        for one in &renderings {
            let result = render_one(
                n,
                one,
                passthrough,
                workload_arg,
                output_root,
                session_db,
                reference,
            );
            match result {
                Ok(()) => rendered += 1,
                Err(e) if crate::plot_metrics::is_no_data_error(&e) => {
                    empty.push((crate::report_views::tuple_text(&one.split), e))
                }
                Err(e) => failed.push(format!(
                    "{}: {e}",
                    crate::report_views::tuple_text(&one.split)
                )),
            }
        }
        // A rendering that failed is the item's failure. Renderings
        // with no data are no data for the item when none rendered;
        // beside ones that did, each is said and the item stands.
        if !failed.is_empty() {
            return Err(failed.join("; "));
        }
        if rendered == 0 {
            return match empty.into_iter().next() {
                Some((_, first)) => Err(first),
                None => Ok(()),
            };
        }
        for (tuple, why) in &empty {
            eprintln!(
                "WARNING: {} '{}' has no data for {tuple}: {}",
                item.kind.as_str(),
                item.name,
                crate::plot_metrics::strip_no_data_prefix(why)
            );
        }
        return Ok(());
    }
    let scope = item.scope();
    let db = session_db
        .map(Path::to_path_buf)
        .unwrap_or_else(nmbrs_runtime::session::latest_metrics_db);
    crate::report_views::note_outside(item, &db, reference);
    // A row of stats is drawn here: it has no file and no figure
    // number, and nothing of a table's command line applies to it.
    if matches!(item.kind, Kind::Stat) {
        let to = routed(item, passthrough)?.unwrap_or_else(|| {
            vec![
                nmbrs_workload::report::Destination::SessionDir,
                nmbrs_workload::report::Destination::Stdout,
            ]
        });
        return crate::report_stat::render(item, &to, output_root, &db, reference);
    }
    let mut base: Vec<String> = Vec::new();
    if let Some(w) = workload_arg {
        base.push(w.to_string());
    }
    // Re-inject the resolved session db as an explicit `--db`
    // so the downstream renderer (which sees only `base` plus
    // `passthrough`, neither containing the original `--session`
    // since `extract_workload` peeled it off) reads from the
    // user-named session and not from `logs/latest`.
    //
    // Skipped when the operator already supplied a `--db`, the same guard
    // `forward_renderer_flags` uses. Injecting a second one made the renderer
    // see TWO dbs, which it reads as two sessions (`sessions_view`) — so
    // `--session=<dir> --db <same dir>/metrics.db` read one session twice.
    let passthrough_has_db = passthrough
        .iter()
        .any(|a| a == "--db" || a.starts_with("--db="));
    if let (Some(db), false) = (session_db, passthrough_has_db) {
        base.push("--db".into());
        base.push(db.to_string_lossy().into_owned());
    }
    // A table is named to its renderer. A plot is not: a name sends
    // the plot renderer to look the plot up again, and the item in
    // hand is already the one to draw.
    if matches!(item.kind, Kind::Table) {
        base.push(format!("--name={}", item.name_in_files()));
    }
    base.push("--figure-num".into());
    base.push(n.to_string());
    if item.headings == nmbrs_workload::report::Headings::Plain {
        base.push("--headings".into());
        base.push("plain".into());
    }
    // SRD-46 output routing. Forwarded only when the entry point
    // resolved a set (the automatic end-of-run path does; the
    // explicit command leaves it unset so the renderer default
    // applies). Skipped when the operator already passed `--to`,
    // the same guard `--db` uses, so an explicit override is
    // never shadowed by a second flag.
    let passthrough_has_to = passthrough
        .iter()
        .any(|a| a == "--to" || a.starts_with("--to="));
    if let (Some(dests), false) = (item.destinations.as_deref(), passthrough_has_to) {
        base.push("--to".into());
        base.push(
            dests
                .iter()
                .map(|d| d.as_str())
                .collect::<Vec<_>>()
                .join(","),
        );
    }
    if let Some(l) = item.label.as_deref() {
        base.push("--label".into());
        base.push(l.to_string());
    }
    // Every figure upserts its section into a target markdown — the
    // declared `file` target, or the default `summary.md` the listing
    // footer advertises. (Previously only declared targets got the
    // `--report` upsert, so synthesized tables landed ONLY in their
    // standalone sidecars and summary.md held just the text sections.)
    let report_target = item.target_file.as_deref().unwrap_or("summary.md");
    base.push("--report".into());
    base.push(
        output_root
            .join(report_target)
            .to_string_lossy()
            .into_owned(),
    );
    // Plot-only style flags — appended only when forwarding to
    // the plot renderer. The summary (table) renderer doesn't
    // know `--palette` / `--line` / etc. and would mis-capture
    // their values as a positional spec.
    if matches!(item.kind, Kind::Plot) {
        if let Some(p) = item.palette.as_deref() {
            base.push("--palette".into());
            base.push(p.to_string());
        }
        if let Some(l) = item.line.as_deref() {
            base.push("--line".into());
            base.push(l.to_string());
        }
        if let Some(w) = item.width {
            base.push("--line-width".into());
            base.push(w.to_string());
        }
        if let Some(m) = item.marker.as_deref() {
            base.push("--marker".into());
            base.push(m.to_string());
        }
        if let Some(s) = item.marker_size {
            base.push("--marker-size".into());
            base.push(s.to_string());
        }
        if let Some(c) = item.color.as_deref() {
            base.push("--color".into());
            base.push(c.to_string());
        }
        if let Some(w) = item.figure_width {
            base.push("--width".into());
            base.push(w.to_string());
        }
        if let Some(h) = item.figure_height {
            base.push("--height".into());
            base.push(h.to_string());
        }
        // Per-series style overrides. One `--style` flag per
        // override, repeated. Value form is the brace-free
        // directive list `key=value:k=v k=v` so the renderer
        // can parse it back identically to how the YAML body
        // / CLI surface emit them.
        for so in &item.series_overrides {
            base.push("--style".into());
            let mut s = format!("{}={}:", so.key, so.value);
            let mut first = true;
            for line in so.style.scalar_directive_lines() {
                if !first {
                    s.push(' ');
                }
                first = false;
                s.push_str(&line);
            }
            base.push(s);
        }
    }
    base.extend(passthrough.iter().cloned());
    match item.kind {
        Kind::Plot => {
            // Use the result-returning variant so a no-rows
            // failure on one plot doesn't abort the rest of a
            // `report all` batch — but we surface the failure
            // to the caller so the overall report exits nonzero
            // when any figure failed. Silent skip would let a
            // broken workload masquerade as a successful run.
            //
            // Preserve the `[no-data]` sentinel from
            // `plot_metrics` through the wrap so the upstream
            // collector can downgrade it to a warning under
            // non-strict mode (incremental / auto-render
            // legitimately produces empty results before data
            // accumulates).
            // The plot's own body, first, where the renderer reads a
            // spec; the workload it came from is not named, since
            // nothing more is read from it. Its image is written
            // under `output_root` beside the markdown that shows it,
            // as a table's file is.
            let mut argv: Vec<String> = vec![item.body.clone()];
            argv.extend(base.into_iter().filter(|a| !a.starts_with("workload=")));
            let names_output = passthrough
                .iter()
                .any(|a| a == "--output" || a.starts_with("--output="));
            if !names_output {
                argv.push("--output".into());
                argv.push(
                    output_root
                        .join(item.image_file())
                        .to_string_lossy()
                        .into_owned(),
                );
            }
            let plot_result =
                crate::plot_metrics::plot_item(&argv, reference, &scope).map_err(|e| {
                    if crate::plot_metrics::is_no_data_error(&e) {
                        format!(
                            "{}plot '{}' has no data: {}",
                            crate::plot_metrics::PLOT_NO_DATA_PREFIX,
                            item.name,
                            crate::plot_metrics::strip_no_data_prefix(&e),
                        )
                    } else {
                        format!("plot '{}' failed: {e}", item.name)
                    }
                });

            // SRD-46 plot-only `with-table: true` companion.
            // Render the table view immediately after the
            // plot so the markdown carries both views in the
            // same section flow. The companion uses the same
            // body as the plot; the summary renderer reads
            // off `y / y1 / y2 / y3 / y4 / x-ticks` queries
            // and tabulates them. Failures here are
            // *secondary* — the plot's already rendered (or
            // already failed); the companion's outcome is
            // logged but doesn't replace the plot's
            // success/failure return.
            if plot_result.is_ok() {
                // A companion table goes where its plot goes.
                let to = routed(item, passthrough)?;
                let to = to.as_deref();
                if item.with_table
                    && let Err(e) =
                        render_companion_table(n, item, output_root, session_db, &[], to)
                {
                    eprintln!(
                        "WARNING: companion table for plot '{}' failed: {e}",
                        item.name,
                    );
                }
                if !item.with_tables.is_empty() {
                    match discover_faceted_tuples(item, session_db) {
                        Ok(tuples) if tuples.is_empty() => {
                            eprintln!(
                                "WARNING: with-tables for plot '{}' found no \
                                 distinct value tuples for labels {:?}",
                                item.name, item.with_tables,
                            );
                        }
                        Ok(tuples) => {
                            for tuple in tuples {
                                let pairs: Vec<(String, String)> = item
                                    .with_tables
                                    .iter()
                                    .cloned()
                                    .zip(tuple.iter().cloned())
                                    .collect();
                                if let Err(e) = render_companion_table(
                                    n,
                                    item,
                                    output_root,
                                    session_db,
                                    &pairs,
                                    to,
                                ) {
                                    eprintln!(
                                        "WARNING: faceted companion table for \
                                         plot '{}' ({pairs:?}) failed: {e}",
                                        item.name,
                                    );
                                }
                            }
                        }
                        Err(e) => {
                            eprintln!(
                                "WARNING: with-tables for plot '{}' could not \
                                 discover label tuples: {e}",
                                item.name,
                            );
                        }
                    }
                }
            }
            plot_result
        }
        Kind::Table => {
            // Standalone table naming convention:
            // `<item.name>_table.md`. Bypasses summary's
            // default `<name>_summary.<format>` suffix by
            // passing an explicit `--output`. Anchored at
            // `output_root` — the directory the preamble
            // advertises and the closing inventory diffs —
            // which is `<session>/report/` for synthesized
            // reports and the session root otherwise.
            // (Previously anchored at the db's directory,
            // which scattered sidecars outside the declared
            // output dir whenever the two differed.)
            let mut argv = base;
            let out = output_root.join(item.table_file());
            argv.push("--output".into());
            argv.push(out.to_string_lossy().into_owned());
            // Pass the item's own spec body, the way `plot_body_specs` does for
            // plots. Sending only `--name=` made the renderer look the name up
            // among the db's `summary.*` rows — which a `report:`-block item
            // does not have — so the render failed whenever the item list came
            // from anywhere but a `workload=` token. Carrying the body makes
            // the render depend on the resolved item alone, so a live session
            // and a finished one behave the same.
            if !item.body.trim().is_empty() {
                argv.push(item.body.clone());
            }
            // Report tables render whatever the session recorded:
            // a table whose phases didn't run has no rows, and
            // that must not abort the remaining items.
            argv.push("--empty-ok".into());
            match crate::summary::summary_tables(&argv, Some(&scope)).as_slice() {
                [] => Ok(()),
                failures => Err(failures.join("; ")),
            }
        }
        Kind::Stat | Kind::Text | Kind::File | Kind::Details => unreachable!(),
    }
}

/// Where an item is delivered, as its renderer is told: what `--to`
/// on the command line says, and otherwise what the entry point
/// resolved for the item. `None` is neither, and the renderer's own
/// default applies.
fn routed(
    item: &ResolvedItem,
    passthrough: &[String],
) -> Result<Option<Vec<nmbrs_workload::report::Destination>>, String> {
    let mut words = passthrough.iter();
    while let Some(word) = words.next() {
        let given = match word.strip_prefix("--to=") {
            Some(list) => Some(list),
            None if word == "--to" => Some(
                words
                    .next()
                    .map(String::as_str)
                    .ok_or("`--to` is followed by a destination")?,
            ),
            None => None,
        };
        if let Some(list) = given {
            return nmbrs_workload::report::Destination::parse_list(list).map(Some);
        }
    }
    Ok(item.destinations.clone())
}

/// Render a companion table for a plot whose body declared
/// `with-table: true`. Reuses the plot's body (each `y` /
/// `y1` / `y2` / `y3` / `y4` line becomes one table column;
/// `x` / `x-ticks` provide the row key). The table writes
/// into the same target markdown file as the plot,
/// immediately after the plot's section, with an anchor
/// derived from the plot's name plus a `_table` suffix so
/// users can link to either view independently.
///
/// Implemented as a thin facade over the existing summary
/// renderer: we synthesise a table-shaped argv from the
/// plot's `y*` queries, call `summary_command`, and let it
/// do the markdown emission via the same path tables use
/// today.
///
/// `to` is where the plot is routed, and the table goes there with
/// it: the page, the HTML document, a console. `None` is a plot that
/// was routed nowhere in particular, and the table renderer's own
/// default applies.
fn render_companion_table(
    plot_figure_num: usize,
    item: &ResolvedItem,
    output_root: &Path,
    session_db: Option<&Path>,
    facet: &[(String, String)],
    to: Option<&[nmbrs_workload::report::Destination]>,
) -> Result<(), String> {
    let columns = extract_y_queries(&item.body);
    if columns.is_empty() {
        return Err("no y/y1/y2/y3/y4 query lines in plot body".into());
    }
    // When faceting, inject the (label=value) constraints
    // into every column expression so each table sees only
    // rows that match this facet. Removes the facet labels
    // from group_by since they're now constant per table.
    let columns: Vec<(String, String)> = if facet.is_empty() {
        columns
    } else {
        columns
            .into_iter()
            .map(|(name, q)| (name, inject_label_matchers(&q, facet)))
            .collect()
    };
    // Group-by: union of every discriminator the plot
    // actually breaks series on. Otherwise the table
    // collapses dimensions the plot keeps separate (e.g.
    // averaging `optimize_for` away when each plot line
    // shows a distinct value). Sources, in order:
    //   1. The `x:` value when it's a bare label name —
    //      the per-row identity in the plot.
    //   2. Every `by (k1, k2, …)` clause across x-ticks
    //      and every y* query.
    let mut group_by: Vec<String> = Vec::new();
    let push_unique = |k: String, gb: &mut Vec<String>| {
        if !k.is_empty() && !gb.iter().any(|e| e == &k) {
            gb.push(k);
        }
    };
    if let Some(x) = extract_x_query(&item.body) {
        let x_trim = x.trim();
        // Bare label form: identifier with no whitespace / parens.
        if !x_trim.is_empty()
            && !x_trim.contains(|c: char| c.is_whitespace() || c == '(' || c == '{')
        {
            push_unique(x_trim.to_string(), &mut group_by);
        } else {
            for k in extract_label_keys(&x) {
                push_unique(k, &mut group_by);
            }
        }
    }
    if let Some(xt) = extract_xticks_query(&item.body) {
        for k in extract_label_keys(&xt) {
            push_unique(k, &mut group_by);
        }
    }
    for (_col, q) in &columns {
        for k in extract_label_keys(q) {
            push_unique(k, &mut group_by);
        }
    }
    // Faceting fixes those labels to constant values for
    // this table; pulling them out of group_by avoids
    // single-value columns that just repeat the facet.
    if !facet.is_empty() {
        let facet_keys: std::collections::HashSet<&str> =
            facet.iter().map(|(k, _)| k.as_str()).collect();
        group_by.retain(|k| !facet_keys.contains(k.as_str()));
    }
    // The plot's views key its companion as they key its series
    // (SRD-113): their labels are the first rows' keys. The labels of
    // the tuple a split rendering is restricted to are one value
    // throughout, and key nothing.
    let scope = item.scope();
    let mut group_by = crate::report_views::ahead_of(&scope.by, &group_by);
    group_by.retain(|k| !scope.only.iter().any(|(label, _)| label == k));

    // Encode columns + group_by into a summary spec string
    // (`query <col>: <expr>` / `group_by: <keys>`). The summary
    // parser already consumes this form natively (SRD-46 v2),
    // so the companion-table feature reuses one DSL instead of
    // a parallel flag surface.
    let mut spec = String::new();
    if !group_by.is_empty() {
        spec.push_str(&format!("group_by: {}\n", group_by.join(",")));
    }
    for (col_name, query) in columns {
        spec.push_str(&format!("query {col_name}: {query}\n"));
    }

    let plot_label = item
        .label
        .clone()
        .unwrap_or_else(|| nmbrs_workload::report::heading::prettify_name(&item.name));
    // Facet suffix folded into both the markdown section
    // name (so each table gets its own anchor / file slot)
    // and the heading label (so the operator can see which
    // slice they're looking at).
    // Companion-table naming convention:
    //   non-faceted: `<plot>_table.md`
    //   faceted:     `<plot>__<key>_<value>[__<key2>_<value2>...].md`
    // (matches the user-facing rule in
    //  docs/SRD/46_reports.md / per workload guidance.)
    let (basename, name_arg) = if facet.is_empty() {
        let stem = format!("{}_table", item.stem_or_name());
        (stem.clone(), stem)
    } else {
        let mut s = item.stem_or_name();
        for (k, v) in facet {
            s.push_str("__");
            s.push_str(&sanitize_for_anchor(k));
            s.push('_');
            s.push_str(&sanitize_for_anchor(v));
        }
        (s.clone(), s)
    };
    let facet_suffix_label = if facet.is_empty() {
        String::new()
    } else {
        let parts: Vec<String> = facet.iter().map(|(k, v)| format!("{k}={v}")).collect();
        format!(" [{}]", parts.join(", "))
    };
    let mut argv: Vec<String> = vec![
        format!("--name={name_arg}"),
        "--figure-num".into(),
        plot_figure_num.to_string(),
        "--label".into(),
        format!("{plot_label} (data){facet_suffix_label}"),
    ];
    if let Some(target) = item.target_file.as_deref() {
        argv.push("--report".into());
        argv.push(output_root.join(target).to_string_lossy().into_owned());
    }
    if let Some(db) = session_db {
        argv.push("--db".into());
        argv.push(db.to_string_lossy().into_owned());
    }
    // Explicit output path — overrides summary's default
    // `<basename>_summary.md` so the on-disk file matches
    // the prescribed name. Anchored at `output_root`, as the plot it
    // accompanies and every table are.
    let out = output_root.join(format!("{basename}.md"));
    argv.push("--output".into());
    argv.push(out.to_string_lossy().into_owned());
    argv.push(spec);
    argv.push("--empty-ok".into());
    // Routed as the plot is. With nothing said the table renderer's
    // own default applies, as it does for a table of the report.
    if let Some(to) = to {
        argv.push("--to".into());
        argv.push(to.iter().map(|d| d.as_str()).collect::<Vec<_>>().join(","));
    }
    match crate::summary::summary_tables(&argv, Some(&scope)).as_slice() {
        [] => Ok(()),
        failures => Err(failures.join("; ")),
    }
}

/// Inject `key="value"` matchers into the first metric
/// selector in a metricsql expression. Used to scope each
/// faceted companion table to a single (label=value) tuple
/// without re-implementing metricsql parsing.
///
/// Targets the first `{ … }` block. Inserts before the
/// closing brace (or replaces an empty `{}` with the
/// matchers). When no `{ … }` exists, wraps the bare
/// metric name with one.
fn inject_label_matchers(expr: &str, pairs: &[(String, String)]) -> String {
    if pairs.is_empty() {
        return expr.to_string();
    }
    let inj: String = pairs
        .iter()
        .map(|(k, v)| format!("{k}=\"{v}\""))
        .collect::<Vec<_>>()
        .join(",");
    if let Some(open) = expr.find('{') {
        // Find the matching close at depth 0 in label space.
        let after_open = &expr[open + 1..];
        if let Some(close_rel) = after_open.find('}') {
            let close = open + 1 + close_rel;
            let inner = expr[open + 1..close].trim();
            let mut out = String::with_capacity(expr.len() + inj.len() + 2);
            out.push_str(&expr[..open + 1]);
            if !inner.is_empty() {
                out.push_str(inner);
                out.push(',');
            }
            out.push_str(&inj);
            out.push_str(&expr[close..]);
            return out;
        }
    }
    // No selector — bolt one on at the end of the bare
    // metric name. Heuristic: drop a `{inj}` right after the
    // first identifier we can find.
    let mut chars = expr.chars().enumerate().peekable();
    let mut ident_end: Option<usize> = None;
    while let Some(&(i, c)) = chars.peek() {
        if c.is_alphanumeric() || c == '_' || c == ':' {
            chars.next();
            ident_end = Some(i + c.len_utf8());
        } else if ident_end.is_some() {
            break;
        } else {
            chars.next();
        }
    }
    match ident_end {
        Some(end) => format!("{}{{{inj}}}{}", &expr[..end], &expr[end..]),
        None => expr.to_string(),
    }
}

/// Reduce a label value to a token usable in an anchor /
/// filename suffix: keep alphanumerics + `_`, replace
/// everything else with `_`.
fn sanitize_for_anchor(v: &str) -> String {
    v.chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Discover the distinct value tuples for the given label
/// keys by running the plot's first metricsql query against
/// the session db and gathering each result series's labels.
/// Returns one `Vec<String>` per distinct tuple, with the
/// values in the same order as `item.with_tables`.
fn discover_faceted_tuples(
    item: &ResolvedItem,
    session_db: Option<&Path>,
) -> Result<Vec<Vec<String>>, String> {
    use std::collections::BTreeSet;
    let db_path = match session_db {
        Some(p) => p.to_path_buf(),
        None => nmbrs_runtime::session::latest_metrics_db(),
    };
    if !db_path.exists() {
        return Err(format!("session db '{}' missing", db_path.display()));
    }
    let columns = extract_y_queries(&item.body);
    let first = columns
        .first()
        .ok_or_else(|| "plot has no y queries — nothing to facet over".to_string())?;
    let expr = &first.1;

    use nmbrs_metrics::queryapi::sqlite::SqliteDataSource;
    use nmbrs_metricsql::eval::{EvalContext, evaluate};
    let ds = SqliteDataSource::open(&db_path)
        .map_err(|e| format!("open metricsql sqlite adapter: {e}"))?;
    let conn = crate::report_inputs::open_read_only(&db_path)?;
    let (min_ts, max_ts): (i64, i64) = conn.query_row(
        "SELECT COALESCE(MIN(timestamp_ms), 0), COALESCE(MAX(timestamp_ms), 0) FROM sample_value",
        [], |row| Ok((row.get(0)?, row.get(1)?)),
    ).map_err(|e| format!("read time bounds: {e}"))?;
    if max_ts == 0 {
        return Ok(Vec::new());
    }
    let ctx = EvalContext {
        data: &ds,
        start_ms: min_ts,
        end_ms: max_ts,
        step_ms: 60_000,
        lookback_ms: Some(300_000),
        query_start_ms: Some(min_ts),
        query_end_ms: Some(max_ts),
    };
    let parsed = nmbrs_metricsql::parse(expr).map_err(|e| format!("parse '{expr}': {e}"))?;
    // SRD-77 — facet discovery coalesces across executions
    // (per-instance-latest, the DataSource default), so a refined
    // session's companion tables break down by every facet, not just
    // the newest execution's.
    let series = evaluate(&ctx, &parsed).map_err(|e| format!("evaluate '{expr}': {e}"))?;
    let mut seen: BTreeSet<Vec<String>> = BTreeSet::new();
    for s in series {
        let tuple: Vec<String> = item
            .with_tables
            .iter()
            .map(|k| {
                s.labels
                    .iter()
                    .find(|(lk, _)| lk == k)
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default()
            })
            .collect();
        if tuple.iter().all(|v| !v.is_empty()) {
            seen.insert(tuple);
        }
    }
    Ok(seen.into_iter().collect())
}

/// Every y query of a plot's body, as `(column_name, query)` pairs
/// for the plot's companion table. The plot's own parser reads the
/// body, so the table has the queries the plot draws, in the order
/// `y-legends` names them, each headed by its legend, or by its axis
/// (`y1`, `y2`, …) when it has none.
///
/// `[placeholder]` tokens (e.g. `[optimize_for]`) are
/// stripped — the table already breaks down by those labels
/// in their own columns, so leaving the placeholder text
/// would make headers noisier than they need to be.
///
/// A body the plot's parser refuses has no queries here: the plot
/// itself has already failed with the parser's message.
fn extract_y_queries(body: &str) -> Vec<(String, String)> {
    crate::plot_metrics::y_queries_of(body)
        .unwrap_or_default()
        .into_iter()
        .map(|(heading, query)| (strip_legend_placeholders(&heading), query))
        .collect()
}

/// Drop `[placeholder]` tokens from a legend template — the
/// companion table breaks down by those labels in their own
/// columns, so the placeholder text in the header would just
/// duplicate that information.
fn strip_legend_placeholders(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth: i32 = 0;
    for c in s.chars() {
        match c {
            '[' => depth += 1,
            ']' => {
                if depth > 0 {
                    depth -= 1;
                }
            }
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    // Collapse the residual whitespace / dangling separators
    // left by the placeholder removal.
    let cleaned = out
        .replace('_', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("_");
    if cleaned.is_empty() {
        "value".to_string()
    } else {
        cleaned
    }
}

/// Pull the `x: <query>` line if present.
fn extract_x_query(body: &str) -> Option<String> {
    for line in body.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("x:") {
            return Some(rest.trim().to_string());
        }
    }
    None
}

/// Pull the `x-ticks: <query>` line if present.
fn extract_xticks_query(body: &str) -> Option<String> {
    for line in body.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("x-ticks:") {
            return Some(rest.trim().to_string());
        }
    }
    None
}

/// Pull the label keys out of a `... by (k1, k2, k3)` clause
/// in a metricsql query. Used to seed the companion
/// table's group_by so each row corresponds to one (k1,
/// k2, k3) tuple of the plot's series discriminators.
fn extract_label_keys(query: &str) -> Vec<String> {
    let lower = query.to_ascii_lowercase();
    let by_idx = lower.rfind(" by ");
    let by_idx = match by_idx {
        Some(i) => i,
        None => return Vec::new(),
    };
    let after = &query[by_idx + 4..];
    let after = after.trim();
    let inner = after
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(after);
    inner
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Render a text item by writing its body verbatim into the
/// target markdown file (or `summary.md` when no `target_file`
/// is set), and as HTML into that file's document when the item is
/// routed there. The heading uses the label, falling back to a
/// prettified canonical name. No figure number — text isn't a
/// figure (SRD-46).
fn render_text(
    item: &ResolvedItem,
    to: Option<&[nmbrs_workload::report::Destination]>,
    output_root: &Path,
) {
    use nmbrs_workload::report::Destination;
    let target = item.target_file.as_deref().unwrap_or("summary.md");
    let path = output_root.join(target);
    let label = item
        .label
        .clone()
        .unwrap_or_else(|| nmbrs_workload::report::heading::prettify_name(&item.name));
    let heading_display = crate::report::section_heading(item.headings, &label, "text", None);
    // With nothing said, a text is in the page. With its routing
    // said, it is where the routing says: the page, the document, or
    // nowhere. Prose has no console form, and a routing that names
    // only a console says so.
    let (to_page, to_document) = match to {
        None => (true, false),
        Some(to) => (
            to.contains(&Destination::SessionDir),
            to.contains(&Destination::Html),
        ),
    };
    if let Some(to) = to
        && !to_page
        && !to_document
        && !to.contains(&Destination::None)
    {
        eprintln!(
            "text: '{}' has no console form; `to: {}` renders nothing",
            item.name,
            to.iter().map(|d| d.as_str()).collect::<Vec<_>>().join(", ")
        );
    }
    if to_document {
        crate::report_html::section(
            &path,
            &item.name,
            &heading_display,
            format!(
                "<div class=\"scroll\">{}</div>",
                crate::report_html::prose(&item.body)
            ),
        );
    }
    if !to_page {
        return;
    }
    if let Err(e) = crate::report::write_named_section(
        &path,
        &item.name,
        &heading_display,
        &item.body,
        crate::report::WriteMode::Update,
    ) {
        eprintln!(
            "warning: failed to write text section to '{}': {e}",
            path.display()
        );
    }
}

/// Tiny glob matcher: supports `*` (any), `?` (any one char).
/// `[abc]` brackets and brace expansion are out of scope —
/// add only when an example workload needs them.
fn glob_matches(glob: &str, name: &str) -> bool {
    fn rec(g: &[u8], n: &[u8]) -> bool {
        match (g.first(), n.first()) {
            (None, None) => true,
            (Some(b'*'), _) => {
                if rec(&g[1..], n) {
                    return true;
                }
                if !n.is_empty() && rec(g, &n[1..]) {
                    return true;
                }
                false
            }
            (Some(b'?'), Some(_)) => rec(&g[1..], &n[1..]),
            (Some(gc), Some(nc)) if gc == nc => rec(&g[1..], &n[1..]),
            _ => false,
        }
    }
    rec(glob.as_bytes(), name.as_bytes())
}

// ── cli_spec entry ─────────────────────────────────────────

/// Build a child Command for one report subcommand. Every
/// child is `raw_args=true` because its parser is owned by
/// `report_command` (vocab-driven for plot/table/etc.,
/// hand-rolled for list/all/show/figure/rename/scratch).
/// Handler reconstructs `[subname, ...raw]` and forwards to
/// the dispatcher so the legacy parser sees its expected
/// shape.
fn report_subleaf(subname: &'static str, help: &'static str) -> crate::cli_spec::Command {
    use crate::cli_spec::{Category, Command, Handler, Level, ParsedCommand};
    // One-off handlers per subname — fn pointers can't capture
    // so we route through a shared dispatch table by name.
    fn h(subname: &'static str) -> fn(ParsedCommand) -> Result<(), String> {
        match subname {
            "plot" => |p| {
                dispatch(p, "plot");
                Ok(())
            },
            "table" => |p| {
                dispatch(p, "table");
                Ok(())
            },
            "text" => |p| {
                dispatch(p, "text");
                Ok(())
            },
            "file" => |p| {
                dispatch(p, "file");
                Ok(())
            },
            "details" => |p| {
                dispatch(p, "details");
                Ok(())
            },
            "list" => |p| {
                dispatch(p, "list");
                Ok(())
            },
            "all" => |p| {
                dispatch(p, "all");
                Ok(())
            },
            "show" => |p| {
                dispatch(p, "show");
                Ok(())
            },
            "figure" => |p| {
                dispatch(p, "figure");
                Ok(())
            },
            "rename" => |p| {
                dispatch(p, "rename");
                Ok(())
            },
            "scratch" => |p| {
                dispatch(p, "scratch");
                Ok(())
            },
            "synth" => |p| {
                dispatch(p, "synth");
                Ok(())
            },
            _ => |_| Err("report: unknown subcommand".to_string()),
        }
    }
    fn dispatch(p: ParsedCommand, subname: &str) {
        let mut argv: Vec<String> = vec![subname.to_string()];
        argv.extend(p.raw.iter().cloned());
        report_command(&argv, KindFilter::Any);
    }
    // Common selection flags for every report subcommand; `show`
    // additionally completes stored item names on `--name`.
    let mut flags = vec![
        crate::cli_spec::Flag {
            long: "--db",
            short: None,
            arity: crate::cli_spec::Arity::Value,
            value: crate::cli_spec::ValueProvider::Path,
            help: "Metrics database path (default: logs/latest/metrics.db).",
            repeatable: false,
        },
        crate::cli_spec::Flag {
            long: "--session",
            short: None,
            arity: crate::cli_spec::Arity::Value,
            value: crate::completion::SESSION_NAME_VALUE,
            help: "Session name or path.",
            repeatable: false,
        },
    ];
    if subname == "show" {
        flags.push(crate::cli_spec::Flag {
            long: "--name",
            short: None,
            arity: crate::cli_spec::Arity::Value,
            value: crate::cli_spec::ValueProvider::Custom(
                crate::completion::report_any_name_provider,
            ),
            help: "Stored report item name.",
            repeatable: false,
        });
    }
    Command {
        name: subname,
        help,
        category: Category::Tools,
        level: Level::Secondary,
        flags,
        kv_params: crate::completion::WORKLOAD_KV,
        dynamic_options: None,
        positionals: Vec::new(),
        subcommands: Vec::new(),
        handler: Some(Handler::Sync(h(subname))),
        raw_args: true,
        completion_override: None,
    }
}

/// `nmbrs report …` — SRD-46/64 report surface. raw_args at
/// each leaf because the existing parser is vocab-driven and
/// richer than the generic walker can express today. The spec
/// declares every subcommand so tab on `nmbrs report <TAB>`
/// surfaces them; handlers reconstruct the legacy argv shape
/// and dispatch.
///
/// **Open gap:** vocab-driven *flag* completion under each
/// kind leaf (e.g. `nmbrs report plot --<TAB>`) is still
/// served by the legacy `kind_subcommand_node()` in
/// `completion.rs` because cli_spec's Flag model doesn't yet
/// import vocab Directives. Future work: a
/// `vocab::Directive → cli_spec::Flag` adapter so the spec
/// becomes the only flag-source.
pub fn spec() -> crate::cli_spec::Command {
    use crate::cli_spec::{Category, Command, Handler, Level, ParsedCommand};
    // Group-level handler covers the "no subcommand matched"
    // path: bare `nmbrs report` (lists figures), `nmbrs report
    // <glob>` (matches items by name), and pass-through for
    // unknown args. `raw_args: true` lets the walker hand
    // every remaining token to this handler verbatim — the
    // legacy `report_command` does the dispatch.
    fn handle(p: ParsedCommand) -> Result<(), String> {
        report_command(&p.raw, KindFilter::Any);
        Ok(())
    }
    Command {
        name: "report",
        help: "Render report items defined in a workload's `report:` block.",
        category: Category::Tools,
        level: Level::Secondary,
        // Declared even though `raw_args` skips the walker's parse:
        // help/completion advertise from here, and the dispatcher's
        // closed-surface check (`crate::completion::known_flags`)
        // derives from this spec — an undeclared flag is invisible
        // to all three.
        flags: vec![
            crate::cli_spec::Flag {
                long: "--synthesized",
                short: None,
                arity: crate::cli_spec::Arity::Bool,
                value: crate::cli_spec::ValueProvider::None,
                help: "Render the SRD-109 synthesized section even when an \
                       explicit `report:` block exists.",
                repeatable: false,
            },
            crate::cli_spec::Flag {
                long: "--rebuild",
                short: None,
                arity: crate::cli_spec::Arity::Bool,
                value: crate::cli_spec::ValueProvider::None,
                help: "Wipe declared target markdown files before rendering.",
                repeatable: false,
            },
            crate::cli_spec::Flag {
                long: "--clean",
                short: None,
                arity: crate::cli_spec::Arity::Bool,
                value: crate::cli_spec::ValueProvider::None,
                help: "After rendering, remove the report files and sections an earlier render \
                       wrote that the report no longer declares.",
                repeatable: false,
            },
        ],
        kv_params: crate::completion::WORKLOAD_KV,
        dynamic_options: None,
        positionals: Vec::new(),
        handler: Some(Handler::Sync(handle)),
        raw_args: true,
        completion_override: None,
        subcommands: vec![
            // Vocab-driven kind subcommands route their
            // *completion* through the legacy kind_subcommand_node
            // helper (which iterates `vocab::ALL_DIRECTIVES` to
            // produce flag completions + per-flag value
            // providers). The cli_spec adapter honors
            // `completion_override` and uses that Node verbatim.
            //
            // Only `plot`, `table` and `stat` are advertised here:
            // the legacy parser only kind-promotes those three
            // (`text`/`file`/`details` exist in the workload
            // YAML grammar but `nmbrs report <kind>` doesn't
            // accept them on the CLI today). Surfacing them
            // would mislead users — the bare-form glob path
            // would error with "no items match".
            kind_subleaf(
                "plot",
                "Render plot items by name (kind-filtered).",
                nmbrs_workload::report::Kind::Plot,
            ),
            kind_subleaf(
                "table",
                "Render table items by name (kind-filtered).",
                nmbrs_workload::report::Kind::Table,
            ),
            kind_subleaf(
                "stat",
                "Render rows of stats, each by the name of any stat in it.",
                nmbrs_workload::report::Kind::Stat,
            ),
            // `list` and bare-form `nmbrs report` produce the
            // same listing — the user's canonical command is
            // `nmbrs report list`, the bare form is the shortcut.
            report_subleaf("list", "List figures defined in the report."),
            report_subleaf("all", "Render every report item."),
            report_subleaf("show", "Render one stored item by name."),
            report_subleaf("figure", "Render by figure number / range."),
            report_subleaf("synth", "Dump the SRD-109 synthesized report: block."),
            rename_subleaf(),
            scratch_subleaf(),
        ],
    }
}

/// Build a kind subcommand (`plot` / `table` / `text` / `file` /
/// `details`) whose completion routes through
/// [`crate::completion::kind_subcommand_node`] for vocab-driven
/// flag + value-provider plumbing.
fn kind_subleaf(
    subname: &'static str,
    help: &'static str,
    kind: nmbrs_workload::report::Kind,
) -> crate::cli_spec::Command {
    use crate::cli_spec::{Category, Command, Handler, Level, ParsedCommand};
    fn handle_plot(p: ParsedCommand) -> Result<(), String> {
        let mut argv: Vec<String> = vec!["plot".into()];
        argv.extend(p.raw.iter().cloned());
        report_command(&argv, KindFilter::Any);
        Ok(())
    }
    fn handle_table(p: ParsedCommand) -> Result<(), String> {
        let mut argv: Vec<String> = vec!["table".into()];
        argv.extend(p.raw.iter().cloned());
        report_command(&argv, KindFilter::Any);
        Ok(())
    }
    fn handle_stat(p: ParsedCommand) -> Result<(), String> {
        let mut argv: Vec<String> = vec!["stat".into()];
        argv.extend(p.raw.iter().cloned());
        report_command(&argv, KindFilter::Any);
        Ok(())
    }
    fn handle_text(p: ParsedCommand) -> Result<(), String> {
        let mut argv: Vec<String> = vec!["text".into()];
        argv.extend(p.raw.iter().cloned());
        report_command(&argv, KindFilter::Any);
        Ok(())
    }
    fn handle_file(p: ParsedCommand) -> Result<(), String> {
        let mut argv: Vec<String> = vec!["file".into()];
        argv.extend(p.raw.iter().cloned());
        report_command(&argv, KindFilter::Any);
        Ok(())
    }
    fn handle_details(p: ParsedCommand) -> Result<(), String> {
        let mut argv: Vec<String> = vec!["details".into()];
        argv.extend(p.raw.iter().cloned());
        report_command(&argv, KindFilter::Any);
        Ok(())
    }
    let handler = match subname {
        "plot" => Handler::Sync(handle_plot),
        "table" => Handler::Sync(handle_table),
        "stat" => Handler::Sync(handle_stat),
        "text" => Handler::Sync(handle_text),
        "file" => Handler::Sync(handle_file),
        "details" => Handler::Sync(handle_details),
        _ => unreachable!(),
    };
    let override_fn: fn() -> veks_completion::Node = match kind {
        nmbrs_workload::report::Kind::Plot => {
            || crate::completion::kind_subcommand_node(nmbrs_workload::report::Kind::Plot)
        }
        nmbrs_workload::report::Kind::Table => {
            || crate::completion::kind_subcommand_node(nmbrs_workload::report::Kind::Table)
        }
        nmbrs_workload::report::Kind::Stat => {
            || crate::completion::kind_subcommand_node(nmbrs_workload::report::Kind::Stat)
        }
        nmbrs_workload::report::Kind::Text => {
            || crate::completion::kind_subcommand_node(nmbrs_workload::report::Kind::Text)
        }
        nmbrs_workload::report::Kind::File => {
            || crate::completion::kind_subcommand_node(nmbrs_workload::report::Kind::File)
        }
        nmbrs_workload::report::Kind::Details => {
            || crate::completion::kind_subcommand_node(nmbrs_workload::report::Kind::Details)
        }
    };
    Command {
        name: subname,
        help,
        category: Category::Tools,
        level: Level::Secondary,
        flags: Vec::new(),
        kv_params: &[],
        dynamic_options: None,
        positionals: Vec::new(),
        subcommands: Vec::new(),
        handler: Some(handler),
        raw_args: true,
        completion_override: Some(override_fn),
    }
}

/// `nmbrs report rename` — typed flag set declared in
/// cli_spec so completion offers `--replace`, `--dry-run`,
/// `workload=`.
fn rename_subleaf() -> crate::cli_spec::Command {
    use crate::cli_spec::{
        Arity, Category, Command, Flag, Handler, Level, ParsedCommand, ValueProvider,
    };
    fn handle(p: ParsedCommand) -> Result<(), String> {
        let mut argv: Vec<String> = vec!["rename".into()];
        argv.extend(p.raw.iter().cloned());
        report_command(&argv, KindFilter::Any);
        Ok(())
    }
    Command {
        name: "rename",
        help: "Rename a workload report item.",
        category: Category::Tools,
        level: Level::Secondary,
        flags: vec![
            Flag {
                long: "--replace",
                short: None,
                arity: Arity::Bool,
                value: ValueProvider::None,
                help: "Overwrite if `<new>` already exists.",
                repeatable: false,
            },
            Flag {
                long: "--dry-run",
                short: None,
                arity: Arity::Bool,
                value: ValueProvider::None,
                help: "Print intended change without writing.",
                repeatable: false,
            },
        ],
        kv_params: crate::completion::WORKLOAD_KV,
        dynamic_options: None,
        positionals: Vec::new(),
        subcommands: Vec::new(),
        handler: Some(Handler::Sync(handle)),
        raw_args: true,
        completion_override: None,
    }
}

/// `nmbrs report scratch` — has its own list/clean/promote
/// children. Modelled as a Command group with raw_args leaves.
fn scratch_subleaf() -> crate::cli_spec::Command {
    use crate::cli_spec::{Category, Command, Handler, Level, ParsedCommand};
    fn h_list(p: ParsedCommand) -> Result<(), String> {
        let mut argv = vec!["scratch".into(), "list".into()];
        argv.extend(p.raw.iter().cloned());
        report_command(&argv, KindFilter::Any);
        Ok(())
    }
    fn h_clean(p: ParsedCommand) -> Result<(), String> {
        let mut argv = vec!["scratch".into(), "clean".into()];
        argv.extend(p.raw.iter().cloned());
        report_command(&argv, KindFilter::Any);
        Ok(())
    }
    fn h_promote(p: ParsedCommand) -> Result<(), String> {
        let mut argv = vec!["scratch".into(), "promote".into()];
        argv.extend(p.raw.iter().cloned());
        report_command(&argv, KindFilter::Any);
        Ok(())
    }
    fn child(
        name: &'static str,
        help: &'static str,
        handler: fn(ParsedCommand) -> Result<(), String>,
    ) -> Command {
        Command {
            name,
            help,
            category: Category::Tools,
            level: Level::Secondary,
            flags: Vec::new(),
            kv_params: &[],
            dynamic_options: None,
            positionals: Vec::new(),
            subcommands: Vec::new(),
            handler: Some(Handler::Sync(handler)),
            raw_args: true,
            completion_override: None,
        }
    }
    Command {
        name: "scratch",
        help: "Inspect / clean / promote scratch renders.",
        category: Category::Tools,
        level: Level::Secondary,
        flags: Vec::new(),
        kv_params: &[],
        dynamic_options: None,
        positionals: Vec::new(),
        handler: None,
        raw_args: false,
        completion_override: None,
        subcommands: vec![
            child("list", "List scratch entries.", h_list),
            child("clean", "Remove scratch entries.", h_clean),
            child("promote", "Promote scratch to workload.", h_promote),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hint_wrapping_breaks_at_column_names_only() {
        let cols: Vec<String> = (0..12).map(|i| format!("col_{i:02}")).collect();
        let text = format!("by part: {}", cols.join(", "));
        let wrapped = wrap_hint_to(&text, 8, 60);
        for line in wrapped.split('\n') {
            // Content after the alignment indent fits the available
            // width (+1 for a wrap-point trailing comma).
            assert!(
                line.trim_start().chars().count() <= 53,
                "line overruns width: {line:?}"
            );
        }
        // Every column name survives intact — no mid-name breaks.
        for c in &cols {
            assert!(wrapped.contains(c.as_str()));
        }
        // Continuation lines align under the hint column.
        assert!(
            wrapped.contains("\n        col_"),
            "aligned continuation: {wrapped}"
        );
        // Short hints stay single-line.
        assert_eq!(wrap_hint_to("by phase: a, b", 8, 60), "by phase: a, b");
    }

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    /// `--db` names a session as surely as `--session` does. Read only from
    /// `--session*` before, so a `--db` invocation resolved its item list and
    /// wrote its output under `sessions/latest` while the renderer read data from
    /// the named db — two sessions in one command, item list from the wrong one.
    #[test]
    fn db_flag_supplies_the_session_anchor() {
        assert_eq!(
            db_flag_path(&v(&["--db", "/tmp/s/metrics.db"])),
            Some(PathBuf::from("/tmp/s/metrics.db"))
        );
        assert_eq!(
            db_flag_path(&v(&["--db=/tmp/s/metrics.db"])),
            Some(PathBuf::from("/tmp/s/metrics.db"))
        );
        // Comma list: the first entry is primary, matching how the renderer
        // anchors output when it merges several dbs.
        assert_eq!(
            db_flag_path(&v(&["--db=/tmp/a.db,/tmp/b.db"])),
            Some(PathBuf::from("/tmp/a.db"))
        );
        // A db need not be named `metrics.db` — the path is carried as given
        // rather than rebuilt from the parent directory.
        assert_eq!(
            db_flag_path(&v(&["--db", "/tmp/s/custom.db"])),
            Some(PathBuf::from("/tmp/s/custom.db"))
        );
        assert_eq!(db_flag_path(&v(&["--name=x"])), None);
        // Trailing `--db` with no value must not panic or invent a path.
        assert_eq!(db_flag_path(&v(&["--db"])), None);
    }

    /// `refresh_session_index` writes `index.md` listing every
    /// non-skipped file in the directory, organised by category,
    /// with image entries embedded as previews.
    #[test]
    fn refresh_session_index_writes_categorised_links() {
        let tmp = tempfile::tempdir().expect("tmp dir");
        let dir = tmp.path();
        std::fs::write(dir.join("report_a.md"), "# A").unwrap();
        std::fs::write(dir.join("report_a.html"), "<!DOCTYPE html>").unwrap();
        std::fs::write(dir.join("results.csv"), "k,v\n1,2\n").unwrap();
        std::fs::write(dir.join("plot.png"), [0u8; 8]).unwrap();
        std::fs::write(dir.join("session.log"), "log").unwrap();
        std::fs::write(dir.join("metrics.db"), [0u8; 8]).unwrap();
        std::fs::write(dir.join("README"), "no ext").unwrap();
        // Skipped: index.md, dotfile, lockfile
        std::fs::write(dir.join("index.md"), "stale").unwrap();
        std::fs::write(dir.join(".hidden"), "x").unwrap();
        std::fs::write(dir.join("metrics.db.lock"), "x").unwrap();

        refresh_session_index(dir).expect("refresh");
        let body = std::fs::read_to_string(dir.join("index.md")).expect("read index");
        assert!(body.contains("## Reports"), "reports section missing");
        assert!(body.contains("[`report_a.md`](report_a.md)"));
        // The document is a report, listed with the page it is beside.
        let reports = &body[body.find("## Reports").unwrap()..body.find("## Figures").unwrap()];
        assert!(
            reports.contains("[`report_a.html`](report_a.html)"),
            "{reports}"
        );
        assert!(body.contains("## Figures"), "figures section missing");
        assert!(body.contains("[`plot.png`](plot.png)"));
        assert!(
            body.contains("![plot.png](plot.png)"),
            "image preview missing"
        );
        assert!(body.contains("## Tables / data"));
        assert!(body.contains("[`results.csv`](results.csv)"));
        assert!(body.contains("## Logs"));
        assert!(body.contains("[`session.log`](session.log)"));
        assert!(body.contains("## Database"));
        assert!(body.contains("[`metrics.db`](metrics.db)"));
        assert!(body.contains("## Other"));
        assert!(body.contains("[`README`](README)"));
        assert!(!body.contains("`.hidden`"));
        assert!(!body.contains(".lock`]"));
        let index_links = body.matches("[`index.md`]").count();
        assert_eq!(index_links, 0, "index.md should not list itself");
    }

    /// Empty directory still produces a valid index.
    #[test]
    fn refresh_session_index_empty_directory_writes_placeholder() {
        let tmp = tempfile::tempdir().expect("tmp dir");
        refresh_session_index(tmp.path()).expect("refresh");
        let body = std::fs::read_to_string(tmp.path().join("index.md")).expect("read index");
        assert!(
            body.contains("no artifacts"),
            "empty-directory placeholder missing: {body}"
        );
    }

    /// Re-running on a populated directory overwrites cleanly —
    /// stale entries from a prior run don't linger.
    #[test]
    fn refresh_session_index_overwrites_stale_entries() {
        let tmp = tempfile::tempdir().expect("tmp dir");
        let dir = tmp.path();
        std::fs::write(dir.join("first.md"), "1").unwrap();
        refresh_session_index(dir).expect("first refresh");
        let body1 = std::fs::read_to_string(dir.join("index.md")).unwrap();
        assert!(body1.contains("first.md"));

        std::fs::remove_file(dir.join("first.md")).unwrap();
        std::fs::write(dir.join("second.md"), "2").unwrap();
        refresh_session_index(dir).expect("second refresh");
        let body2 = std::fs::read_to_string(dir.join("index.md")).unwrap();
        assert!(body2.contains("second.md"), "new entry missing");
        assert!(!body2.contains("first.md"), "stale entry persisted");
    }

    #[test]
    fn is_clean_mode_recognises_flag_and_env() {
        assert!(is_clean_mode(&["--clean".to_string()]));
        assert!(is_clean_mode(&[
            "all".to_string(),
            "--clean".to_string(),
            "workload=x.yaml".to_string(),
        ]));
        assert!(!is_clean_mode(&[
            "all".to_string(),
            "workload=x.yaml".to_string(),
        ]));
    }

    #[test]
    fn glob_star_matches() {
        assert!(glob_matches("recall*", "recall_at_k10"));
        assert!(glob_matches("*at_k10", "recall_at_k10"));
        assert!(glob_matches("*", "anything"));
        assert!(glob_matches("*at*", "recall_at_k10"));
        assert!(!glob_matches("plot*", "recall"));
    }

    #[test]
    fn glob_question_mark() {
        assert!(glob_matches("plot?", "plot1"));
        assert!(!glob_matches("plot?", "plot12"));
    }

    #[test]
    fn glob_exact() {
        assert!(glob_matches("recall", "recall"));
        assert!(!glob_matches("recall", "recall_at_k10"));
    }

    // ── Figure-selector parser ──────────────────────────────

    #[test]
    fn figure_selector_single_index() {
        assert_eq!(parse_figure_selector("5"), Some(vec![5]));
        assert_eq!(parse_figure_selector(" 5 "), Some(vec![5]));
    }

    #[test]
    fn figure_selector_hyphen_range() {
        assert_eq!(parse_figure_selector("2-4"), Some(vec![2, 3, 4]));
        assert_eq!(parse_figure_selector("1-1"), Some(vec![1]));
    }

    #[test]
    fn figure_selector_rust_range_inclusive() {
        // Both `..` and `..=` resolve to inclusive in this
        // CLI surface — humans typing `2..4` usually mean
        // "through 4," not "stop short of 4."
        assert_eq!(parse_figure_selector("2..4"), Some(vec![2, 3, 4]));
        assert_eq!(parse_figure_selector("2..=4"), Some(vec![2, 3, 4]));
    }

    #[test]
    fn figure_selector_comma_list() {
        assert_eq!(parse_figure_selector("2,3,4"), Some(vec![2, 3, 4]));
        assert_eq!(parse_figure_selector("1, 3 ,5"), Some(vec![1, 3, 5]));
    }

    #[test]
    fn figure_selector_mixed_list_with_ranges() {
        assert_eq!(parse_figure_selector("1,3-5,7"), Some(vec![1, 3, 4, 5, 7]),);
        assert_eq!(parse_figure_selector("1,3..5,7"), Some(vec![1, 3, 4, 5, 7]),);
    }

    #[test]
    fn figure_selector_preserves_user_order() {
        // No automatic sort/dedup — `5,3,1` renders 5 then 3
        // then 1.
        assert_eq!(parse_figure_selector("5,3,1"), Some(vec![5, 3, 1]));
    }

    #[test]
    fn figure_selector_rejects_non_numeric() {
        assert_eq!(parse_figure_selector("recall"), None);
        assert_eq!(parse_figure_selector("recall_at_k10"), None);
        assert_eq!(parse_figure_selector("2,abc"), None);
    }

    #[test]
    fn figure_selector_rejects_zero_and_negative() {
        // 0 is invalid (1-based indexing); `-5` looks like a
        // negative literal which is a missing-LHS hyphen
        // range and rejected.
        assert_eq!(parse_figure_selector("0"), None);
        assert_eq!(parse_figure_selector("-5"), None);
        assert_eq!(parse_figure_selector("0-5"), None);
    }

    #[test]
    fn figure_selector_rejects_reversed_ranges() {
        // `5-2` is rejected rather than treated as reversed
        // iteration — disambiguate via comma list (`5,4,3,2`).
        assert_eq!(parse_figure_selector("5-2"), None);
        assert_eq!(parse_figure_selector("4..2"), None);
    }

    #[test]
    fn figure_selector_rejects_empty() {
        assert_eq!(parse_figure_selector(""), None);
        assert_eq!(parse_figure_selector("  "), None);
        assert_eq!(parse_figure_selector(",,"), None);
    }
}
