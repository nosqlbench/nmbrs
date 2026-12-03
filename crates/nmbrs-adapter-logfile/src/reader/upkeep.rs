// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The reader's upkeep between reads (SRD-117 §3.6, §3.8): moving on
//! through a rotated set, keeping the change source pointed at the
//! live file, guarding against notifications that do not arrive, and
//! recording the position.

use std::fs::File;
use std::sync::atomic::Ordering;
use std::time::Instant;

use nmbrs_runtime::observer::LogLevel;

use super::{Current, Following, MISSED_BEFORE_POLLING};
use crate::change::{PollSource, Wake};
use crate::checkpoint::{Position, hash_before};
use crate::fileset::{FileEntry, FileId, FilePattern};
use crate::opening::out_of_order;
use crate::probe::first_stamp;
use crate::state::{Fault, TailState};

impl Following {
    /// List the file set and move on to any file after the current one.
    pub(super) fn check_rotation(&mut self) -> Result<bool, Fault> {
        self.last_listing = Instant::now();
        let name = self.reader.spec.name.clone();
        let entries = self.reader.pattern.list().map_err(|e| Fault {
            name: "logfile_pattern",
            message: format!("tail '{name}': {e}"),
        })?;
        self.reader
            .state
            .files
            .store(entries.len() as u64, Ordering::Release);

        let here = entries.iter().position(|e| e.id == self.current.id);
        let mut later: Vec<FileEntry> = Vec::new();
        for (index, entry) in entries.iter().enumerate() {
            if entry.id == self.current.id || self.done.contains(&entry.id) {
                continue;
            }
            let after = match here {
                Some(here) => index > here,
                // The current file is gone from the set. A file of the
                // same name is its replacement.
                None => self
                    .reader
                    .pattern
                    .name_order(&entry.name, &self.current.name)
                    .is_some_and(|order| order != std::cmp::Ordering::Less),
            };
            if !after {
                return Err(Fault {
                    name: "logfile_order",
                    message: format!(
                        "tail '{name}': '{}' joined the set and is read before '{}', which is already being read; it holds lines that should have been read earlier",
                        entry.name, self.current.name
                    ),
                });
            }
            later.push(entry.clone());
        }
        if later.is_empty() {
            return Ok(false);
        }
        for entry in &later {
            self.advance_to(entry)?;
        }
        self.reader
            .state
            .rotations
            .fetch_add(later.len() as u64, Ordering::Relaxed);
        self.rewatch();
        Ok(true)
    }

    /// Finish the current file and read `entry` from its beginning.
    pub(super) fn advance_to(&mut self, entry: &FileEntry) -> Result<(), Fault> {
        self.read_available()?;
        if self.carry > 0 {
            self.flush_partial();
        }
        self.skipping = false;
        self.done.insert(self.current.id);

        if let (Some(stamp), Some(ended)) = (self.acc.stamp(), self.last_at) {
            let starts = first_stamp(&entry.path, stamp)
                .map_err(|e| self.unreadable(&format!("reading '{}' after", entry.name), e))?;
            if let Some(starts) = starts
                && starts < ended
            {
                return Err(out_of_order(
                    &self.reader.spec,
                    &self.current.name,
                    ended,
                    &entry.name,
                    starts,
                ));
            }
        }
        self.current = open_entry(
            &self.reader.spec.name,
            &self.reader.state,
            &self.reader.pattern,
            entry,
            0,
        )?;
        self.acc.set_file(self.current.counters.clone());
        self.read_available()?;
        Ok(())
    }

    /// Point the change source at the directory and the live file. A
    /// source that cannot watch them is replaced by polling.
    pub(super) fn rewatch(&mut self) {
        let watched = self
            .reader
            .source
            .watch(self.reader.pattern.dir(), Some(&self.current.path));
        if let Err(e) = watched {
            self.use_polling(&format!(
                "{} could not watch the log: {e}",
                self.reader.source.kind()
            ));
        }
        self.reader.state.set_watch_kind(self.reader.source.kind());
    }

    /// Replace the change source with polling, for the tail's life.
    fn use_polling(&mut self, reason: &str) {
        let intervals = self.reader.spec.intervals;
        self.reader.source = Box::new(PollSource::new(intervals.busy, intervals.idle));
        *self.reader.closer.lock().unwrap_or_else(|e| e.into_inner()) = self.reader.source.closer();
        self.reader.state.set_watch_kind("poll");
        nmbrs_runtime::diag!(
            LogLevel::Warn,
            "logfile '{}': following by polling from here on; {reason}",
            self.reader.spec.name
        );
    }

    /// Guard against notifications that do not arrive: a timed check
    /// that finds a change no notification announced is counted, and
    /// several in a row end the use of notification.
    pub(super) fn note_wake(&mut self, wake: Wake, progressed: bool) {
        if matches!(self.reader.source.kind(), "poll" | "scripted") {
            return;
        }
        match wake {
            Wake::Hint => self.missed_streak = 0,
            Wake::Elapsed if progressed => {
                self.reader
                    .state
                    .missed_notifications
                    .fetch_add(1, Ordering::Relaxed);
                self.missed_streak += 1;
                if self.missed_streak >= MISSED_BEFORE_POLLING {
                    self.use_polling(&format!(
                        "{MISSED_BEFORE_POLLING} checks in a row found changes that no {} notification announced",
                        self.reader.source.kind()
                    ));
                }
            }
            _ => {}
        }
    }

    /// Record where the tail has read to, when it is due or `force`d.
    pub(super) fn save_position(&mut self, force: bool) {
        let offset = self.current.pos - self.carry as u64;
        let here = Some((self.current.id, offset));
        if here == self.saved_offset
            || (!force && self.last_saved.elapsed() < self.reader.spec.checkpoint_interval)
        {
            return;
        }
        self.last_saved = Instant::now();
        let saved = hash_before(&mut self.current.file, offset)
            .map_err(|e| format!("hashing '{}': {e}", self.current.name))
            .and_then(|hash| {
                self.reader.store.save(&Position {
                    key: self.reader.key.clone(),
                    file: self.current.name.clone(),
                    id: self.current.id,
                    offset,
                    last_at: self.last_at,
                    hash,
                })
            });
        match saved {
            Ok(()) => self.saved_offset = here,
            Err(e) => nmbrs_runtime::diag!(
                LogLevel::Warn,
                "logfile '{}': its position was not recorded: {e}",
                self.reader.spec.name
            ),
        }
    }
}

/// Open a file of the set at `offset`.
///
/// A file is opened by its path, and rotation can rename it between
/// the listing that found it and the open. The opened file's identity
/// is therefore checked, and on a mismatch the file is found again by
/// identity under its new name.
pub(super) fn open_entry(
    tail: &str,
    state: &TailState,
    pattern: &FilePattern,
    entry: &FileEntry,
    offset: u64,
) -> Result<Current, Fault> {
    let unreadable = |what: String| Fault {
        name: "logfile_unreadable",
        message: format!("tail '{tail}': {what}"),
    };
    let mut path = entry.path.clone();
    let mut name = entry.name.clone();
    for _ in 0..4 {
        let opened = File::open(&path).and_then(|f| f.metadata().map(|m| (f, FileId::of(&m))));
        match opened {
            Ok((file, id)) if id == entry.id => {
                return Ok(Current {
                    file,
                    id,
                    counters: state.open_file(&name),
                    name,
                    path,
                    pos: offset,
                });
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(unreadable(format!("opening '{}': {e}", path.display()))),
        }
        let renamed = pattern
            .list()
            .map_err(|e| Fault {
                name: "logfile_pattern",
                message: format!("tail '{tail}': {e}"),
            })?
            .into_iter()
            .find(|e| e.id == entry.id);
        match renamed {
            Some(found) => {
                path = found.path;
                name = found.name;
            }
            None => break,
        }
    }
    Err(unreadable(format!(
        "'{}' was removed or replaced before it could be read",
        entry.name
    )))
}
