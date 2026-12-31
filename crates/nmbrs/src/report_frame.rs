// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! What nmbrs adds around a report's content (SRD-116 §1): the
//! title of each file the report writes, and the Run Details section
//! built from the facts each session stored about its run.
//!
//! The content of a file is its items' sections, written by the
//! renderers as each item is rendered. Framing is a pass over the
//! finished files: it sets the title block and puts Run Details
//! where the document's `frame` says, or takes it out. A re-render
//! frames as the run does, from the same stored facts, so a
//! re-rendered file carries the block the run's own render gave it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use nmbrs_workload::report::document::DEFAULT_TITLE;
use nmbrs_workload::report::{Document, Frame};

/// The anchor of the Run Details section.
const DETAILS_ANCHOR: &str = "run_details";
/// The report file every session has.
pub(crate) const DEFAULT_FILE: &str = "summary.md";

/// What a framing pass works on.
pub(crate) struct Framing<'a> {
    /// The dbs of the sessions the report reads, in the order given.
    pub sessions: &'a [PathBuf],
    /// The name each session reads under where several are read
    /// together (SRD-116 §13), in the order of `sessions`: `None` for
    /// a session that reads as it recorded itself. Empty for a report
    /// of one session.
    pub names: &'a [Option<String>],
    /// Where the report's files are.
    pub out_dir: &'a Path,
    /// The document the report declares, its title and subtitle
    /// already filled.
    pub document: &'a Document,
    /// The files the report's items target, each with the label
    /// that titles it when a `file <name> label '<label>'` gave one.
    /// `summary.md` is framed whether or not it is listed.
    pub files: BTreeMap<String, Option<String>>,
    /// Create `summary.md` when nothing rendered into it. The run's
    /// own render does: every session has one.
    pub create_summary: bool,
}

/// Why a part of the document's title block could not be filled.
/// That part keeps its words as declared.
///
/// A fault matters only where the part is shown: the title on a file
/// that has no label of its own, the subtitle on every file. A
/// report of several sessions whose roll-up file is titled by its
/// own label is not failed by a per-run title it never draws.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct TitleFaults {
    pub title: Option<String>,
    pub subtitle: Option<String>,
}

impl TitleFaults {
    /// The faults that reached a file, given what was framed.
    pub(crate) fn shown(&self, framed: Framed) -> Vec<String> {
        let title = self.title.iter().filter(|_| framed.titled_by_document);
        let subtitle = self.subtitle.iter().filter(|_| framed.files > 0);
        title.chain(subtitle).cloned().collect()
    }

    /// `other`'s faults where this has none.
    pub(crate) fn or(self, other: TitleFaults) -> TitleFaults {
        TitleFaults {
            title: self.title.or(other.title),
            subtitle: self.subtitle.or(other.subtitle),
        }
    }
}

/// What a framing pass did.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(crate) struct Framed {
    /// How many files were framed.
    pub files: usize,
    /// Whether any of them took the document's title, having no label
    /// of its own.
    pub titled_by_document: bool,
}

/// Frame the report files of a session at the end of its run, from
/// what the session stored.
pub(crate) fn frame_session_reports(session_dir: &Path) {
    let db = session_dir.join("metrics.db");
    if !db.exists() {
        return;
    }
    let resolved =
        match crate::report_cmd::resolve_items(None, Some(&db), false, &Default::default()) {
            Ok(r) => r,
            Err(e) => {
                nmbrs_runtime::diag!(
                    nmbrs_runtime::observer::LogLevel::Warn,
                    "report framing skipped: {e}"
                );
                return;
            }
        };
    let (document, faults) = document_with_values(&resolved.document, &db, &resolved.reference);
    let framed = frame(&Framing {
        sessions: std::slice::from_ref(&db),
        names: &[],
        out_dir: session_dir,
        document: &document,
        files: target_files(&resolved.items),
        create_summary: true,
    });
    for fault in resolved.title_faults.or(faults).shown(framed) {
        nmbrs_runtime::diag!(
            nmbrs_runtime::observer::LogLevel::Warn,
            "report title: {fault}"
        );
    }
}

/// The document with the values its title and subtitle quote from
/// the session filled in (SRD-116 §3), and why either could not be.
/// A part that cannot be filled keeps its words as declared.
pub(crate) fn document_with_values(
    document: &Document,
    db_path: &Path,
    reference: &[nmbrs_workload::report::ReferenceSeries],
) -> (Document, TitleFaults) {
    let quoted = [&document.title, &document.subtitle]
        .into_iter()
        .flatten()
        .any(|text| crate::computed::has_values(text));
    if !quoted {
        return (document.clone(), TitleFaults::default());
    }
    let source = match crate::computed::open_source(db_path, reference) {
        Ok(source) => source,
        Err(e) => {
            let quotes = |text: &Option<String>| {
                text.as_deref()
                    .filter(|t| crate::computed::has_values(t))
                    .map(|_| e.clone())
            };
            return (
                document.clone(),
                TitleFaults {
                    title: quotes(&document.title),
                    subtitle: quotes(&document.subtitle),
                },
            );
        }
    };
    let mut faults = TitleFaults::default();
    let fill = |text: &Option<String>, what: &str, fault: &mut Option<String>| {
        let text = text.as_deref()?;
        match crate::computed::expand(text, source.as_ref(), what) {
            Ok(filled) => Some(filled),
            Err(e) => {
                *fault = Some(e);
                Some(text.to_string())
            }
        }
    };
    let title = fill(&document.title, "document title", &mut faults.title);
    let subtitle = fill(
        &document.subtitle,
        "document subtitle",
        &mut faults.subtitle,
    );
    (
        Document {
            title,
            subtitle,
            ..document.clone()
        },
        faults,
    )
}

/// The files a report's items are written into, each with the label
/// that titles it when a `file <name> label '<label>'` gave one.
pub(crate) fn target_files(
    items: &[crate::report_cmd::ResolvedItem],
) -> BTreeMap<String, Option<String>> {
    let mut files: BTreeMap<String, Option<String>> = BTreeMap::new();
    for item in items {
        if item.kind == nmbrs_workload::report::Kind::File {
            let label = files.entry(item.name.clone()).or_insert(None);
            if label.is_none() {
                *label = item.label.clone();
            }
        } else if let Some(target) = &item.target_file {
            files.entry(target.clone()).or_insert(None);
        }
    }
    files
}

/// Frame every report file under `out_dir`, and say what was framed.
pub(crate) fn frame(framing: &Framing<'_>) -> Framed {
    let facts: Vec<SessionFacts> = framing
        .sessions
        .iter()
        .enumerate()
        .filter_map(|(n, db)| {
            let mut facts = SessionFacts::read(db)?;
            // Run Details names a session as the report's series do.
            if let Some(Some(name)) = framing.names.get(n) {
                facts.session = name.clone();
            }
            Some(facts)
        })
        .collect();
    let details = details_body(&facts);
    let mut files = framing.files.clone();
    files.entry(DEFAULT_FILE.to_string()).or_insert(None);

    let mut framed = Framed::default();
    for (file, label) in &files {
        let path = framing.out_dir.join(file);
        // A target that no item rendered into is not a report file.
        if !path.exists() && !(framing.create_summary && file == DEFAULT_FILE) {
            continue;
        }
        framed.files += 1;
        framed.titled_by_document |= label.is_none();
        if let Err(e) = frame_file(
            &path,
            framing.document,
            label.as_deref(),
            details.as_deref(),
        ) {
            nmbrs_runtime::diag!(
                nmbrs_runtime::observer::LogLevel::Warn,
                "report framing failed on '{}': {e}",
                path.display()
            );
        }
    }
    // The HTML documents of the render that just ended (SRD-116 §7):
    // written here, where the title and Run Details are known.
    crate::report_html::write(&crate::report_html::Framed {
        out_dir: framing.out_dir,
        document: framing.document,
        labels: &files,
        details: details.as_deref(),
    });
    framed
}

fn frame_file(
    path: &Path,
    document: &Document,
    file_label: Option<&str>,
    details: Option<&str>,
) -> Result<(), String> {
    use crate::report::{
        WriteMode, remove_named_section, set_title_block, write_named_section,
        write_named_section_first,
    };
    const HEADING: &str = "Run Details";
    match (document.frame, details) {
        // First, in place if it is already there.
        (Frame::Session, Some(body)) => {
            write_named_section_first(path, DETAILS_ANCHOR, HEADING, body)?;
        }
        // Last: taken out and written again after everything else.
        (Frame::Minimal, Some(body)) => {
            remove_named_section(path, DETAILS_ANCHOR)?;
            write_named_section(path, DETAILS_ANCHOR, HEADING, body, WriteMode::Update)?;
        }
        (Frame::None, _) | (_, None) => {
            remove_named_section(path, DETAILS_ANCHOR)?;
        }
    }
    // A file's own label titles it; otherwise the document's title.
    let title = file_label
        .or(document.title.as_deref())
        .unwrap_or(DEFAULT_TITLE);
    set_title_block(path, title, document.subtitle.as_deref())
}

/// What one session stored about its run.
struct SessionFacts {
    session: String,
    workload: String,
    scenario: String,
    adapter: String,
    started: String,
    ended: String,
    duration: String,
    phases: String,
    scenarios: String,
}

impl SessionFacts {
    /// Read the latest execution's facts. `None` when the db cannot
    /// be read.
    fn read(db_path: &Path) -> Option<Self> {
        let conn = crate::report_inputs::open_read_only(db_path).ok()?;
        let meta = |key: &str| {
            nmbrs_metrics::reporters::sqlite::latest_execution_metadata_value(&conn, key)
        };
        let unknown = || "?".to_string();
        let start = meta("start_time").and_then(|s| s.parse::<u64>().ok());
        let end = meta("end_time").and_then(|s| s.parse::<u64>().ok());
        Some(Self {
            session: meta("session").unwrap_or_else(unknown),
            workload: meta("workload_file")
                .or_else(|| meta("workload"))
                .unwrap_or_else(|| "(inline)".into()),
            scenario: meta("scenario").unwrap_or_else(unknown),
            adapter: meta("adapter").unwrap_or_else(unknown),
            started: start.map(format_unix_seconds).unwrap_or_else(unknown),
            ended: end.map(format_unix_seconds).unwrap_or_else(unknown),
            duration: match (start, end) {
                (Some(s), Some(e)) if e >= s => format_duration(e - s),
                _ => unknown(),
            },
            phases: phases_fact(&conn, meta("phase_count")),
            scenarios: meta("scenario_count").unwrap_or_else(unknown),
        })
    }
}

/// What the `Phases` row says (SRD-116 §1): how many of the workload's
/// declared phases ran in the latest execution, and in how many runs,
/// since a phase inside a `for` scope runs once for each iteration:
/// `14 of 50 declared, in 26 runs`. A skipped phase is not a run.
/// Outcomes other than a completed run follow in parentheses with
/// their counts. A session that stored no outcomes (an older db, or a
/// run that was refused before its first phase) says only how many
/// phases are declared.
fn phases_fact(conn: &rusqlite::Connection, declared: Option<String>) -> String {
    let declared = declared.unwrap_or_else(|| "?".to_string());
    let latest = "exec_id = (SELECT MAX(exec_id) FROM phase_outcomes)";
    let ran: Option<(i64, i64)> = conn
        .query_row(
            &format!(
                "SELECT COUNT(DISTINCT phase_name), COUNT(*) FROM phase_outcomes \
                 WHERE {latest} AND status != 'skipped'"
            ),
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    let others: Vec<String> = conn
        .prepare(&format!(
            "SELECT status, COUNT(*) FROM phase_outcomes \
             WHERE {latest} AND status != 'completed' GROUP BY status ORDER BY status"
        ))
        .and_then(|mut stmt| {
            stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .unwrap_or_default()
        .into_iter()
        .map(|(status, count)| {
            // The stored label of a run that finished and did not pass.
            let words = match status.as_str() {
                "completed_failed" => "completed with failures",
                other => other,
            };
            format!("{count} {words}")
        })
        .collect();
    match ran {
        Some((phases, runs)) if runs > 0 || !others.is_empty() => {
            let runs_word = if runs == 1 { "run" } else { "runs" };
            let mut fact = format!("{phases} of {declared} declared, in {runs} {runs_word}");
            if !others.is_empty() {
                fact.push_str(&format!(" ({})", others.join(", ")));
            }
            fact
        }
        _ => format!("{declared} declared"),
    }
}

/// The Run Details table: a fact per row for one session, a session
/// per row for several. `None` when no session could be read.
fn details_body(facts: &[SessionFacts]) -> Option<String> {
    match facts {
        [] => None,
        [f] => Some(format!(
            "| Field | Value |\n\
             | --- | --- |\n\
             | Session | `{}` |\n\
             | Workload | `{}` |\n\
             | Scenario | `{}` |\n\
             | Adapter | `{}` |\n\
             | Started | {} |\n\
             | Ended | {} |\n\
             | Duration | {} |\n\
             | Phases | {} |\n\
             | Scenarios declared | {} |\n",
            f.session,
            f.workload,
            f.scenario,
            f.adapter,
            f.started,
            f.ended,
            f.duration,
            f.phases,
            f.scenarios
        )),
        many => {
            let mut out = String::from(
                "| Session | Workload | Scenario | Adapter | Started | Ended | Duration | Phases | Scenarios declared |\n\
                 | --- | --- | --- | --- | --- | --- | --- | --- | --- |\n",
            );
            for f in many {
                out.push_str(&format!(
                    "| `{}` | `{}` | `{}` | `{}` | {} | {} | {} | {} | {} |\n",
                    f.session,
                    f.workload,
                    f.scenario,
                    f.adapter,
                    f.started,
                    f.ended,
                    f.duration,
                    f.phases,
                    f.scenarios
                ));
            }
            Some(out)
        }
    }
}

/// `123` → `2m 3s` / `7261` → `2h 1m 1s`.
fn format_duration(seconds: u64) -> String {
    let h = seconds / 3600;
    let m = (seconds % 3600) / 60;
    let s = seconds % 60;
    if h > 0 {
        format!("{h}h {m}m {s}s")
    } else if m > 0 {
        format!("{m}m {s}s")
    } else {
        format!("{s}s")
    }
}

/// UNIX seconds → ISO-ish `YYYY-MM-DD HH:MM:SS UTC`.
fn format_unix_seconds(secs: u64) -> String {
    // Cheap formatter — avoids pulling in chrono just for this.
    // Days since 1970-01-01 → calendar (proleptic Gregorian).
    let days = secs / 86400;
    let rem = secs % 86400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    let (year, month, day) = days_to_ymd(days as i64);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{min:02}:{sec:02} UTC")
}

fn days_to_ymd(mut days: i64) -> (i32, u32, u32) {
    // Howard Hinnant's algorithm.
    days += 719468;
    let era = if days >= 0 { days } else { days - 146096 } / 146097;
    let doe = (days - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = (y + if m <= 2 { 1 } else { 0 }) as i32;
    (year, m as u32, d as u32)
}

#[cfg(test)]
mod tests;
