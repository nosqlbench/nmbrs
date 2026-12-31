// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The manifest's rule for what `--clean` may remove.

use super::*;

/// A directory of this test's own under the redirected `TMPDIR`,
/// removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "nmbrs-manifest-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    /// Write `name` the way a renderer does: the file, then the word
    /// to the manifest.
    fn artifact(&self, name: &str) {
        std::fs::write(self.0.join(name), name).unwrap();
        wrote_artifact(&self.0.join(name));
    }

    fn target(&self, name: &str) {
        std::fs::write(self.0.join(name), name).unwrap();
        wrote_target(&self.0.join(name));
    }

    fn has(&self, name: &str) -> bool {
        self.0.join(name).exists()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Stands in for the report file's writer: a section is a line
/// `[anchor]` of the file.
fn remove_line(file: &Path, anchor: &str) -> Result<(), String> {
    let text = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
    let marker = format!("[{anchor}]");
    let kept: Vec<&str> = text.lines().filter(|line| *line != marker).collect();
    std::fs::write(file, kept.join("\n")).map_err(|e| e.to_string())
}

fn declared(items: &[&str], targets: &[&str]) -> Declared<'static> {
    Declared {
        items: items.iter().map(|s| s.to_string()).collect(),
        targets: targets.iter().map(|s| s.to_string()).collect(),
        remove_section: &remove_line,
    }
}

/// One render of a report with two items, each writing one artifact
/// into a shared report file.
fn first_render(dir: &Dir) {
    let recording = Recording::begin(&dir.0);
    for (item, file) in [("latency", "latency.png"), ("tally", "tally.md")] {
        Recording::item(item, || -> Result<(), String> {
            dir.artifact(file);
            dir.target("summary.md");
            Ok(())
        })
        .unwrap();
    }
    recording.finish(None);
}

#[test]
fn a_render_records_what_it_wrote_and_whose_it_is() {
    let dir = Dir::new("records");
    first_render(&dir);
    let stored = read(&dir.0.join(FILE_NAME)).unwrap().unwrap();
    let files: Vec<(&str, Option<&str>)> = stored
        .files
        .iter()
        .filter(|e| e.section.is_none())
        .map(|e| (e.path.as_str(), e.item.as_deref()))
        .collect();
    assert_eq!(
        files,
        vec![
            ("latency.png", Some("latency")),
            ("summary.md", None),
            ("tally.md", Some("tally")),
        ]
    );
}

#[test]
fn clean_removes_the_artifact_of_an_item_the_report_dropped() {
    let dir = Dir::new("dropped");
    first_render(&dir);
    // What a render never wrote is never a candidate, whatever it is called.
    std::fs::write(dir.0.join("notes.md"), "mine").unwrap();
    std::fs::write(dir.0.join("metrics.db"), "db").unwrap();

    // The report now has `latency` alone.
    let recording = Recording::begin(&dir.0);
    Recording::item("latency", || -> Result<(), String> {
        dir.artifact("latency.png");
        dir.target("summary.md");
        Ok(())
    })
    .unwrap();
    let finished = recording.finish(Some(&declared(&["latency"], &["summary.md"])));

    assert_eq!(finished.removed, vec!["tally.md".to_string()]);
    assert!(!dir.has("tally.md"));
    assert!(dir.has("latency.png") && dir.has("summary.md"));
    assert!(dir.has("notes.md") && dir.has("metrics.db"));
    let stored = read(&dir.0.join(FILE_NAME)).unwrap().unwrap();
    assert!(stored.files.iter().all(|e| e.path != "tally.md"));
}

#[test]
fn clean_removes_the_file_an_item_no_longer_writes() {
    let dir = Dir::new("renamed");
    first_render(&dir);
    // `latency` is still an item; it now writes under another stem.
    let recording = Recording::begin(&dir.0);
    Recording::item("latency", || -> Result<(), String> {
        dir.artifact("p99.png");
        Ok(())
    })
    .unwrap();
    let finished = recording.finish(Some(&declared(&["latency", "tally"], &["summary.md"])));
    assert_eq!(finished.removed, vec!["latency.png".to_string()]);
    // `tally` was not rendered this time and is still declared: kept.
    assert!(dir.has("tally.md") && dir.has("p99.png"));
}

#[test]
fn an_item_that_failed_keeps_what_it_wrote_before() {
    let dir = Dir::new("failed");
    first_render(&dir);
    let recording = Recording::begin(&dir.0);
    let failed: Result<(), String> = Recording::item("latency", || Err("no data".to_string()));
    assert!(failed.is_err());
    let finished = recording.finish(Some(&declared(&["latency", "tally"], &["summary.md"])));
    assert!(finished.removed.is_empty(), "{:?}", finished.removed);
    assert!(dir.has("latency.png"));
}

#[test]
fn clean_removes_a_report_file_no_group_targets_any_more() {
    let dir = Dir::new("target");
    let recording = Recording::begin(&dir.0);
    dir.target("summary.md");
    dir.target("appendix.md");
    recording.finish(None);

    let recording = Recording::begin(&dir.0);
    dir.target("summary.md");
    let finished = recording.finish(Some(&declared(&[], &["summary.md"])));
    assert_eq!(finished.removed, vec!["appendix.md".to_string()]);
}

#[test]
fn a_directory_with_no_manifest_loses_nothing_and_is_told_why() {
    let dir = Dir::new("none");
    std::fs::write(dir.0.join("old_plot.png"), "from before manifests").unwrap();
    let recording = Recording::begin(&dir.0);
    dir.target("summary.md");
    let finished = recording.finish(Some(&declared(&[], &["summary.md"])));
    assert!(finished.removed.is_empty());
    assert!(dir.has("old_plot.png"));
    assert!(
        finished
            .notes
            .iter()
            .any(|n| n.contains("holds no report_manifest.json")),
        "{:?}",
        finished.notes
    );
}

#[test]
fn a_path_that_leaves_the_directory_is_never_removed() {
    let dir = Dir::new("escape");
    let outside = dir.0.parent().unwrap().join(format!(
        "nmbrs-manifest-outside-{}",
        dir.0.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(&outside, "not ours").unwrap();
    let escaping = format!("../{}", outside.file_name().unwrap().to_string_lossy());
    let stored = Stored {
        version: 1,
        files: vec![
            Entry {
                path: escaping,
                section: None,
                item: Some("gone".into()),
                run: false,
            },
            Entry {
                path: outside.to_string_lossy().into_owned(),
                section: None,
                item: Some("gone".into()),
                run: false,
            },
        ],
    };
    std::fs::write(
        dir.0.join(FILE_NAME),
        serde_json::to_string(&stored).unwrap(),
    )
    .unwrap();

    let recording = Recording::begin(&dir.0);
    let finished = recording.finish(Some(&declared(&[], &[])));
    assert!(finished.removed.is_empty(), "{:?}", finished.removed);
    assert!(outside.exists());
    assert_eq!(
        finished
            .notes
            .iter()
            .filter(|n| n.contains("left alone"))
            .count(),
        2
    );
    let _ = std::fs::remove_file(&outside);
}

#[test]
fn what_the_run_wrote_for_an_item_stays_while_the_report_has_the_item() {
    let dir = Dir::new("run");
    std::fs::write(dir.0.join("tally_summary.md"), "at the run's end").unwrap();
    record(&dir.0, &dir.0.join("tally_summary.md"), "tally").unwrap();

    // A render of `tally` writes its own file and not the run's.
    let render = |declared_items: &[&str]| {
        let recording = Recording::begin(&dir.0);
        if declared_items.contains(&"tally") {
            Recording::item("tally", || -> Result<(), String> {
                dir.artifact("tally_table.md");
                Ok(())
            })
            .unwrap();
        }
        recording.finish(Some(&declared(declared_items, &[])))
    };
    assert!(render(&["tally"]).removed.is_empty());
    assert!(dir.has("tally_summary.md"));
    // Once the report drops the item, both go.
    assert_eq!(
        render(&[]).removed,
        vec!["tally_summary.md".to_string(), "tally_table.md".to_string()]
    );
}

/// Write the section `anchor` into `summary.md` the way the report
/// file's writer does.
fn section(dir: &Dir, anchor: &str) {
    let file = dir.0.join("summary.md");
    let mut text = std::fs::read_to_string(&file).unwrap_or_default();
    text.push_str(&format!("[{anchor}]\n"));
    std::fs::write(&file, text).unwrap();
    wrote_target(&file);
    wrote_section(&file, anchor);
}

#[test]
fn clean_removes_the_section_of_an_item_the_report_dropped_and_keeps_the_documents_own() {
    let dir = Dir::new("sections");
    let recording = Recording::begin(&dir.0);
    for item in ["latency", "tally"] {
        Recording::item(item, || -> Result<(), String> {
            section(&dir, item);
            Ok(())
        })
        .unwrap();
    }
    // Written outside any item: the document's own.
    section(&dir, "run_details");
    recording.finish(None);

    // `tally` is dropped, and `latency` is now written under another anchor.
    let recording = Recording::begin(&dir.0);
    Recording::item("latency", || -> Result<(), String> {
        section(&dir, "p99");
        Ok(())
    })
    .unwrap();
    let finished = recording.finish(Some(&declared(&["latency"], &["summary.md"])));

    assert!(finished.removed.is_empty(), "{:?}", finished.removed);
    assert_eq!(
        finished.removed_sections,
        vec![
            ("summary.md".to_string(), "latency".to_string()),
            ("summary.md".to_string(), "tally".to_string()),
        ]
    );
    let text = std::fs::read_to_string(dir.0.join("summary.md")).unwrap();
    assert_eq!(
        text.lines().collect::<Vec<_>>(),
        vec!["[run_details]", "[p99]"]
    );
}

#[test]
fn outside_a_render_nothing_is_recorded() {
    let dir = Dir::new("idle");
    dir.artifact("stray.png");
    assert!(!dir.has(FILE_NAME));
}
