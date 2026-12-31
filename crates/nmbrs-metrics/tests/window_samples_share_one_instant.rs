// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! SRD-40a §2.4 — a window's samples are at one instant.
//!
//! Every sample one reporting window writes to the store carries the
//! instant the window was sealed, so the series the window recorded
//! meet there when one expression reads two of them. The store used
//! to read the clock for each row, which left the rows of one window
//! a few milliseconds apart.
//!
//! Written through the real writer to a file under the redirected
//! `TMPDIR` (`target/test-tmp`), and read back from the sample table
//! itself so that every row is looked at.

#![cfg(feature = "sqlite")]

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use nmbrs_metrics::labels::Labels;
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
            "nmbrs-window-instant-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create sandbox");
        Self { path }
    }

    fn db(&self) -> PathBuf {
        self.path.join("metrics.db")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// How many series of each kind a window holds. Enough rows that
/// writing them takes longer than a millisecond.
const SERIES: usize = 400;

/// One window sealed at `sealed`: a counter, a gauge and a timer for
/// each of [`SERIES`] label sets.
fn window(sealed: Instant, round: u64) -> MetricSet {
    let mut set = MetricSet::at(sealed, Duration::from_secs(30));
    for n in 0..SERIES {
        let labels = Labels::of("session", "s1").with("slot", n.to_string());
        set.insert_counter("turns_total", labels.clone(), round * 10, sealed);
        set.insert_gauge("depth", labels.clone(), round as f64, sealed);
        let mut timer = hdrhistogram::Histogram::new_with_bounds(1, 3_600_000_000_000, 3).unwrap();
        timer.record(1_000_000 * round).unwrap();
        set.insert_histogram("service_time", labels, timer, sealed);
    }
    set
}

/// Every sample time the store holds, over every row it wrote.
fn sample_times(db: &std::path::Path) -> BTreeSet<i64> {
    let conn = rusqlite::Connection::open(db).expect("open the store to read");
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM sample_value", [], |r| r.get(0))
        .expect("count");
    assert!(
        rows >= 3 * SERIES as i64,
        "expected a row for every series of the window, got {rows}"
    );
    let mut stmt = conn
        .prepare("SELECT DISTINCT timestamp_ms FROM sample_value")
        .expect("prepare");
    stmt.query_map([], |r| r.get::<_, i64>(0))
        .expect("query")
        .map(|t| t.expect("row"))
        .collect()
}

#[test]
fn every_sample_of_a_window_carries_the_windows_instant() {
    let sb = Sandbox::new("one");
    let db = sb.db();
    {
        let mut writer = SqliteReporter::new(&db).expect("open");
        writer.set_metadata("session", "s1");
        writer.report(&window(Instant::now(), 1));
    }
    let times = sample_times(&db);
    assert_eq!(times.len(), 1, "one window, one instant: {times:?}");
}

#[test]
fn two_windows_are_two_instants_the_time_between_their_seals_apart() {
    let sb = Sandbox::new("two");
    let db = sb.db();
    let first = Instant::now();
    let second = first + Duration::from_secs(30);
    {
        let mut writer = SqliteReporter::new(&db).expect("open");
        writer.set_metadata("session", "s1");
        writer.report(&window(first, 1));
        writer.report(&window(second, 2));
    }
    let times: Vec<i64> = sample_times(&db).into_iter().collect();
    assert_eq!(times.len(), 2, "two windows, two instants: {times:?}");
    // The time is when the window was sealed, not when it was written:
    // both were written within this test's few milliseconds.
    assert_eq!(times[1] - times[0], 30_000, "{times:?}");
}
