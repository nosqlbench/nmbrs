// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Opening a tail (SRD-117 §3.3 to §3.6): wait for the log to exist,
//! work out how it stamps its lines, check the file order against
//! those stamps, and find where reading starts.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use nmbrs_runtime::observer::LogLevel;

use crate::checkpoint::{Store, hash_before};
use crate::fileset::{FileEntry, FileId, FilePattern};
use crate::probe::{SAMPLE_LINES, first_offset_at_or_after, first_stamp, head_lines, last_stamp};
use crate::spec::{CheckpointMissing, Start, TailSpec, TimestampMode};
use crate::state::{Fault, TailState};
use crate::timestamp::Stamp;

/// How often a missing log is looked for.
const APPEAR_POLL: Duration = Duration::from_millis(20);

/// Where a tail starts.
#[derive(Debug)]
pub struct Opened {
    pub stamp: Option<Stamp>,
    /// The file set, in reading order.
    pub entries: Vec<FileEntry>,
    /// The file reading starts in.
    pub index: usize,
    /// The byte it starts at.
    pub offset: u64,
    /// Files before the starting one: not read, and not to be read.
    pub skipped: Vec<FileId>,
}

/// What opening needs.
pub struct Opening<'a> {
    pub spec: &'a TailSpec,
    pub pattern: &'a FilePattern,
    pub store: &'a Store,
    pub key: &'a str,
    /// When this session started, in nanoseconds since the epoch.
    pub session_start: i64,
    pub state: &'a TailState,
    pub closing: &'a AtomicBool,
}

fn fault(name: &'static str, message: String) -> Fault {
    Fault { name, message }
}

impl Opening<'_> {
    fn unreadable(&self, what: &str, e: impl std::fmt::Display) -> Fault {
        fault(
            "logfile_unreadable",
            format!("tail '{}': {what}: {e}", self.spec.name),
        )
    }

    /// Open the tail. `Ok(None)` when it was closed while waiting.
    pub fn open(&self) -> Result<Option<Opened>, Fault> {
        let Some((entries, appeared_late)) = self.await_files()? else {
            return Ok(None);
        };
        let stamp = self.establish_stamp(&entries)?;
        self.state
            .order_unverified
            .store(stamp.is_none(), Ordering::Release);
        if let Some(stamp) = &stamp {
            self.check_order(&entries, stamp)?;
        }
        // A log that did not exist when the tail opened holds nothing
        // but new lines, so `end` means its beginning.
        let start = match self.spec.start {
            Start::End if appeared_late => Start::Beginning,
            start => start,
        };
        let (index, offset) = self.start_position(start, &entries, stamp.as_ref())?;
        let skipped = entries[..index].iter().map(|e| e.id).collect();
        Ok(Some(Opened {
            stamp,
            entries,
            index,
            offset,
            skipped,
        }))
    }

    /// List the file set, waiting up to `appear_timeout` for it to
    /// hold a file. The flag says whether it had to wait.
    fn await_files(&self) -> Result<Option<(Vec<FileEntry>, bool)>, Fault> {
        let started = Instant::now();
        let mut waited = false;
        loop {
            let entries = self
                .pattern
                .list()
                .map_err(|e| fault("logfile_pattern", format!("tail '{}': {e}", self.spec.name)))?;
            if !entries.is_empty() {
                return Ok(Some((entries, waited)));
            }
            waited = true;
            if self.closing.load(Ordering::Acquire) {
                return Ok(None);
            }
            if started.elapsed() >= self.spec.appear_timeout {
                return Err(fault(
                    "logfile_missing",
                    format!(
                        "tail '{}': no file matching `{}` appeared within {:?}",
                        self.spec.name, self.spec.file, self.spec.appear_timeout
                    ),
                ));
            }
            std::thread::sleep(APPEAR_POLL);
        }
    }

    /// Work out the log's stamp format, per `timestamp:`.
    fn establish_stamp(&self, entries: &[FileEntry]) -> Result<Option<Stamp>, Fault> {
        let name = &self.spec.name;
        if self.spec.timestamp == TimestampMode::None {
            return Ok(None);
        }
        let mut sample: Vec<Vec<u8>> = Vec::new();
        for entry in entries.iter().filter(|e| e.len > 0) {
            sample = head_lines(&entry.path, SAMPLE_LINES)
                .map_err(|e| self.unreadable(&format!("reading '{}'", entry.name), e))?;
            if !sample.is_empty() {
                break;
            }
        }
        let lines: Vec<&[u8]> = sample.iter().map(Vec::as_slice).collect();

        let mut reason = String::new();
        let mut stamp = match &self.spec.timestamp {
            TimestampMode::Stated(format) => match Stamp::stated(format, &lines, self.spec.zone) {
                Ok(stamp) => Some(stamp),
                Err(e) => {
                    reason = e;
                    None
                }
            },
            _ => Stamp::infer(&lines, self.spec.zone),
        };
        if let Some(found) = &stamp {
            // The format must hold to the end of every file, not only
            // at the head of the first.
            for entry in entries.iter().filter(|e| e.len > 0) {
                let last = last_stamp(&entry.path, found)
                    .map_err(|e| self.unreadable(&format!("reading '{}'", entry.name), e))?;
                if last.is_none() {
                    reason = format!(
                        "{} is carried by the first lines, and by no line at the end of '{}'",
                        found.describe(),
                        entry.name
                    );
                    stamp = None;
                    break;
                }
            }
        }

        match (&stamp, &self.spec.timestamp) {
            (Some(found), _) => {
                nmbrs_runtime::diag!(
                    LogLevel::Info,
                    "logfile '{name}': line timestamps are {}",
                    found.describe()
                );
            }
            (None, TimestampMode::Auto) if sample.is_empty() => {
                nmbrs_runtime::diag!(
                    LogLevel::Info,
                    "logfile '{name}': the log is empty, so its line timestamps are not known and the order of its files rests on their names"
                );
            }
            (None, TimestampMode::Auto) => {
                nmbrs_runtime::diag!(
                    LogLevel::Warn,
                    "logfile '{name}': no timestamp format was recognised in the first {} line(s); the order of its files rests on their names alone. State `timestamp:` to check it, or `timestamp: none` to say there is none",
                    sample.len()
                );
            }
            (None, _) => {
                if reason.is_empty() {
                    reason = format!(
                        "no timestamp format was recognised in the first {} line(s)",
                        sample.len()
                    );
                }
                return Err(fault(
                    "logfile_timestamp",
                    format!("tail '{name}': {reason}, and `timestamp:` requires one"),
                ));
            }
        }
        Ok(stamp)
    }

    /// Check that no file starts before the file read before it ends.
    fn check_order(&self, entries: &[FileEntry], stamp: &Stamp) -> Result<(), Fault> {
        let mut previous: Option<(&FileEntry, i64)> = None;
        for entry in entries.iter().filter(|e| e.len > 0) {
            let read = |r: std::io::Result<Option<i64>>| {
                r.map_err(|e| self.unreadable(&format!("reading '{}'", entry.name), e))
            };
            let first = read(first_stamp(&entry.path, stamp))?;
            let last = read(last_stamp(&entry.path, stamp))?;
            if let (Some((earlier, ended)), Some(first)) = (previous, first)
                && first < ended
            {
                return Err(out_of_order(
                    self.spec,
                    &earlier.name,
                    ended,
                    &entry.name,
                    first,
                ));
            }
            if let Some(last) = last {
                previous = Some((entry, last));
            }
        }
        Ok(())
    }

    /// The file index and byte offset `start` means.
    fn start_position(
        &self,
        start: Start,
        entries: &[FileEntry],
        stamp: Option<&Stamp>,
    ) -> Result<(usize, u64), Fault> {
        let last = entries.len() - 1;
        match start {
            Start::End => Ok((last, entries[last].len)),
            Start::Beginning => Ok((0, 0)),
            Start::Newest => Ok((last, 0)),
            Start::Session => {
                let Some(stamp) = stamp else {
                    return Err(fault(
                        "logfile_timestamp",
                        format!(
                            "tail '{}': `start: session` reads from the first line stamped at or after the session's start, and the log's timestamp format is not known",
                            self.spec.name
                        ),
                    ));
                };
                for (index, entry) in entries.iter().enumerate() {
                    let reading = |e| self.unreadable(&format!("reading '{}'", entry.name), e);
                    let ends = last_stamp(&entry.path, stamp).map_err(reading)?;
                    if ends.is_some_and(|at| at >= self.session_start) {
                        let offset =
                            first_offset_at_or_after(&entry.path, stamp, self.session_start)
                                .map_err(reading)?;
                        return Ok((index, offset));
                    }
                }
                Ok((last, entries[last].len))
            }
            Start::Checkpoint => self.resume_position(entries, stamp),
        }
    }

    /// Resume from the recorded position, or do what
    /// `checkpoint_missing:` says when it cannot be trusted.
    fn resume_position(
        &self,
        entries: &[FileEntry],
        stamp: Option<&Stamp>,
    ) -> Result<(usize, u64), Fault> {
        let name = &self.spec.name;
        let position = self
            .store
            .load(self.key)
            .map_err(|e| fault("logfile_unreadable", format!("tail '{name}': {e}")))?;
        let problem = match position {
            None => "no position was recorded for this tail".to_string(),
            Some(position) => match entries.iter().position(|e| e.id == position.id) {
                None => format!(
                    "the file the position names ('{}') is no longer in the set",
                    position.file
                ),
                Some(index) => {
                    let entry = &entries[index];
                    let hash = std::fs::File::open(&entry.path)
                        .and_then(|mut file| hash_before(&mut file, position.offset));
                    match hash {
                        Ok(hash) if hash == position.hash && position.offset <= entry.len => {
                            return Ok((index, position.offset));
                        }
                        Ok(_) => format!(
                            "'{}' no longer holds what was read at offset {}; it was rewritten or replaced",
                            entry.name, position.offset
                        ),
                        Err(e) => {
                            format!("'{}' could not be read at the position: {e}", entry.name)
                        }
                    }
                }
            },
        };
        match self.spec.checkpoint_missing {
            CheckpointMissing::Error => Err(fault(
                "logfile_checkpoint_missing",
                format!(
                    "tail '{name}': `start: checkpoint`, and {problem}. `checkpoint_missing:` says where to start instead"
                ),
            )),
            CheckpointMissing::Start(instead) => {
                nmbrs_runtime::diag!(
                    LogLevel::Warn,
                    "logfile '{name}': `start: checkpoint`, and {problem}; starting at `{instead:?}` as `checkpoint_missing:` says"
                );
                self.start_position(instead, entries, stamp)
            }
        }
    }
}

/// The fault for two files whose stamps contradict the reading order.
pub fn out_of_order(spec: &TailSpec, earlier: &str, ended: i64, later: &str, starts: i64) -> Fault {
    let order = match spec.order {
        crate::fileset::Order::Ascending => "ascending",
        crate::fileset::Order::Descending => "descending",
    };
    fault(
        "logfile_order",
        format!(
            "tail '{}': with `order: {order}`, '{earlier}' is read before '{later}', but '{earlier}' ends at {} and '{later}' starts earlier, at {}. The files are not in the order their names give",
            spec.name,
            rfc3339(ended),
            rfc3339(starts)
        ),
    )
}

/// Nanoseconds since the epoch as an RFC 3339 UTC time.
pub fn rfc3339(ns: i64) -> String {
    let seconds = ns.div_euclid(1_000_000_000);
    let millis = ns.rem_euclid(1_000_000_000) / 1_000_000;
    let days = seconds.div_euclid(86_400);
    let of_day = seconds.rem_euclid(86_400);
    // Civil date from days since the epoch.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        of_day / 3600,
        (of_day / 60) % 60,
        of_day % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nanoseconds_print_as_an_rfc3339_time() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            rfc3339(1_796_306_875_123_000_000),
            "2026-12-03T14:07:55.123Z"
        );
        assert_eq!(rfc3339(951_782_400_000_000_000), "2000-02-29T00:00:00.000Z");
    }
}
