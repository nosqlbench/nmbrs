// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The reader thread (SRD-117 §3.8, §9.2, axioms LF1 and LF3).
//!
//! One thread per tail. It works in rounds: check the log, read what
//! the check found, wait. The check is the only thing it believes: an
//! `fstat` of the live file and, when one is due, a listing of the
//! directory. Where the wait gets its reason to end is the
//! [`ChangeSource`]'s business and changes nothing about what is read.
//!
//! Files are known by identity, so a rename by rotation is not a new
//! file and nothing is read twice.

use std::collections::HashSet;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use memchr::{memchr, memrchr};
use nmbrs_runtime::observer::LogLevel;

use crate::accum::Accumulator;
use crate::change::{ChangeSource, Closer, Wake};
use crate::checkpoint::Store;
use crate::fileset::{FileId, FilePattern};
use crate::opening::{Opened, Opening};
use crate::scan::Scanner;
use crate::spec::{OnTruncate, TailSpec};
use crate::state::{Fault, FileCounters, TailState};
use crate::timestamp::now_ns;

/// Guard checks in a row that find a change no notification announced
/// before the tail goes over to polling.
const MISSED_BEFORE_POLLING: u32 = 3;

/// The file being read.
struct Current {
    file: File,
    id: FileId,
    name: String,
    path: PathBuf,
    /// The next byte to read.
    pos: u64,
    counters: Arc<FileCounters>,
}

/// Everything the reader thread owns.
pub struct Reader {
    pub spec: TailSpec,
    pub pattern: FilePattern,
    pub scanner: Scanner,
    pub state: Arc<TailState>,
    pub store: Store,
    pub key: String,
    pub session_start: i64,
    pub source: Box<dyn ChangeSource>,
    /// Why notification was not used, when `watch: auto` fell back.
    pub source_reason: Option<String>,
    /// The handle that ends the source's wait. Replaced when the
    /// source is.
    pub closer: Arc<Mutex<Closer>>,
    pub closing: Arc<AtomicBool>,
}

/// The reader's state once the tail is open.
struct Following {
    reader: Reader,
    acc: Accumulator,
    /// `max_line + chunk` bytes, reused for the tail's life.
    buffer: Vec<u8>,
    /// Bytes at the buffer's start that are a line not yet ended.
    carry: usize,
    /// Dropping the rest of a line that was cut at `max_line`.
    skipping: bool,
    current: Current,
    /// Files read to their end, or passed over at the start.
    done: HashSet<FileId>,
    /// The timestamp of the last stamped line read.
    last_at: Option<i64>,
    last_listing: Instant,
    last_saved: Instant,
    saved_offset: Option<(FileId, u64)>,
    missed_streak: u32,
}

impl Reader {
    /// The thread's body.
    pub fn run(self) {
        let name = self.spec.name.clone();
        let state = self.state.clone();
        let opened = Opening {
            spec: &self.spec,
            pattern: &self.pattern,
            store: &self.store,
            key: &self.key,
            session_start: self.session_start,
            state: &self.state,
            closing: &self.closing,
        }
        .open();
        let result = match opened {
            Ok(None) => return,
            Ok(Some(opened)) => Following::begin(self, opened).and_then(Following::follow),
            Err(fault) => Err(fault),
        };
        if let Err(fault) = result {
            nmbrs_runtime::diag!(
                LogLevel::Error,
                "logfile '{name}' stopped following its log: [{}] {}",
                fault.name,
                fault.message
            );
            state.fail(fault);
        }
    }
}

impl Following {
    fn unreadable(&self, what: &str, e: impl std::fmt::Display) -> Fault {
        Fault {
            name: "logfile_unreadable",
            message: format!(
                "tail '{}': {what} '{}': {e}",
                self.reader.spec.name, self.current.name
            ),
        }
    }

    /// Take up the starting position and read everything already there.
    fn begin(mut reader: Reader, opened: Opened) -> Result<Self, Fault> {
        let state = reader.state.clone();
        state
            .files
            .store(opened.entries.len() as u64, Ordering::Release);
        let first = &opened.entries[opened.index];
        let current = upkeep::open_entry(
            &reader.spec.name,
            &state,
            &reader.pattern,
            first,
            opened.offset,
        )?;
        if let Some(reason) = reader.source_reason.take() {
            nmbrs_runtime::diag!(
                LogLevel::Info,
                "logfile '{}': following by polling; {reason}",
                reader.spec.name
            );
        }
        let mut acc = Accumulator::new(state.clone(), opened.stamp);
        acc.set_file(current.counters.clone());
        let buffer = vec![0u8; reader.spec.max_line + reader.spec.chunk];
        let mut following = Self {
            reader,
            acc,
            buffer,
            carry: 0,
            skipping: false,
            current,
            done: opened.skipped.into_iter().collect(),
            last_at: None,
            last_listing: Instant::now(),
            last_saved: Instant::now(),
            saved_offset: None,
            missed_streak: 0,
        };
        following.read_available()?;
        for entry in &opened.entries[opened.index + 1..] {
            following.advance_to(entry)?;
        }
        following.rewatch();
        state.set_following();
        Ok(following)
    }

    /// The rounds: check, read, wait.
    fn follow(mut self) -> Result<(), Fault> {
        let mut wake = Wake::Hint;
        loop {
            if wake == Wake::Closed || self.reader.closing.load(Ordering::Acquire) {
                break;
            }
            let progressed = self.round()?;
            self.note_wake(wake, progressed);
            self.reader.source.observed(progressed);
            self.save_position(false);
            let limit = match self.reader.source.kind() {
                "poll" => self.reader.spec.intervals.idle,
                _ => self.reader.spec.intervals.guard,
            };
            wake = self.reader.source.wait(limit);
        }
        // A last look, so a line written just before closing is not lost.
        self.round()?;
        if self.carry > 0 {
            self.flush_partial();
        }
        self.save_position(true);
        Ok(())
    }

    /// One check of the log. `true` when it found something to read.
    fn round(&mut self) -> Result<bool, Fault> {
        let mut progressed = self.read_available()?;
        if !progressed || self.last_listing.elapsed() >= self.reader.spec.intervals.idle {
            progressed |= self.check_rotation()?;
        }
        Ok(progressed)
    }

    /// Read the current file from the kept position to its end.
    fn read_available(&mut self) -> Result<bool, Fault> {
        let length = self
            .current
            .file
            .metadata()
            .map_err(|e| self.unreadable("checking", e))?
            .len();
        if length < self.current.pos {
            self.reader
                .state
                .truncations
                .fetch_add(1, Ordering::Relaxed);
            match self.reader.spec.on_truncate {
                OnTruncate::Error => {
                    return Err(Fault {
                        name: "logfile_truncated",
                        message: format!(
                            "tail '{}': '{}' shrank from {} to {length} bytes; `on_truncate: restart` reads it again from the beginning",
                            self.reader.spec.name, self.current.name, self.current.pos
                        ),
                    });
                }
                OnTruncate::Restart => {
                    self.current.pos = 0;
                    self.carry = 0;
                    self.skipping = false;
                }
            }
        }
        let chunk = self.reader.spec.chunk;
        let mut any = false;
        loop {
            let space = &mut self.buffer[self.carry..self.carry + chunk];
            let read = self
                .current
                .file
                .read_at(space, self.current.pos)
                .map_err(|e| self.unreadable("reading", e))?;
            if read == 0 {
                break;
            }
            any = true;
            self.current.pos += read as u64;
            self.reader
                .state
                .bytes
                .fetch_add(read as u64, Ordering::Relaxed);
            self.current
                .counters
                .bytes
                .fetch_add(read as u64, Ordering::Relaxed);
            self.consume(self.carry + read);
        }
        self.reader
            .state
            .lag_bytes
            .store(length.saturating_sub(self.current.pos), Ordering::Release);
        Ok(any)
    }

    /// Scan the whole lines among the buffer's first `filled` bytes and
    /// carry the unfinished one to the buffer's start.
    fn consume(&mut self, filled: usize) {
        let mut start = 0;
        if self.skipping {
            match memchr(b'\n', &self.buffer[..filled]) {
                Some(newline) => {
                    start = newline + 1;
                    self.skipping = false;
                }
                None => {
                    self.carry = 0;
                    return;
                }
            }
        }
        let end = match memrchr(b'\n', &self.buffer[start..filled]) {
            Some(last) => {
                let end = start + last + 1;
                self.scan(start, end);
                end
            }
            None => start,
        };
        self.buffer.copy_within(end..filled, 0);
        self.carry = filled - end;

        let max_line = self.reader.spec.max_line;
        if self.carry >= max_line {
            // A line longer than can be held: match what there is of
            // it, and drop the rest as it arrives.
            self.scan(0, max_line);
            self.reader
                .state
                .oversize_lines
                .fetch_add(1, Ordering::Relaxed);
            self.carry = 0;
            self.skipping = true;
        }
    }

    /// Scan `buffer[start..end]`, which is whole lines.
    fn scan(&mut self, start: usize, end: usize) {
        self.acc.begin();
        let chunk = &self.buffer[start..end];
        let lines = self.reader.scanner.scan(chunk, &mut self.acc);
        self.acc.publish();
        self.reader.state.lines.fetch_add(lines, Ordering::Relaxed);
        self.current
            .counters
            .lines
            .fetch_add(lines, Ordering::Relaxed);

        if let Some(stamp) = self.acc.stamp() {
            let body = chunk.strip_suffix(b"\n").unwrap_or(chunk);
            let last_line = &body[memrchr(b'\n', body).map_or(0, |i| i + 1)..];
            if let Some(at) = stamp.read(last_line) {
                self.last_at = Some(at);
                self.reader
                    .state
                    .lag_ns
                    .store(now_ns() - at, Ordering::Release);
            }
        }
    }

    /// Match a final line that has no newline, as it stands.
    fn flush_partial(&mut self) {
        self.scan(0, self.carry);
        self.carry = 0;
        self.reader
            .state
            .partial_lines
            .fetch_add(1, Ordering::Relaxed);
    }
}

mod upkeep;
