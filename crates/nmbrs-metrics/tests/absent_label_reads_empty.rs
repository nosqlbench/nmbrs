// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! SRD-40a §5.2 — a label a series does not carry reads as the empty
//! string, in a session's database as in its live store.
//!
//! Three series of one family are written through the real writer:
//! two carry a `tier` label and one does not. Each matcher is then
//! asked of the database, and its answer is held to what
//! `Matcher::matches` says of the same label sets, which is the rule
//! the in-memory tier and a report's reference series follow.
//!
//! The database is a file under the redirected `TMPDIR`
//! (`target/test-tmp`).

#![cfg(feature = "sqlite")]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use nmbrs_metrics::labels::Labels;
use nmbrs_metrics::queryapi::catalog::MetricCatalog;
use nmbrs_metrics::queryapi::sqlite::SqliteDataSource;
use nmbrs_metrics::queryapi::{MatchOp, Matcher, MetricAccess};
use nmbrs_metrics::reporters::sqlite::SqliteReporter;
use nmbrs_metrics::scheduler::Reporter;
use nmbrs_metrics::snapshot::MetricSet;

/// A directory of this test's own, removed on drop.
struct Sandbox {
    path: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "nmbrs-absent-label-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create sandbox");
        Self { path }
    }

    /// A database holding `turns_total` for the lanes `a` and `b`,
    /// which carry `tier`, and for `c`, which does not.
    fn db(&self) -> PathBuf {
        let db = self.path.join("metrics.db");
        let sealed = Instant::now();
        let mut set = MetricSet::at(sealed, Duration::from_secs(1));
        let lane = |name: &str| Labels::of("session", "s1").with("lane", name);
        set.insert_counter("turns_total", lane("a").with("tier", "1m"), 10, sealed);
        set.insert_counter("turns_total", lane("b").with("tier", "10m"), 20, sealed);
        set.insert_counter("turns_total", lane("c"), 30, sealed);
        let mut writer = SqliteReporter::new(&db).expect("open");
        writer.set_metadata("session", "s1");
        writer.report(&set);
        db
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn tier(op: MatchOp, value: &str) -> Matcher {
    Matcher {
        label: "tier".to_string(),
        op,
        value: value.to_string(),
    }
}

/// The matchers asked, each with the lanes it selects.
fn cases() -> Vec<(Matcher, &'static [&'static str])> {
    vec![
        (tier(MatchOp::Eq, ""), &["c"]),
        (tier(MatchOp::Ne, ""), &["a", "b"]),
        (tier(MatchOp::Eq, "1m"), &["a"]),
        (tier(MatchOp::Ne, "1m"), &["b", "c"]),
        (tier(MatchOp::EqRegex, "1m|"), &["a", "c"]),
        (tier(MatchOp::EqRegex, ".+"), &["a", "b"]),
        (tier(MatchOp::NeRegex, "1.*"), &["c"]),
        (tier(MatchOp::NeRegex, ".*"), &[]),
    ]
}

fn lanes_of<'a>(label_sets: impl Iterator<Item = &'a [(String, String)]>) -> Vec<String> {
    let mut lanes: Vec<String> = label_sets
        .map(|labels| {
            labels
                .iter()
                .find(|(k, _)| k == "lane")
                .map(|(_, v)| v.clone())
                .expect("every series has a lane")
        })
        .collect();
    lanes.sort();
    lanes
}

#[test]
fn a_matcher_reads_an_absent_label_as_empty_when_it_selects_samples() {
    let sb = Sandbox::new("samples");
    let source = SqliteDataSource::open(sb.db()).expect("open");
    let all = source
        .select_range(&[Matcher::eq("__name__", "turns_total")], 0, i64::MAX)
        .expect("select all");
    assert_eq!(all.series().len(), 3);

    for (matcher, want) in cases() {
        let got = source
            .select_range(
                &[Matcher::eq("__name__", "turns_total"), matcher.clone()],
                0,
                i64::MAX,
            )
            .unwrap_or_else(|e| panic!("{matcher:?}: {e:?}"));
        assert_eq!(
            lanes_of(got.series().iter().map(|s| s.labels.as_slice())),
            want,
            "{matcher:?}"
        );
        // The same answer the in-memory rule gives of each series.
        let by_rule = lanes_of(
            all.series()
                .iter()
                .filter(|s| matcher.matches(&s.labels))
                .map(|s| s.labels.as_slice()),
        );
        assert_eq!(by_rule, want, "{matcher:?} by Matcher::matches");
    }
}

#[test]
fn a_matcher_reads_an_absent_label_as_empty_when_it_lists_series() {
    let sb = Sandbox::new("series");
    let source = SqliteDataSource::open(sb.db()).expect("open");
    for (matcher, want) in cases() {
        // With the family named, and without.
        for named in [true, false] {
            let mut matchers = vec![matcher.clone()];
            if named {
                matchers.insert(0, Matcher::eq("__name__", "turns_total"));
            }
            let listed = source
                .series(&matchers)
                .unwrap_or_else(|e| panic!("{matcher:?} (family named: {named}): {e:?}"));
            assert_eq!(
                lanes_of(listed.iter().map(|l| l.as_slice())),
                want,
                "{matcher:?} (family named: {named})"
            );
        }
    }
}
