// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! What the reader publishes and ops read (SRD-117 §9.3).
//!
//! The reader thread is the only writer. Ops and the metrics capture
//! read. Nothing here takes a lock on the reader's path or an op's
//! path: counts are atomics, a rule's latest match is one swapped
//! pointer, and an awaited rule's matches sit in a ring of swapped
//! pointers indexed by match ordinal.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};

use arc_swap::{ArcSwap, ArcSwapOption};
use nmbrs_metrics::instruments::histogram::Histogram;
use nmbrs_metrics::labels::Labels;

use crate::pattern::{FieldType, Val};
use crate::rule::{RecordKind, Rule};

/// One match of a rule.
#[derive(Debug)]
pub struct MatchRecord {
    /// The match's ordinal for its rule, from 1.
    pub seq: u64,
    /// The line's own timestamp, when the log's format is known.
    pub at: Option<i64>,
    /// When the reader read the line.
    pub seen_at: i64,
    pub vals: Vec<Val>,
    /// The line, when the rule keeps it.
    pub line: Option<String>,
}

/// A rule's count and latest match, published together so the latest
/// always belongs to a match the count includes.
#[derive(Debug, Default)]
pub struct Published {
    pub count: u64,
    pub latest: Option<Arc<MatchRecord>>,
}

/// An awaited match was overwritten before it was consumed.
#[derive(Debug, PartialEq, Eq)]
pub struct Overrun {
    /// How many matches were lost to this consumer.
    pub dropped: u64,
}

/// The unconsumed matches of an awaited rule: a ring indexed by match
/// ordinal. The reader overwrites the oldest slot. A consumer that
/// finds its next ordinal overwritten has been overrun.
pub struct Ring {
    slots: Vec<ArcSwapOption<MatchRecord>>,
    /// The ordinal of the newest match in the ring.
    published: AtomicU64,
    /// Wakes `await:` ops when matches arrive.
    pub arrived: tokio::sync::Notify,
}

impl Ring {
    pub fn new(capacity: usize) -> Self {
        Self {
            slots: (0..capacity.max(1))
                .map(|_| ArcSwapOption::empty())
                .collect(),
            published: AtomicU64::new(0),
            arrived: tokio::sync::Notify::new(),
        }
    }

    /// The ordinal of the newest match.
    pub fn published(&self) -> u64 {
        self.published.load(Ordering::Acquire)
    }

    /// Add a match. Reader thread only.
    pub fn push(&self, record: Arc<MatchRecord>) {
        let seq = record.seq;
        self.slots[(seq % self.slots.len() as u64) as usize].store(Some(record));
        self.published.store(seq, Ordering::Release);
    }

    /// Consume the match at `cursor`, which holds the next ordinal its
    /// consumers want, and advance it. `Ok(None)` when that match has
    /// not arrived. Shared by an op's fibers: each match goes to one.
    pub fn take(&self, cursor: &AtomicU64) -> Result<Option<Arc<MatchRecord>>, Overrun> {
        let capacity = self.slots.len() as u64;
        loop {
            let next = cursor.load(Ordering::Acquire);
            let published = self.published();
            if next > published {
                return Ok(None);
            }
            if published - next >= capacity {
                let oldest = published - capacity + 1;
                if cursor
                    .compare_exchange(next, oldest, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    return Err(Overrun {
                        dropped: oldest - next,
                    });
                }
                continue;
            }
            if cursor
                .compare_exchange(next, next + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                continue;
            }
            return match self.slots[(next % capacity) as usize].load_full() {
                Some(record) if record.seq == next => Ok(Some(record)),
                // Overwritten between the check and the read.
                _ => Err(Overrun { dropped: 1 }),
            };
        }
    }
}

/// A per-match instrument a rule's `record:` asked for.
pub struct Recorder {
    /// Index of the field among the rule's fields.
    pub field: usize,
    pub kind: RecordKind,
    /// The instrument's family: `logfile_<rule>_<field>`.
    pub family: String,
    pub histogram: Histogram,
    /// The latest value's bits, for a gauge.
    gauge: AtomicU64,
    gauge_set: AtomicBool,
    pub counter: AtomicU64,
}

impl Recorder {
    /// Record one match's value. A histogram takes whole numbers, so a
    /// fractional value is rounded and a negative one recorded as 0.
    pub fn record(&self, value: &Val) {
        let Some(number) = value.as_f64() else {
            return;
        };
        match self.kind {
            RecordKind::Histogram => self.histogram.record(number.round().max(0.0) as u64),
            RecordKind::Gauge => {
                self.gauge.store(number.to_bits(), Ordering::Release);
                self.gauge_set.store(true, Ordering::Release);
            }
            RecordKind::Counter => {
                if let Val::U64(n) = value {
                    self.counter.fetch_add(*n, Ordering::Relaxed);
                }
            }
        }
    }

    /// The gauge's value, once a match has set it.
    pub fn gauge(&self) -> Option<f64> {
        self.gauge_set
            .load(Ordering::Acquire)
            .then(|| f64::from_bits(self.gauge.load(Ordering::Acquire)))
    }
}

/// One rule's published state.
pub struct RuleState {
    pub name: String,
    pub fields: Vec<(String, FieldType)>,
    pub keep_line: bool,
    published: ArcSwap<Published>,
    /// Present when some op awaits the rule.
    pub ring: Option<Ring>,
    /// One per field: values that failed to parse as the field's type.
    pub field_errors: Vec<AtomicU64>,
    /// Matches stamped earlier than the match before.
    pub regressions: AtomicU64,
    /// Awaited matches lost to a consumer.
    pub dropped: AtomicU64,
    pub recorders: Vec<Recorder>,
    /// How long each `await:` cycle waited, in nanoseconds.
    pub await_wait: Histogram,
}

impl RuleState {
    fn new(log: &str, rule: &Rule, awaited: bool, backlog: usize) -> Self {
        let labels = |family: &str| {
            Labels::of("name", family)
                .with("log", log)
                .with("rule", rule.name.as_str())
        };
        Self {
            name: rule.name.clone(),
            fields: rule.fields.clone(),
            keep_line: rule.keep_line,
            published: ArcSwap::from_pointee(Published::default()),
            ring: awaited.then(|| Ring::new(backlog)),
            field_errors: rule.fields.iter().map(|_| AtomicU64::new(0)).collect(),
            regressions: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            recorders: rule
                .record
                .iter()
                .map(|(field, kind)| {
                    let family = format!("logfile_{}_{}", rule.name, rule.fields[*field].0);
                    Recorder {
                        field: *field,
                        kind: *kind,
                        histogram: Histogram::new(labels(&family)),
                        family,
                        gauge: AtomicU64::new(0),
                        gauge_set: AtomicBool::new(false),
                        counter: AtomicU64::new(0),
                    }
                })
                .collect(),
            await_wait: Histogram::new(labels("logfile_await_wait")),
        }
    }

    /// The rule's count and latest match.
    pub fn published(&self) -> Arc<Published> {
        self.published.load_full()
    }

    /// Publish a new count and latest match. Reader thread only.
    pub fn publish(&self, published: Published) {
        self.published.store(Arc::new(published));
    }
}

/// The counters of one file of the set.
pub struct FileCounters {
    pub name: String,
    pub lines: AtomicU64,
    pub bytes: AtomicU64,
    /// One per rule.
    pub matches: Vec<AtomicU64>,
}

/// Why a tail stopped following its log. Every op on the tail fails
/// with it from then on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    /// The error name of SRD-117 §8.
    pub name: &'static str,
    pub message: String,
}

/// `logfile_lag` when no line's timestamp has been read.
pub const NO_LAG: i64 = i64::MIN;

/// Everything a tail publishes.
pub struct TailState {
    pub name: String,
    pub rules: Vec<RuleState>,
    index: HashMap<String, usize>,
    pub lines: AtomicU64,
    pub bytes: AtomicU64,
    pub lag_bytes: AtomicU64,
    /// The reader's clock minus the last line's timestamp, or [`NO_LAG`].
    pub lag_ns: AtomicI64,
    pub files: AtomicU64,
    pub rotations: AtomicU64,
    pub order_unverified: AtomicBool,
    pub oversize_lines: AtomicU64,
    pub partial_lines: AtomicU64,
    pub truncations: AtomicU64,
    pub missed_notifications: AtomicU64,
    /// The change mechanism in force.
    watch_kind: ArcSwap<&'static str>,
    /// Counters per file, in the order the files were opened.
    per_file: ArcSwap<Vec<Arc<FileCounters>>>,
    fault: ArcSwapOption<Fault>,
    /// Set once the tail has found its starting position.
    following: AtomicBool,
    /// Wakes anything waiting on the tail to start following or fail.
    pub changed: tokio::sync::Notify,
}

impl TailState {
    /// `awaited` names the rules some op awaits; each gets a ring of
    /// `backlog` matches.
    pub fn new(name: &str, rules: &[Rule], awaited: &[String], backlog: usize) -> Self {
        Self {
            name: name.to_string(),
            rules: rules
                .iter()
                .map(|rule| RuleState::new(name, rule, awaited.contains(&rule.name), backlog))
                .collect(),
            index: rules
                .iter()
                .enumerate()
                .map(|(i, r)| (r.name.clone(), i))
                .collect(),
            lines: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            lag_bytes: AtomicU64::new(0),
            lag_ns: AtomicI64::new(NO_LAG),
            files: AtomicU64::new(0),
            rotations: AtomicU64::new(0),
            order_unverified: AtomicBool::new(false),
            oversize_lines: AtomicU64::new(0),
            partial_lines: AtomicU64::new(0),
            truncations: AtomicU64::new(0),
            missed_notifications: AtomicU64::new(0),
            watch_kind: ArcSwap::from_pointee("poll"),
            per_file: ArcSwap::from_pointee(Vec::new()),
            fault: ArcSwapOption::empty(),
            following: AtomicBool::new(false),
            changed: tokio::sync::Notify::new(),
        }
    }

    /// The index of a rule by name.
    pub fn rule_index(&self, name: &str) -> Option<usize> {
        self.index.get(name).copied()
    }

    pub fn fault(&self) -> Option<Arc<Fault>> {
        self.fault.load_full()
    }

    /// Stop the tail with a fault. Reader thread only.
    pub fn fail(&self, fault: Fault) {
        self.fault.store(Some(Arc::new(fault)));
        self.changed.notify_waiters();
        for rule in &self.rules {
            if let Some(ring) = &rule.ring {
                ring.arrived.notify_waiters();
            }
        }
    }

    pub fn is_following(&self) -> bool {
        self.following.load(Ordering::Acquire)
    }

    pub fn set_following(&self) {
        self.following.store(true, Ordering::Release);
        self.changed.notify_waiters();
    }

    pub fn watch_kind(&self) -> &'static str {
        **self.watch_kind.load()
    }

    pub fn set_watch_kind(&self, kind: &'static str) {
        self.watch_kind.store(Arc::new(kind));
    }

    /// Start counting a file of the set. Reader thread only.
    pub fn open_file(&self, name: &str) -> Arc<FileCounters> {
        let counters = Arc::new(FileCounters {
            name: name.to_string(),
            lines: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            matches: self.rules.iter().map(|_| AtomicU64::new(0)).collect(),
        });
        let mut all = (**self.per_file.load()).clone();
        all.push(counters.clone());
        self.per_file.store(Arc::new(all));
        counters
    }

    pub fn per_file(&self) -> Arc<Vec<Arc<FileCounters>>> {
        self.per_file.load_full()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(seq: u64) -> Arc<MatchRecord> {
        Arc::new(MatchRecord {
            seq,
            at: None,
            seen_at: 0,
            vals: Vec::new(),
            line: None,
        })
    }

    #[test]
    fn a_ring_hands_each_match_to_one_consumer_in_order() {
        let ring = Ring::new(4);
        let cursor = AtomicU64::new(1);
        assert_eq!(ring.take(&cursor).unwrap().map(|r| r.seq), None);
        ring.push(record(1));
        ring.push(record(2));
        assert_eq!(ring.take(&cursor).unwrap().map(|r| r.seq), Some(1));
        assert_eq!(ring.take(&cursor).unwrap().map(|r| r.seq), Some(2));
        assert_eq!(ring.take(&cursor).unwrap().map(|r| r.seq), None);
    }

    #[test]
    fn a_consumer_that_falls_a_ring_behind_is_overrun_and_resumes_at_the_oldest() {
        let ring = Ring::new(4);
        let cursor = AtomicU64::new(1);
        for seq in 1..=10 {
            ring.push(record(seq));
        }
        assert_eq!(ring.take(&cursor).unwrap_err(), Overrun { dropped: 6 });
        let seen: Vec<u64> =
            std::iter::from_fn(|| ring.take(&cursor).unwrap().map(|r| r.seq)).collect();
        assert_eq!(seen, vec![7, 8, 9, 10]);
    }

    #[test]
    fn a_cursor_set_past_the_start_skips_earlier_matches() {
        let ring = Ring::new(8);
        for seq in 1..=3 {
            ring.push(record(seq));
        }
        let cursor = AtomicU64::new(ring.published() + 1);
        assert!(ring.take(&cursor).unwrap().is_none());
        ring.push(record(4));
        assert_eq!(ring.take(&cursor).unwrap().map(|r| r.seq), Some(4));
    }

    #[test]
    fn many_consumers_take_every_match_exactly_once() {
        let ring = Arc::new(Ring::new(4096));
        let cursor = Arc::new(AtomicU64::new(1));
        for seq in 1..=2000 {
            ring.push(record(seq));
        }
        let workers: Vec<_> = (0..8)
            .map(|_| {
                let (ring, cursor) = (ring.clone(), cursor.clone());
                std::thread::spawn(move || {
                    std::iter::from_fn(|| ring.take(&cursor).unwrap().map(|r| r.seq))
                        .collect::<Vec<u64>>()
                })
            })
            .collect();
        let mut all: Vec<u64> = workers
            .into_iter()
            .flat_map(|w| w.join().unwrap())
            .collect();
        all.sort_unstable();
        assert_eq!(all, (1..=2000).collect::<Vec<u64>>());
    }
}
