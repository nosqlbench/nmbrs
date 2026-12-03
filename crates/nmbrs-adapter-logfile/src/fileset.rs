// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A log as a set of files in a reading order (SRD-117 §3.2).
//!
//! `file:` is a directory followed by a pattern for the file name. The
//! files it matches are one log cut into pieces by rotation. Their
//! order comes from the pattern's decimal-digit groups: each such group
//! is an ordering key, read as an integer and compared left to right.
//! A group that took no part in a name (the unnumbered live file beside
//! its numbered copies) sorts after every group that did.

use std::cmp::Ordering;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use regex_syntax::hir::{Class, Hir, HirKind};

/// Which end of the keys is read first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    /// Lowest keys first: names stamped with a date or a sequence.
    Ascending,
    /// Highest keys first: numbered rotation, where `.1` is the newest copy.
    Descending,
}

impl Order {
    pub fn parse(text: &str) -> Result<Self, String> {
        match text {
            "ascending" => Ok(Self::Ascending),
            "descending" => Ok(Self::Descending),
            other => Err(format!(
                "`order: {other}` is not `ascending` or `descending`"
            )),
        }
    }
}

/// What a file is, whatever it is named: its device and inode. A file
/// renamed by rotation keeps its identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct FileId {
    pub dev: u64,
    pub ino: u64,
}

impl FileId {
    pub fn of(metadata: &std::fs::Metadata) -> Self {
        Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
        }
    }
}

/// One file of the set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub name: String,
    pub path: PathBuf,
    pub id: FileId,
    pub len: u64,
    /// One per digit group: its value, or `None` where the group took
    /// no part in this name.
    keys: Vec<Option<u128>>,
}

/// A compiled `file:`.
#[derive(Debug, Clone)]
pub struct FilePattern {
    source: String,
    dir: PathBuf,
    name: regex::Regex,
    /// Capture-group indices of the digit groups, left to right.
    key_groups: Vec<usize>,
    order: Order,
}

impl FilePattern {
    /// Compile `file:`. The text after the last `/` is the name
    /// pattern; what precedes it is the directory.
    pub fn parse(file: &str, order: Order) -> Result<Self, String> {
        let (dir, name) = match file.rfind('/') {
            Some(at) => (&file[..at.max(1)], &file[at + 1..]),
            None => (".", file),
        };
        if name.is_empty() {
            return Err(format!("`file: {file}` names a directory and no file"));
        }
        let hir = regex_syntax::parse(name).map_err(|e| {
            format!("`file: {file}`: the name pattern `{name}` is not a valid expression: {e}")
        })?;
        let mut key_groups = Vec::new();
        digit_groups(&hir, &mut key_groups);
        key_groups.sort_unstable();
        let compiled = regex::Regex::new(&format!("^(?:{name})$")).map_err(|e| {
            format!("`file: {file}`: the name pattern `{name}` does not compile: {e}")
        })?;
        Ok(Self {
            source: file.to_string(),
            dir: PathBuf::from(dir),
            name: compiled,
            key_groups,
            order,
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    /// The keys of a file name, or `None` when the name does not match.
    fn keys_of(&self, name: &str) -> Option<Result<Vec<Option<u128>>, String>> {
        let caps = self.name.captures(name)?;
        let keys = self
            .key_groups
            .iter()
            .map(|group| match caps.get(*group) {
                None => Ok(None),
                Some(m) if m.as_str().is_empty() => Ok(None),
                Some(m) => m.as_str().parse::<u128>().map(Some).map_err(|_| {
                    format!(
                        "`file: {}`: in '{name}' the ordering group holds '{}', which is not a decimal number that fits",
                        self.source,
                        m.as_str()
                    )
                }),
            })
            .collect();
        Some(keys)
    }

    /// Compare two key lists in the reading order.
    fn compare(&self, a: &[Option<u128>], b: &[Option<u128>]) -> Ordering {
        for (x, y) in a.iter().zip(b) {
            let step = match (x, y) {
                (Some(x), Some(y)) => match self.order {
                    Order::Ascending => x.cmp(y),
                    Order::Descending => y.cmp(x),
                },
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (None, None) => Ordering::Equal,
            };
            if step != Ordering::Equal {
                return step;
            }
        }
        Ordering::Equal
    }

    /// The file set as it stands, in reading order. A directory that
    /// does not exist yet is an empty set.
    pub fn list(&self) -> Result<Vec<FileEntry>, String> {
        let reading = match std::fs::read_dir(&self.dir) {
            Ok(reading) => reading,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(format!("listing '{}': {e}", self.dir.display())),
        };
        let mut entries = Vec::new();
        for item in reading {
            let item = item.map_err(|e| format!("listing '{}': {e}", self.dir.display()))?;
            let Some(name) = item.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let Some(keys) = self.keys_of(&name) else {
                continue;
            };
            // A file can vanish between the listing and the stat: rotation.
            let Ok(metadata) = std::fs::metadata(item.path()) else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            entries.push(FileEntry {
                name,
                path: item.path(),
                id: FileId::of(&metadata),
                len: metadata.len(),
                keys: keys?,
            });
        }
        entries.sort_by(|a, b| {
            self.compare(&a.keys, &b.keys)
                .then_with(|| a.name.cmp(&b.name))
        });
        self.check(&entries)?;
        Ok(entries)
    }

    /// Refuse a set whose order the names do not determine.
    fn check(&self, entries: &[FileEntry]) -> Result<(), String> {
        if entries.len() > 1 && self.key_groups.is_empty() {
            return Err(format!(
                "`file: {}` matches {} files ('{}', '{}', …) and has no decimal-digit group to order them by; add one, as in `(\\d+)`",
                self.source,
                entries.len(),
                entries[0].name,
                entries[1].name
            ));
        }
        for pair in entries.windows(2) {
            if self.compare(&pair[0].keys, &pair[1].keys) == Ordering::Equal {
                return Err(format!(
                    "`file: {}`: '{}' and '{}' have equal ordering keys, so their order is not determined",
                    self.source, pair[0].name, pair[1].name
                ));
            }
        }
        Ok(())
    }

    /// Where a file named `name` would sit relative to `other`, by the
    /// names alone. `None` when either name does not match.
    pub fn name_order(&self, name: &str, other: &str) -> Option<Ordering> {
        let a = self.keys_of(name)?.ok()?;
        let b = self.keys_of(other)?.ok()?;
        Some(self.compare(&a, &b))
    }
}

/// Collect the capture groups that can match only decimal digits.
/// A digit group inside another digit group is not a second key.
fn digit_groups(hir: &Hir, out: &mut Vec<usize>) {
    match hir.kind() {
        HirKind::Capture(capture) => {
            if only_digits(&capture.sub) {
                out.push(capture.index as usize);
            } else {
                digit_groups(&capture.sub, out);
            }
        }
        HirKind::Repetition(repetition) => digit_groups(&repetition.sub, out),
        HirKind::Concat(parts) | HirKind::Alternation(parts) => {
            for part in parts {
                digit_groups(part, out);
            }
        }
        HirKind::Empty | HirKind::Literal(_) | HirKind::Class(_) | HirKind::Look(_) => {}
    }
}

/// Whether an expression can match nothing but decimal digits.
fn only_digits(hir: &Hir) -> bool {
    match hir.kind() {
        HirKind::Literal(literal) => literal.0.iter().all(u8::is_ascii_digit),
        HirKind::Class(Class::Bytes(class)) => class
            .ranges()
            .iter()
            .all(|r| r.start().is_ascii_digit() && r.end().is_ascii_digit()),
        HirKind::Class(Class::Unicode(class)) => {
            let ascii = class
                .ranges()
                .iter()
                .all(|r| r.start().is_ascii_digit() && r.end().is_ascii_digit());
            ascii || is_unicode_digit_class(class)
        }
        HirKind::Capture(capture) => only_digits(&capture.sub),
        HirKind::Repetition(repetition) => only_digits(&repetition.sub),
        HirKind::Concat(parts) | HirKind::Alternation(parts) => {
            !parts.is_empty() && parts.iter().all(only_digits)
        }
        HirKind::Empty | HirKind::Look(_) => false,
    }
}

/// Whether a class is exactly `\d`.
fn is_unicode_digit_class(class: &regex_syntax::hir::ClassUnicode) -> bool {
    match regex_syntax::parse(r"\d").ok().map(|h| h.into_kind()) {
        Some(HirKind::Class(Class::Unicode(digits))) => digits == *class,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh directory under the test tmp dir holding the named
    /// files, each with one byte of content.
    fn dir_with(label: &str, names: &[&str]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nmbrs-logfile-fileset-{label}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for entry in std::fs::read_dir(&dir).unwrap() {
            std::fs::remove_file(entry.unwrap().path()).unwrap();
        }
        for name in names {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        dir
    }

    fn names(pattern: &str, order: Order, dir: &Path) -> Result<Vec<String>, String> {
        let file = format!("{}/{pattern}", dir.display());
        Ok(FilePattern::parse(&file, order)?
            .list()?
            .into_iter()
            .map(|e| e.name)
            .collect())
    }

    #[test]
    fn numbered_rotation_reads_the_highest_number_first_and_the_live_file_last() {
        let dir = dir_with(
            "rotation",
            &[
                "system.log",
                "system.log.1",
                "system.log.2",
                "system.log.10",
                "other.log",
            ],
        );
        let listed = names(r"system\.log(\.(\d+))?", Order::Descending, &dir).unwrap();
        assert_eq!(
            listed,
            vec![
                "system.log.10",
                "system.log.2",
                "system.log.1",
                "system.log"
            ]
        );
    }

    #[test]
    fn stamped_names_read_the_lowest_first_and_compare_as_numbers() {
        let dir = dir_with(
            "stamped",
            &[
                "app-20261203-9.log",
                "app-20261203-10.log",
                "app-20261202-99.log",
            ],
        );
        let listed = names(r"app-(\d{8})-(\d+)\.log", Order::Ascending, &dir).unwrap();
        assert_eq!(
            listed,
            vec![
                "app-20261202-99.log",
                "app-20261203-9.log",
                "app-20261203-10.log"
            ]
        );
    }

    #[test]
    fn a_plain_name_is_a_pattern_for_one_file() {
        let dir = dir_with("plain", &["system.log", "system.log.1"]);
        assert_eq!(
            names(r"system\.log", Order::Ascending, &dir).unwrap(),
            vec!["system.log"]
        );
    }

    #[test]
    fn several_files_with_no_digit_group_are_refused() {
        let dir = dir_with("nogroup", &["a.log", "b.log"]);
        let err = names(r"[ab]\.log", Order::Ascending, &dir).unwrap_err();
        assert!(err.contains("no decimal-digit group"), "{err}");
    }

    #[test]
    fn equal_keys_are_refused() {
        let dir = dir_with("equal", &["a.1.log", "b.1.log"]);
        let err = names(r"[ab]\.(\d+)\.log", Order::Ascending, &dir).unwrap_err();
        assert!(err.contains("equal ordering keys"), "{err}");
    }

    #[test]
    fn only_groups_that_can_match_nothing_but_digits_are_keys() {
        let p = FilePattern::parse(
            r"/x/(app|svc)-(\d+)-([0-9]{2})(-\w+)?\.log",
            Order::Ascending,
        )
        .unwrap();
        assert_eq!(p.key_groups, vec![2, 3]);
        let nested = FilePattern::parse(r"/x/log\.((\d+))", Order::Ascending).unwrap();
        assert_eq!(
            nested.key_groups,
            vec![1],
            "a digit group inside a digit group is one key"
        );
    }

    #[test]
    fn a_missing_directory_is_an_empty_set() {
        let p = FilePattern::parse("/nonexistent-nmbrs-dir/app.log", Order::Ascending).unwrap();
        assert_eq!(p.list().unwrap(), Vec::new());
    }

    #[test]
    fn a_bad_name_pattern_is_refused() {
        let err = FilePattern::parse("/x/app(.log", Order::Ascending).unwrap_err();
        assert!(err.contains("not a valid expression"), "{err}");
        let err = FilePattern::parse("/x/", Order::Ascending).unwrap_err();
        assert!(err.contains("names a directory and no file"), "{err}");
    }

    #[test]
    fn identity_survives_a_rename() {
        let dir = dir_with("rename", &["app.log"]);
        let before = names_ids(&dir);
        std::fs::rename(dir.join("app.log"), dir.join("app.log.1")).unwrap();
        assert_eq!(before, names_ids(&dir));
    }

    fn names_ids(dir: &Path) -> Vec<FileId> {
        let file = format!("{}/{}", dir.display(), r"app\.log(\.(\d+))?");
        FilePattern::parse(&file, Order::Descending)
            .unwrap()
            .list()
            .unwrap()
            .into_iter()
            .map(|e| e.id)
            .collect()
    }
}
