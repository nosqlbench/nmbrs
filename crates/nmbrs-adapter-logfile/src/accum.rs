// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! What the reader does with a match (SRD-117 §5.2, last paragraph).
//!
//! A match does the work its rule asked for and no more: a count
//! always; an instrument record per `record:` entry; a ring entry only
//! when some op awaits the rule; a copy of the line only with
//! `keep_line`. A rule's latest match is published once per chunk, not
//! once per match, so a rule that matches every line costs no
//! allocation per line.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::pattern::Val;
use crate::scan::Sink;
use crate::state::{FileCounters, MatchRecord, Published, TailState};
use crate::timestamp::{Stamp, now_ns};

/// A rule's latest match within the chunk being scanned.
enum Latest {
    /// Already built, because it went into the ring.
    Record(Arc<MatchRecord>),
    /// Not yet built: only the last one of a chunk is.
    Parts {
        at: Option<i64>,
        vals: Vec<Val>,
        line: Option<String>,
    },
}

/// One rule's running state on the reader thread.
#[derive(Default)]
struct Local {
    /// Matches so far, published or not.
    count: u64,
    latest: Option<Latest>,
    /// The timestamp of the previous match, for the regression count.
    previous_at: Option<i64>,
}

/// Receives a scan's matches and publishes them at the chunk's end.
pub struct Accumulator {
    state: Arc<TailState>,
    stamp: Option<Stamp>,
    /// The counters of the file being read.
    file: Option<Arc<FileCounters>>,
    locals: Vec<Local>,
    /// Rules that matched in the chunk being scanned.
    touched: Vec<usize>,
    /// The reader's clock for the chunk being scanned.
    seen_at: i64,
}

impl Accumulator {
    pub fn new(state: Arc<TailState>, stamp: Option<Stamp>) -> Self {
        let locals = state.rules.iter().map(|_| Local::default()).collect();
        Self {
            state,
            stamp,
            file: None,
            locals,
            touched: Vec::new(),
            seen_at: 0,
        }
    }

    pub fn stamp(&self) -> Option<&Stamp> {
        self.stamp.as_ref()
    }

    /// Matches from here on came from this file.
    pub fn set_file(&mut self, counters: Arc<FileCounters>) {
        self.file = Some(counters);
    }

    /// Mark the start of a chunk.
    pub fn begin(&mut self) {
        self.seen_at = now_ns();
    }

    /// Publish what the chunk found and wake anything awaiting it.
    pub fn publish(&mut self) {
        for rule in self.touched.drain(..) {
            let local = &mut self.locals[rule];
            let state = &self.state.rules[rule];
            let latest = match local.latest.take() {
                Some(Latest::Record(record)) => Some(record),
                Some(Latest::Parts { at, vals, line }) => Some(Arc::new(MatchRecord {
                    seq: local.count,
                    at,
                    seen_at: self.seen_at,
                    vals,
                    line,
                })),
                None => None,
            };
            state.publish(Published {
                count: local.count,
                latest,
            });
            if let Some(ring) = &state.ring {
                ring.arrived.notify_waiters();
            }
        }
    }
}

impl Sink for Accumulator {
    fn matched(&mut self, rule: usize, line: &[u8], vals: Vec<Val>) {
        let state = &self.state.rules[rule];
        let local = &mut self.locals[rule];
        local.count += 1;
        if let Some(file) = &self.file {
            file.matches[rule].fetch_add(1, Ordering::Relaxed);
        }

        let at = self.stamp.as_ref().and_then(|stamp| stamp.read(line));
        if let (Some(at), Some(previous)) = (at, local.previous_at)
            && at < previous
        {
            state.regressions.fetch_add(1, Ordering::Relaxed);
        }
        local.previous_at = at.or(local.previous_at);

        for recorder in &state.recorders {
            recorder.record(&vals[recorder.field]);
        }

        let kept = state
            .keep_line
            .then(|| String::from_utf8_lossy(line).into_owned());
        local.latest = Some(match &state.ring {
            Some(ring) => {
                let record = Arc::new(MatchRecord {
                    seq: local.count,
                    at,
                    seen_at: self.seen_at,
                    vals,
                    line: kept,
                });
                ring.push(record.clone());
                Latest::Record(record)
            }
            None => Latest::Parts {
                at,
                vals,
                line: kept,
            },
        });
        if !self.touched.contains(&rule) {
            self.touched.push(rule);
        }
    }

    fn field_error(&mut self, rule: usize, field: usize) {
        self.state.rules[rule].field_errors[field].fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rule::{RecordKind, Rule, RuleForm, RuleSpec};
    use crate::scan::Scanner;
    use crate::timestamp::Zone;
    use std::sync::atomic::AtomicU64;

    fn rules() -> Vec<Rule> {
        let spec = |name: &str, form, record, keep_line| RuleSpec {
            name: name.into(),
            form,
            record,
            keep_line,
        };
        vec![
            Rule::compile(&spec(
                "flushed",
                RuleForm::Pattern("Flushed <rows:u64> rows in <ms:f64>ms".into()),
                vec![
                    ("rows".into(), RecordKind::Counter),
                    ("ms".into(), RecordKind::Gauge),
                ],
                true,
            ))
            .unwrap(),
            Rule::compile(&spec(
                "ready",
                RuleForm::Contains("ready".into()),
                Vec::new(),
                false,
            ))
            .unwrap(),
        ]
    }

    const CHUNK: &[u8] = b"2026-12-03 10:00:02 Flushed 10 rows in 1.5ms\n\
        2026-12-03 10:00:01 Flushed 20 rows in 2.5ms\n\
        2026-12-03 10:00:03 ready\n";

    fn scanned(awaited: &[String]) -> Arc<TailState> {
        let scanner = Scanner::new(rules()).unwrap();
        let state = Arc::new(TailState::new("t", scanner.rules(), awaited, 8));
        let stamp = Stamp::infer(&[CHUNK.split(|b| *b == b'\n').next().unwrap()], Zone::Utc);
        let mut acc = Accumulator::new(state.clone(), stamp);
        acc.set_file(state.open_file("app.log"));
        acc.begin();
        scanner.scan(CHUNK, &mut acc);
        assert_eq!(
            state.rules[0].published().count,
            0,
            "nothing is published mid-chunk"
        );
        acc.publish();
        state
    }

    #[test]
    fn a_chunk_publishes_each_rule_count_with_its_latest_match() {
        let state = scanned(&[]);
        let flushed = state.rules[0].published();
        assert_eq!(flushed.count, 2);
        let latest = flushed.latest.as_ref().unwrap();
        assert_eq!(latest.seq, 2);
        assert_eq!(latest.vals, vec![Val::U64(20), Val::F64(2.5)]);
        assert_eq!(
            latest.line.as_deref(),
            Some("2026-12-03 10:00:01 Flushed 20 rows in 2.5ms")
        );
        assert!(latest.at.is_some() && latest.seen_at > 0);
        let ready = state.rules[1].published();
        assert_eq!(
            (ready.count, ready.latest.as_ref().unwrap().line.clone()),
            (1, None)
        );
    }

    #[test]
    fn per_match_work_is_done_for_every_match() {
        let state = scanned(&[]);
        let flushed = &state.rules[0];
        assert_eq!(
            flushed.recorders[0].counter.load(Ordering::Relaxed),
            30,
            "the sum of rows"
        );
        assert_eq!(flushed.recorders[1].gauge(), Some(2.5), "the latest ms");
        assert_eq!(
            flushed.regressions.load(Ordering::Relaxed),
            1,
            "the second line is stamped earlier"
        );
        let per_file = state.per_file();
        assert_eq!(per_file[0].matches[0].load(Ordering::Relaxed), 2);
        assert_eq!(per_file[0].matches[1].load(Ordering::Relaxed), 1);
    }

    #[test]
    fn only_an_awaited_rule_keeps_its_matches() {
        let state = scanned(&["flushed".to_string()]);
        assert!(state.rules[1].ring.is_none());
        let ring = state.rules[0].ring.as_ref().unwrap();
        let cursor = AtomicU64::new(1);
        let seen: Vec<Vec<Val>> =
            std::iter::from_fn(|| ring.take(&cursor).unwrap().map(|r| r.vals.clone())).collect();
        assert_eq!(
            seen,
            vec![
                vec![Val::U64(10), Val::F64(1.5)],
                vec![Val::U64(20), Val::F64(2.5)]
            ]
        );
    }
}
