// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The record of what a render wrote (SRD-64 §2.0, SRD-116 §6).
//!
//! A render keeps `report_manifest.json` in the directory it renders
//! into: the path of every file it wrote there, every section it wrote
//! into a report file, and the report item each belongs to. `nmbrs
//! report … --clean` removes what that record holds and the current
//! report no longer declares. Nothing is a candidate for removal
//! because of its name or its extension: a file or a section is one
//! only because a render said, as it wrote it, that it was writing a
//! report artifact.
//!
//! A render is one thread, so the record in progress is held for the
//! thread ([`Recording`]). The functions that write an artifact say so
//! with [`wrote_artifact`] or [`wrote_target`]; outside a render both
//! do nothing. A run writes each table's summary file as it ends,
//! before any render, and records it at once with [`record`].

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

/// The manifest's file name, in the directory rendered into.
pub const FILE_NAME: &str = "report_manifest.json";

/// One file a render wrote, or one section of a report file.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Entry {
    /// The file, relative to the manifest's directory.
    path: String,
    /// The anchor of a section of that file, when the entry is a
    /// section and not the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    section: Option<String>,
    /// The report item it is an artifact of. Absent for a file that
    /// items share: a report file such as `summary.md`, or the index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    item: Option<String>,
    /// Written by the run as it ended, not by a render: a table's
    /// summary. A render of the item does not write it again, so it is
    /// kept for as long as the report has the item.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    run: bool,
}

/// What an entry is of: a file, or a section (by anchor) of a file.
type Key = (String, Option<String>);

/// What the manifest holds for one entry: whose it is, and whether
/// the run wrote it.
type Owner = (Option<String>, bool);

impl Entry {
    /// The entry as the maps here hold it.
    fn keyed(&self) -> (Key, Owner) {
        (
            (self.path.clone(), self.section.clone()),
            (self.item.clone(), self.run),
        )
    }
}

/// The manifest as it is stored.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct Stored {
    /// Format version of this file.
    version: u32,
    /// Every file and section, sorted by path and then anchor.
    files: Vec<Entry>,
}

/// What one render has written so far.
struct InProgress {
    dir: PathBuf,
    /// The item being rendered, when one is.
    item: Option<String>,
    /// What was written, to the item that wrote it.
    written: BTreeMap<Key, Owner>,
    /// Items rendered to the end without a failure.
    rendered: BTreeSet<String>,
}

thread_local! {
    static RENDER: RefCell<Option<InProgress>> = const { RefCell::new(None) };
}

/// A render's record, open from [`Recording::begin`] until
/// [`Recording::finish`]. Dropped without `finish` (a render that
/// exits early), it writes nothing and leaves the stored manifest as
/// it was.
pub struct Recording {
    dir: PathBuf,
}

/// What the current report declares, for [`Recording::finish`] to tell
/// which recorded files and sections are no longer wanted.
pub struct Declared<'a> {
    /// The name of every item of the report.
    pub items: BTreeSet<String>,
    /// Every report file the items are written into.
    pub targets: BTreeSet<String>,
    /// Remove the section with this anchor from this report file. The
    /// report file's format belongs to its writer, so the writer
    /// removes from it.
    pub remove_section: &'a dyn Fn(&Path, &str) -> Result<(), String>,
}

/// What [`Recording::finish`] did.
#[derive(Debug, Default)]
pub struct Finished {
    /// Files this render wrote, relative to the directory, sorted.
    pub written: Vec<String>,
    /// Files `--clean` removed, sorted.
    pub removed: Vec<String>,
    /// Sections `--clean` removed from report files that stay: the
    /// file and the section's anchor, sorted.
    pub removed_sections: Vec<(String, String)>,
    /// What `--clean` has to say that is not a removal.
    pub notes: Vec<String>,
}

impl Recording {
    /// Start recording a render into `dir`.
    pub fn begin(dir: &Path) -> Self {
        RENDER.with(|r| {
            *r.borrow_mut() = Some(InProgress {
                dir: dir.to_path_buf(),
                item: None,
                written: BTreeMap::new(),
                rendered: BTreeSet::new(),
            });
        });
        Self {
            dir: dir.to_path_buf(),
        }
    }

    /// Render one item inside `body`: every artifact written while it
    /// runs belongs to `name`. An item whose `body` succeeds counts as
    /// rendered, which is what lets `--clean` remove a file the item
    /// used to write and no longer does.
    pub fn item<T, E>(name: &str, body: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
        RENDER.with(|r| {
            if let Some(render) = r.borrow_mut().as_mut() {
                render.item = Some(name.to_string());
            }
        });
        let result = body();
        RENDER.with(|r| {
            if let Some(render) = r.borrow_mut().as_mut() {
                render.item = None;
                if result.is_ok() {
                    render.rendered.insert(name.to_string());
                }
            }
        });
        result
    }

    /// Close the record: merge it into the stored manifest and store
    /// the result. With `clean`, which holds what the current report
    /// declares, first remove every recorded file the report no longer
    /// declares.
    pub fn finish(self, clean: Option<&Declared<'_>>) -> Finished {
        let Some(render) = RENDER.with(|r| r.borrow_mut().take()) else {
            return Finished::default();
        };
        let manifest_path = self.dir.join(FILE_NAME);
        let before = read(&manifest_path);
        let written: BTreeSet<String> = render
            .written
            .keys()
            .map(|(path, _)| path.clone())
            .collect();
        let mut finished = Finished {
            written: written.into_iter().collect(),
            ..Finished::default()
        };
        // What was recorded before, then what this render wrote over it.
        let mut files: BTreeMap<Key, Owner> = match &before {
            Ok(Some(stored)) => stored.files.iter().map(Entry::keyed).collect(),
            _ => BTreeMap::new(),
        };
        files.extend(render.written.clone());

        if let Some(declared) = clean {
            match &before {
                Ok(Some(_)) => {}
                Ok(None) => finished.notes.push(format!(
                    "--clean: '{}' holds no {FILE_NAME} from an earlier render, so nothing \
                     in it is known to be a report artifact and nothing is removed",
                    self.dir.display()
                )),
                Err(e) => finished.notes.push(format!(
                    "--clean: {} could not be read ({e}); nothing is removed",
                    manifest_path.display()
                )),
            }
            let stale: Vec<Key> = files
                .iter()
                .filter(|(key, (item, by_the_run))| {
                    !render.written.contains_key(*key)
                        && match (item, &key.1) {
                            // The report no longer has the item, or it has
                            // and a render of it now writes something else.
                            (Some(name), _) => {
                                !declared.items.contains(name)
                                    || (!by_the_run && render.rendered.contains(name))
                            }
                            // A report file no group targets any more.
                            (None, None) => !declared.targets.contains(&key.0),
                            // A section no item owns is the document's own
                            // (Run Details), and is not an item's to lose.
                            (None, Some(_)) => false,
                        }
                })
                .map(|(key, _)| key.clone())
                .collect();
            // Files first: a section of a file that goes needs no removing.
            for (path, _) in stale.iter().filter(|(_, section)| section.is_none()) {
                let Some(file) = contained(&self.dir, path) else {
                    finished.notes.push(format!(
                        "--clean: '{path}' in {FILE_NAME} is not a file of this directory; left alone"
                    ));
                    continue;
                };
                match std::fs::remove_file(&file) {
                    Ok(()) => finished.removed.push(path.clone()),
                    // Already gone: nothing to remove, and nothing to keep a record of.
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => {
                        finished.notes.push(format!(
                            "--clean: could not remove '{}': {e}",
                            file.display()
                        ));
                        continue;
                    }
                }
                files.retain(|(of, _), _| of != path);
            }
            for key in &stale {
                let (path, Some(anchor)) = key else {
                    continue;
                };
                // Its file went above, and the section with it.
                if !files.contains_key(key) {
                    continue;
                }
                let Some(file) = contained(&self.dir, path) else {
                    finished.notes.push(format!(
                        "--clean: '{path}' in {FILE_NAME} is not a file of this directory; left alone"
                    ));
                    continue;
                };
                match (declared.remove_section)(&file, anchor) {
                    Ok(()) => {
                        finished
                            .removed_sections
                            .push((path.clone(), anchor.clone()));
                        files.remove(key);
                    }
                    Err(e) => finished.notes.push(format!(
                        "--clean: could not remove section '{anchor}' of '{}': {e}",
                        file.display()
                    )),
                }
            }
        }

        if let Err(e) = store(&manifest_path, files) {
            finished.notes.push(e);
        }
        finished
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        RENDER.with(|r| {
            let mut render = r.borrow_mut();
            if render.as_ref().is_some_and(|open| open.dir == self.dir) {
                *render = None;
            }
        });
    }
}

/// Say that the item being rendered wrote `path`: a table's file, a
/// plot's image, a plot's data.
pub fn wrote_artifact(path: &Path) {
    note_written(path, true);
}

/// Say that the render wrote `path`, a file its items share: a report
/// file, or the index.
pub fn wrote_target(path: &Path) {
    note_written(path, false);
}

/// Say that the item being rendered wrote the section `anchor` of the
/// report file `path`. Written outside any item, the section is the
/// document's own.
pub fn wrote_section(path: &Path, anchor: &str) {
    RENDER.with(|r| {
        let mut render = r.borrow_mut();
        let Some(render) = render.as_mut() else {
            return;
        };
        let Some(relative) = relative_to(&render.dir, path) else {
            return;
        };
        let item = render.item.clone();
        render
            .written
            .insert((relative, Some(anchor.to_string())), (item, false));
    });
}

fn note_written(path: &Path, of_the_item: bool) {
    RENDER.with(|r| {
        let mut render = r.borrow_mut();
        let Some(render) = render.as_mut() else {
            return;
        };
        // A file outside the directory rendered into is not this
        // manifest's to keep (`--output` elsewhere, a scratch render).
        let Some(relative) = relative_to(&render.dir, path) else {
            return;
        };
        let item = if of_the_item {
            render.item.clone()
        } else {
            None
        };
        // A report file stays a report file once an item has also been
        // seen writing to it.
        let key = (relative, None);
        match render.written.get(&key) {
            Some((None, _)) => {}
            _ => {
                render.written.insert(key, (item, false));
            }
        }
    });
}

/// Record at once that `path`, in `dir`, is an artifact of the report
/// item `item`: for a file written outside a render, such as the
/// summary of a table a run writes as it ends. Returns what could not
/// be done, to be logged.
pub fn record(dir: &Path, path: &Path, item: &str) -> Result<(), String> {
    let Some(relative) = relative_to(dir, path) else {
        return Ok(());
    };
    let manifest_path = dir.join(FILE_NAME);
    let mut files: BTreeMap<Key, Owner> = read(&manifest_path)?
        .map(|stored| stored.files.iter().map(Entry::keyed).collect())
        .unwrap_or_default();
    files.insert((relative, None), (Some(item.to_string()), true));
    store(&manifest_path, files)
}

/// Write the manifest.
fn store(manifest_path: &Path, files: BTreeMap<Key, Owner>) -> Result<(), String> {
    let stored = Stored {
        version: 1,
        files: files
            .into_iter()
            .map(|((path, section), (item, run))| Entry {
                path,
                section,
                item,
                run,
            })
            .collect(),
    };
    let text = serde_json::to_string_pretty(&stored)
        .map_err(|e| format!("could not encode {FILE_NAME}: {e}"))?;
    std::fs::write(manifest_path, text + "\n")
        .map_err(|e| format!("could not write {}: {e}", manifest_path.display()))
}

/// `path` as the manifest stores it: relative to `dir`, when it is
/// inside `dir`.
fn relative_to(dir: &Path, path: &Path) -> Option<String> {
    let relative = match path.strip_prefix(dir) {
        Ok(rest) => rest.to_path_buf(),
        Err(_) => {
            // The two may name one directory in different ways (a
            // symlinked session directory, a relative and an absolute
            // spelling).
            let dir = dir.canonicalize().ok()?;
            let parent = path.parent()?.canonicalize().ok()?;
            parent.strip_prefix(&dir).ok()?.join(path.file_name()?)
        }
    };
    plain(&relative).then(|| relative.to_string_lossy().into_owned())
}

/// Whether `path` is made of plain names only: relative, and with no
/// step out of its directory.
fn plain(path: &Path) -> bool {
    let mut any = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => any = true,
            _ => return false,
        }
    }
    any
}

/// The file a stored `path` names, when it is a plain path under `dir`.
/// A manifest is a file on disk; what it lists is removed only from the
/// directory it is the manifest of.
fn contained(dir: &Path, path: &str) -> Option<PathBuf> {
    let relative = Path::new(path);
    (plain(relative) && path != FILE_NAME).then(|| dir.join(relative))
}

/// The stored manifest: `Ok(None)` when the directory has none.
fn read(manifest_path: &Path) -> Result<Option<Stored>, String> {
    let text = match std::fs::read_to_string(manifest_path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests;
