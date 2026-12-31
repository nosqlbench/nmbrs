// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Tests of the framing of report files.

use super::*;

/// A fault counts where its part is drawn: the title on a file
/// with no label of its own, the subtitle on any file.
#[test]
fn a_title_fault_is_shown_only_by_a_file_the_document_titles() {
    let faults = TitleFaults {
        title: Some("title".into()),
        subtitle: None,
    };
    let labelled_only = Framed {
        files: 1,
        titled_by_document: false,
    };
    let one_untitled = Framed {
        files: 2,
        titled_by_document: true,
    };
    assert!(faults.shown(labelled_only).is_empty());
    assert_eq!(faults.shown(one_untitled), ["title"]);
    let both = faults.or(TitleFaults {
        title: Some("ignored: the first fault stands".into()),
        subtitle: Some("subtitle".into()),
    });
    assert_eq!(both.shown(labelled_only), ["subtitle"]);
    assert_eq!(both.shown(one_untitled), ["title", "subtitle"]);
    assert!(both.shown(Framed::default()).is_empty());
}
use nmbrs_workload::report::Headings;

fn file(name: &str, sections: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nmbrs_report_frame_{name}"));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("summary.md");
    // Each test owns its file by name; a rerun starts it over.
    let _ = std::fs::remove_file(&path);
    for (anchor, body) in sections {
        crate::report::write_named_section(
            &path,
            anchor,
            anchor,
            body,
            crate::report::WriteMode::Update,
        )
        .unwrap();
    }
    path
}

fn headings_of(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|l| l.starts_with('#'))
        .map(str::to_string)
        .collect()
}

#[test]
fn the_default_document_puts_run_details_first_under_the_default_title() {
    let path = file("session", &[("a", "one"), ("b", "two")]);
    frame_file(
        &path,
        &Document::default(),
        None,
        Some("| Field | Value |\n"),
    )
    .unwrap();
    assert_eq!(
        headings_of(&path),
        ["# nmbrs session report", "## Run Details", "## a", "## b"]
    );
    // Framing again changes nothing.
    let once = std::fs::read_to_string(&path).unwrap();
    frame_file(
        &path,
        &Document::default(),
        None,
        Some("| Field | Value |\n"),
    )
    .unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), once);
}

#[test]
fn a_minimal_frame_puts_run_details_last_and_none_leaves_it_out() {
    let path = file("minimal", &[("a", "one"), ("b", "two")]);
    let mut doc = Document {
        title: Some("Vector search performance".into()),
        subtitle: Some("example, 1M".into()),
        frame: Frame::Minimal,
        headings: Headings::Plain,
    };
    // A file framed by an earlier render as `session` is reframed.
    frame_file(&path, &Document::default(), None, Some("| x |\n")).unwrap();
    frame_file(&path, &doc, None, Some("| x |\n")).unwrap();
    assert_eq!(
        headings_of(&path),
        [
            "# Vector search performance",
            "## a",
            "## b",
            "## Run Details"
        ]
    );
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.starts_with("# Vector search performance\n\nexample, 1M\n\n<a id="),
        "{text}"
    );

    doc.frame = Frame::None;
    frame_file(&path, &doc, None, Some("| x |\n")).unwrap();
    assert_eq!(
        headings_of(&path),
        ["# Vector search performance", "## a", "## b"]
    );
}

#[test]
fn a_files_own_label_titles_it() {
    let path = file("label", &[("a", "one")]);
    let doc = Document {
        title: Some("The report".into()),
        ..Default::default()
    };
    frame_file(&path, &doc, Some("Appendix"), None).unwrap();
    assert_eq!(headings_of(&path), ["# Appendix", "## a"]);
}

/// The `Phases` row counts what the latest execution ran, against what
/// the workload declares.
#[test]
fn the_phases_row_says_what_ran() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    let declared = || Some("5".to_string());
    // A session that stored no outcomes says only what is declared.
    assert_eq!(phases_fact(&conn, declared()), "5 declared");
    conn.execute_batch(
        "CREATE TABLE phase_outcomes (
            session TEXT NOT NULL, exec_id INTEGER NOT NULL, phase_name TEXT NOT NULL,
            phase_labels TEXT NOT NULL, status TEXT NOT NULL);
         INSERT INTO phase_outcomes VALUES ('s', 1, 'old', '', 'completed');
         INSERT INTO phase_outcomes VALUES ('s', 2, 'load', '', 'completed');
         INSERT INTO phase_outcomes VALUES ('s', 2, 'search', '(depth=1)', 'completed');
         INSERT INTO phase_outcomes VALUES ('s', 2, 'search', '(depth=2)', 'completed');",
    )
    .unwrap();
    assert_eq!(phases_fact(&conn, declared()), "2 of 5 declared, in 3 runs");
    assert_eq!(phases_fact(&conn, None), "2 of ? declared, in 3 runs");
    conn.execute_batch(
        "INSERT INTO phase_outcomes VALUES ('s', 2, 'search', '(depth=3)', 'completed_failed');
         INSERT INTO phase_outcomes VALUES ('s', 2, 'drop', '', 'skipped');",
    )
    .unwrap();
    assert_eq!(
        phases_fact(&conn, declared()),
        "2 of 5 declared, in 4 runs (1 completed with failures, 1 skipped)"
    );
}

#[test]
fn several_sessions_are_a_row_each() {
    let fact = |id: &str| SessionFacts {
        session: id.into(),
        workload: "w.yaml".into(),
        scenario: "default".into(),
        adapter: "stdout".into(),
        started: "s".into(),
        ended: "e".into(),
        duration: "1s".into(),
        phases: "3".into(),
        scenarios: "1".into(),
    };
    assert!(details_body(&[]).is_none());
    let one = details_body(&[fact("a")]).unwrap();
    assert!(one.contains("| Session | `a` |"), "{one}");
    let two = details_body(&[fact("a"), fact("b")]).unwrap();
    assert_eq!(two.lines().count(), 4, "{two}");
    assert!(two.lines().nth(3).unwrap().starts_with("| `b` |"), "{two}");
}
