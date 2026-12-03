// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Help text rendered from the [`Command`] spec. One source
//! of truth — adding a flag updates `nmbrs <cmd> --help`
//! automatically.

use super::*;

/// Render usage for a command (or one of its subcommands)
/// to stderr. `path` walks deeper into the tree:
/// `render_usage(&root, &["metrics", "list"])` prints help
/// for `nmbrs metrics list`.
pub fn render_usage(root: &Command, path: &[&str]) {
    let mut current = root;
    let mut full_path: Vec<&str> = vec![root.name];
    for seg in path {
        match current.subcommands.iter().find(|s| s.name == *seg) {
            Some(sub) => {
                current = sub;
                full_path.push(seg);
            }
            None => break,
        }
    }
    print_command(current, &full_path);
}

fn print_command(cmd: &Command, full_path: &[&str]) {
    eprintln!("{}", cmd.help);
    eprintln!();
    let invocation = full_path.join(" ");

    if !cmd.subcommands.is_empty() {
        eprintln!("USAGE:");
        eprintln!("  {invocation} <subcommand> [args...]");
        eprintln!();
        eprintln!("SUBCOMMANDS:");
        // Two-column layout: name padded to a stable width
        // computed across all siblings, then the one-line help.
        let name_width = cmd
            .subcommands
            .iter()
            .map(|s| s.name.len())
            .max()
            .unwrap_or(0);
        for sub in &cmd.subcommands {
            let one_line = sub.help.lines().next().unwrap_or("").trim_end();
            eprintln!("  {:<name_width$}  {}", sub.name, one_line);
        }
        eprintln!();
        eprintln!("GLOBAL OPTIONS:");
        eprintln!("  --help, -h     Show usage for the current command path");
        eprintln!("  --version, -V  Print the nmbrs version");
        eprintln!();
        eprintln!(
            "PHYSICAL THREAD POOLS (SRD-102, process-wide; CLI > env > core-count defaults):"
        );
        eprintln!("  --threads.timing=N          timing-pool thread count (default 1)");
        eprintln!("  --threads.io=N              io-pool thread count (default 2)");
        eprintln!("  --threads.workers=N         async worker threads (default cores - 1)");
        eprintln!(
            "  --threads.timing.sched=P    timing sched policy: rr|fifo|nice|none (default rr)"
        );
        eprintln!(
            "  --threads.timing.pin=C      timing core affinity: auto|off|<core> (default auto)"
        );
        eprintln!(
            "  (env equivalents: NMBRS_THREADS_TIMING, _IO, _WORKERS, _TIMING_SCHED, _TIMING_PIN)"
        );
        eprintln!();
        eprintln!("Run `{invocation} <subcommand> --help` for per-subcommand help.");
        return;
    }

    // Leaf: usage line summarises positionals + (any) flags.
    let pos_hint = positionals_hint(&cmd.positionals);
    let flags_hint = if cmd.flags.is_empty() { "" } else { " [flags]" };
    let params_hint = if cmd.kv_params.is_empty() {
        ""
    } else {
        " [key=value ...]"
    };
    eprintln!("USAGE:");
    eprintln!("  {invocation}{pos_hint}{params_hint}{flags_hint}");
    eprintln!();

    if !cmd.positionals.is_empty() {
        eprintln!("POSITIONAL ARGUMENTS:");
        let name_width = cmd
            .positionals
            .iter()
            .map(|p| p.name.len() + 2)
            .max()
            .unwrap_or(0);
        for p in &cmd.positionals {
            let kind = match p.kind {
                PositionalKind::One => "required",
                PositionalKind::ZeroOrOne => "optional",
                PositionalKind::Many => "0+",
            };
            let label = format!("<{}>", p.name);
            eprintln!("  {label:<name_width$}  ({kind}) {}", p.help);
        }
        eprintln!();
    }

    if let ["nmbrs", "report", kind] = full_path
        && let Some(kind) = report_kind(kind)
    {
        print_report_directives(kind);
    }

    if !cmd.kv_params.is_empty() {
        // `key=value` params: the ones with a closed value set are
        // described; the rest are named, so nothing the command
        // accepts is absent from its help.
        eprintln!("PARAMETERS (key=value):");
        let described: Vec<(&str, String)> = cmd
            .kv_params
            .iter()
            .filter_map(|p| crate::completion::kv_param_help(p.key).map(|h| (p.key, h)))
            .collect();
        let kw = described.iter().map(|(k, _)| k.len()).max().unwrap_or(0);
        for (key, help) in &described {
            eprintln!("  {key:<kw$}  {help}");
        }
        let others: Vec<&str> = cmd
            .kv_params
            .iter()
            .map(|p| p.key)
            .filter(|k| crate::completion::kv_param_help(k).is_none())
            .collect();
        if !others.is_empty() {
            eprintln!("  also: {}", others.join(" "));
        }
        eprintln!("  Any other key=value sets a param the workload declares.");
        eprintln!();
    }

    if !cmd.flags.is_empty() {
        eprintln!("FLAGS:");
        // Compute label width across all flags so help columns
        // align. Label = `--long[, -s] <value>?`.
        let labels: Vec<String> = cmd.flags.iter().map(flag_label).collect();
        let lw = labels.iter().map(|s| s.len()).max().unwrap_or(0);
        for (f, label) in cmd.flags.iter().zip(labels.iter()) {
            eprintln!("  {label:<lw$}  {}", f.help);
        }
        eprintln!();
    }
}

fn flag_label(f: &Flag) -> String {
    let mut s = f.long.to_string();
    if let Some(short) = f.short {
        s.push_str(&format!(", {short}"));
    }
    if matches!(f.arity, Arity::Value) {
        s.push_str(" <value>");
    }
    s
}

fn positionals_hint(ps: &[Positional]) -> String {
    if ps.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = ps
        .iter()
        .map(|p| match p.kind {
            PositionalKind::One => format!("<{}>", p.name),
            PositionalKind::ZeroOrOne => format!("[<{}>]", p.name),
            PositionalKind::Many => format!("[{}...]", p.name),
        })
        .collect();
    format!(" {}", parts.join(" "))
}

/// The report item kind a `nmbrs report <kind>` subcommand renders.
fn report_kind(name: &str) -> Option<nmbrs_workload::report::Kind> {
    use nmbrs_workload::report::Kind;
    match name {
        "plot" => Some(Kind::Plot),
        "table" => Some(Kind::Table),
        "text" => Some(Kind::Text),
        "file" => Some(Kind::File),
        _ => None,
    }
}

/// List the directives a report item kind accepts, from the vocabulary
/// table the parser and tab completion read
/// (`nmbrs_workload::report::vocab`): the command-line flag, the form
/// the same directive takes in a workload's `report:` block, and its
/// values.
fn print_report_directives(kind: nmbrs_workload::report::Kind) {
    use nmbrs_workload::report::vocab::{self, ValueProvider, YamlForm};

    let rows: Vec<(String, String, String)> = vocab::directives_for(kind)
        .map(|d| {
            let yaml = match d.yaml_form {
                YamlForm::Whitespace => format!("{} <value>", d.yaml_directive),
                YamlForm::Equals => format!("{}=<value>", d.yaml_directive),
            };
            let values = match d.value {
                ValueProvider::Closed(names) => names.join(" | "),
                ValueProvider::Text => "text".to_string(),
                ValueProvider::Number => "a number".to_string(),
                ValueProvider::HexColor => "#RRGGBB".to_string(),
                ValueProvider::Path { glob } => format!("a path ({glob})"),
                ValueProvider::DbMetricNames => "a metric name in the session".to_string(),
                ValueProvider::DbLabelKeys => "a label key in the session".to_string(),
                ValueProvider::DbLabelKeyValuePairs => "label=value[,label=value]".to_string(),
                ValueProvider::Json => "a series selector, then its style".to_string(),
            };
            let repeat = if d.repeatable { " (repeatable)" } else { "" };
            (d.cli_flag.to_string(), yaml, format!("{values}{repeat}"))
        })
        .collect();
    if rows.is_empty() {
        return;
    }
    let fw = rows.iter().map(|r| r.0.len()).max().unwrap_or(0);
    let yw = rows.iter().map(|r| r.1.len()).max().unwrap_or(0);
    eprintln!("DIRECTIVES (flag, form in a workload `report:` block, values):");
    for (flag, yaml, values) in &rows {
        eprintln!("  {flag:<fw$}  {yaml:<yw$}  {values}");
    }
    eprintln!();
    match kind {
        nmbrs_workload::report::Kind::Table => {
            eprintln!("A table's columns and rows are written in its body:");
            eprintln!("  query: <column>: <metricsql>   one line per column");
            eprintln!("  group_by: <label>[, <label>]   one row per distinct value");
            eprintln!();
        }
        nmbrs_workload::report::Kind::Plot => {
            eprintln!("A plot's data and axes are written in its body (y1: … y4:, x:, x1:,");
            eprintln!("series:, legend:, y-ranges:, y-labels:, x-legend:, with-table:, …).");
            eprintln!("docs/guide/plot_reference.yaml shows every one of them rendering.");
            eprintln!();
        }
        _ => {}
    }
    // The dispatch flags come from the same list completion and the
    // argument parser read, so help cannot name one that is not there.
    eprintln!("OTHER FLAGS:");
    eprintln!(
        "  {}",
        crate::completion::REPORT_DISPATCH_VALUE_FLAGS
            .iter()
            .map(|f| format!("{f} <value>"))
            .collect::<Vec<_>>()
            .join("  ")
    );
    eprintln!("  {}", crate::completion::RENDERER_BOOL_FLAGS.join("  "));
    eprintln!("  workload=<file>   read the report from this workload, not the session");
    eprintln!();
}
