// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A gauge's window statistics read from the store (SRD-42): the bare
//! name is the last value written, and `_min`, `_max`, `_mean` and
//! `_count` are the statistics of the window's observations.

use nmbrs_metrics::queryapi::sqlite::SqliteDataSource;
use nmbrs_metrics::queryapi::{Matcher, MetricAccess};
use rusqlite::{Connection, params};

/// A store with one gauge, `depth`, holding two samples: one written
/// with its window's statistics, and one written before gauges kept
/// them.
fn store() -> SqliteDataSource {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE metric_family (
            id INTEGER PRIMARY KEY, name TEXT NOT NULL, type TEXT NOT NULL,
            unit TEXT, help TEXT, UNIQUE(name, type));
         CREATE TABLE metric_instance (
            id INTEGER PRIMARY KEY, family_id INTEGER NOT NULL,
            spec TEXT NOT NULL UNIQUE);
         CREATE TABLE instance_label (
            instance_id INTEGER NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL,
            PRIMARY KEY (instance_id, key));
         CREATE TABLE sample_value (
            instance_id INTEGER NOT NULL, timestamp_ms INTEGER NOT NULL,
            interval_ms INTEGER NOT NULL, count INTEGER, sum REAL, min REAL, max REAL,
            mean REAL, stddev REAL, p50 REAL, p75 REAL, p90 REAL, p95 REAL,
            p98 REAL, p99 REAL, p999 REAL);
         INSERT INTO metric_family (id, name, type) VALUES (1, 'depth', 'gauge');
         INSERT INTO metric_instance (id, family_id, spec) VALUES (1, 1, 'depth{}');
         INSERT INTO instance_label VALUES (1, '__name__', 'depth');",
    )
    .unwrap();
    // Before the statistics were kept: the value alone.
    conn.execute(
        "INSERT INTO sample_value (instance_id, timestamp_ms, interval_ms, mean) \
         VALUES (1, 1000, 1000, 4.0)",
        [],
    )
    .unwrap();
    // Four observations (3, 9, 1, 5), of which 5 was the last.
    conn.execute(
        "INSERT INTO sample_value \
         (instance_id, timestamp_ms, interval_ms, mean, min, max, sum, count) \
         VALUES (1, 2000, 1000, ?1, ?2, ?3, ?4, ?5)",
        params![5.0, 1.0, 9.0, 18.0, 4],
    )
    .unwrap();
    SqliteDataSource::from_connection(conn).unwrap()
}

/// The values of the two samples under `name`, oldest first.
fn read(name: &str) -> Vec<f64> {
    let got = store()
        .select_range(&[Matcher::eq("__name__", name)], 0, 5000)
        .unwrap()
        .into_series();
    assert_eq!(got.len(), 1, "{name}: {got:?}");
    got[0].samples.iter().map(|s| s.value).collect()
}

/// The bare name is the last value written, whatever the window held.
#[test]
fn the_bare_name_is_the_last_value() {
    assert_eq!(read("depth"), vec![4.0, 5.0]);
}

#[test]
fn the_statistics_are_read_by_suffix() {
    assert_eq!(read("depth_min")[1], 1.0);
    assert_eq!(read("depth_max")[1], 9.0);
    assert_eq!(read("depth_mean")[1], 4.5);
    assert_eq!(read("depth_count")[1], 4.0);
}

/// A sample written before the statistics were kept reads as its
/// value under each of them.
#[test]
fn an_older_sample_reads_as_its_value() {
    for name in ["depth_min", "depth_max", "depth_mean"] {
        assert_eq!(read(name)[0], 4.0, "{name}");
    }
}
