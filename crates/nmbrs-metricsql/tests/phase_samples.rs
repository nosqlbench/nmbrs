// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A session's series read over a phase (SRD-118 §5.1), through the
//! store backend and the evaluator.
//!
//! The store holds a host gauge sampled every 10 ms from 10 to 100,
//! and three activations: `load` from 20 to 50, and `probe` under two
//! sweep iterations, from 50 to 55 and from 70 to 100.

use nmbrs_metrics::queryapi::sqlite::SqliteDataSource;
use nmbrs_metrics::queryapi::{Matcher, MetricAccess, Series};
use nmbrs_metricsql::{EvalContext, evaluate, parse};
use rusqlite::{Connection, params};

fn instance(conn: &Connection, family: &str, kind: &str, labels: &[(&str, &str)]) -> i64 {
    conn.execute(
        "INSERT OR IGNORE INTO metric_family (name, type) VALUES (?1, ?2)",
        params![family, kind],
    )
    .unwrap();
    let family_id: i64 = conn
        .query_row(
            "SELECT id FROM metric_family WHERE name = ?1",
            params![family],
            |r| r.get(0),
        )
        .unwrap();
    let pairs: Vec<String> = labels.iter().map(|(k, v)| format!("{k}=\"{v}\"")).collect();
    conn.execute(
        "INSERT INTO metric_instance (family_id, spec, exec_id) VALUES (?1, ?2, 1)",
        params![family_id, format!("{family}{{{}}}", pairs.join(","))],
    )
    .unwrap();
    let id = conn.last_insert_rowid();
    for (key, value) in labels.iter().chain(&[("__name__", family)]) {
        conn.execute(
            "INSERT INTO instance_label (instance_id, key, value) VALUES (?1, ?2, ?3)",
            params![id, key, value],
        )
        .unwrap();
    }
    id
}

fn sample(conn: &Connection, id: i64, timestamp_ms: i64, interval_ms: i64, value: f64) {
    conn.execute(
        "INSERT INTO sample_value (instance_id, timestamp_ms, interval_ms, count, mean) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id, timestamp_ms, interval_ms, value as i64, value],
    )
    .unwrap();
}

fn store() -> SqliteDataSource {
    store_with(|_| {})
}

/// The store, with whatever `more` adds to it.
fn store_with(more: impl FnOnce(&Connection)) -> SqliteDataSource {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE metric_family (
            id INTEGER PRIMARY KEY, name TEXT NOT NULL, type TEXT NOT NULL,
            unit TEXT, help TEXT, UNIQUE(name, type));
         CREATE TABLE metric_instance (
            id INTEGER PRIMARY KEY, family_id INTEGER NOT NULL,
            spec TEXT NOT NULL UNIQUE, session TEXT NOT NULL DEFAULT '',
            exec_id INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE instance_label (
            instance_id INTEGER NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL,
            PRIMARY KEY (instance_id, key));
         CREATE TABLE sample_value (
            instance_id INTEGER NOT NULL, timestamp_ms INTEGER NOT NULL,
            interval_ms INTEGER NOT NULL, count INTEGER, sum REAL, min REAL, max REAL,
            mean REAL, stddev REAL, p50 REAL, p75 REAL, p90 REAL, p95 REAL,
            p98 REAL, p99 REAL, p999 REAL);",
    )
    .unwrap();
    // The host gauge reads its own timestamp, so a value names its sample.
    for device in ["sda", "sdb"] {
        let id = instance(
            &conn,
            "host_gauge",
            "gauge",
            &[("session", "s"), ("device", device)],
        );
        for i in 1..=10 {
            sample(&conn, id, i * 10, 10, (i * 10) as f64);
        }
    }
    let load = instance(&conn, "result_success", "counter", &[("phase", "load")]);
    sample(&conn, load, 50, 30, 7.0);
    for (round, end, took) in [("1", 55, 5), ("2", 100, 30)] {
        let id = instance(
            &conn,
            "result_success",
            "counter",
            &[("phase", "probe"), ("round", round)],
        );
        sample(&conn, id, end, took, 1.0);
    }
    // A family a phase records itself.
    let own = instance(&conn, "queue_depth", "gauge", &[("phase", "load")]);
    sample(&conn, own, 40, 10, 3.0);
    more(&conn);
    SqliteDataSource::from_connection(conn).unwrap()
}

fn label<'a>(series: &'a Series, key: &str) -> &'a str {
    series
        .labels
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
        .unwrap_or("")
}

/// The values of the one series a selector yields on device `sda`.
fn taken(matchers: &[(&str, &str)]) -> Vec<f64> {
    let mut all = vec![
        Matcher::eq("__name__", "host_gauge"),
        Matcher::eq("device", "sda"),
    ];
    all.extend(matchers.iter().map(|(k, v)| Matcher::eq(*k, *v)));
    let got = store().select_range(&all, 0, 1000).unwrap().into_series();
    assert!(got.len() <= 1, "{got:?}");
    got.first()
        .map(|s| s.samples.iter().map(|x| x.value).collect())
        .unwrap_or_default()
}

/// `load` ran from 20 to 50. Each mode counts its own samples.
#[test]
fn each_mode_counts_its_samples_toward_a_phase() {
    let over = |mode| taken(&[("phase", "load"), ("phase_samples", mode)]);
    assert_eq!(over("within"), vec![30.0, 40.0, 50.0]);
    assert_eq!(over("overlapping"), vec![30.0, 40.0, 50.0]);
    assert_eq!(over("nearest"), vec![50.0]);
    assert_eq!(over("closing"), vec![50.0]);
}

/// The first `probe` ran from 50 to 55, inside one sample's window:
/// nothing is within it, the sample that covers it overlaps it, the
/// one taken closest is 50, and the first taken once it was over is
/// 60.
#[test]
fn a_phase_shorter_than_a_sample_is_still_read() {
    let over = |mode| taken(&[("phase", "probe"), ("round", "1"), ("phase_samples", mode)]);
    assert_eq!(over("within"), Vec::<f64>::new());
    assert_eq!(over("overlapping"), vec![60.0]);
    assert_eq!(over("nearest"), vec![50.0]);
    assert_eq!(over("closing"), vec![60.0]);
}

/// A series comes back once for each activation, carrying the
/// activation's labels beside its own.
#[test]
fn a_series_is_read_once_for_each_activation() {
    let got = store()
        .select_range(
            &[
                Matcher::eq("__name__", "host_gauge"),
                Matcher::eq("phase_samples", "overlapping"),
            ],
            0,
            1000,
        )
        .unwrap()
        .into_series();
    // Two devices, three activations.
    assert_eq!(got.len(), 6);
    let second_probe: Vec<&Series> = got
        .iter()
        .filter(|s| label(s, "phase") == "probe" && label(s, "round") == "2")
        .collect();
    assert_eq!(second_probe.len(), 2);
    for series in second_probe {
        assert_eq!(label(series, "session"), "s");
        assert!(["sda", "sdb"].contains(&label(series, "device")));
        let values: Vec<f64> = series.samples.iter().map(|x| x.value).collect();
        assert_eq!(values, vec![80.0, 90.0, 100.0]);
    }
}

/// The matcher composes with a rollup and a grouping, which is how a
/// report column reads it.
#[test]
fn a_report_column_aggregates_over_the_phase() {
    let ds = store();
    let ctx = EvalContext {
        data: &ds,
        start_ms: 1000,
        end_ms: 1000,
        step_ms: 1,
        lookback_ms: None,
        query_start_ms: None,
        query_end_ms: None,
    };
    let ast = parse(
        r#"avg(avg_over_time(host_gauge{phase=~"load|probe",phase_samples="within"}[30d])) by (phase, round)"#,
    )
    .unwrap();
    let got = evaluate(&ctx, &ast).unwrap();
    let value_of = |phase: &str, round: &str| {
        got.iter()
            .find(|s| label(s, "phase") == phase && label(s, "round") == round)
            .map(|s| s.samples[0].value)
    };
    assert_eq!(value_of("load", ""), Some(40.0));
    assert_eq!(value_of("probe", "2"), Some(90.0));
    // Nothing was taken within the first probe, so it has no row.
    assert_eq!(value_of("probe", "1"), None);
}

/// A family the phase recorded itself is the phase's already: it is
/// given whole, whatever the mode, and nothing is read over the phase
/// in its place.
#[test]
fn a_phases_own_series_is_given_as_it_is() {
    let got = store()
        .select_range(
            &[
                Matcher::eq("__name__", "queue_depth"),
                Matcher::eq("phase_samples", "closing"),
            ],
            0,
            1000,
        )
        .unwrap()
        .into_series();
    assert_eq!(got.len(), 1);
    assert_eq!(label(&got[0], "phase"), "load");
    assert_eq!(got[0].samples[0].value, 3.0);
}

/// A family may be stored twice in one session: as a session-wide
/// series, and as a series a phase recorded with its own labels. They
/// are two stored series, and neither replaces the other. A read that
/// is framed by phase gives the phase's own series for that phase, and
/// the session-wide series, by time, for the phases that recorded
/// none.
#[test]
fn a_phases_own_recording_wins_over_the_sessions() {
    let conn_store = store_with(|conn| {
        let own = instance(
            conn,
            "host_gauge",
            "gauge",
            &[("session", "s"), ("device", "sda"), ("phase", "load")],
        );
        sample(conn, own, 50, 30, 777.0);
    });
    let got = conn_store
        .select_range(
            &[
                Matcher::eq("__name__", "host_gauge"),
                Matcher::eq("device", "sda"),
                Matcher::eq("phase_samples", "overlapping"),
            ],
            0,
            1000,
        )
        .unwrap()
        .into_series();
    let values = |phase: &str, round: &str| -> Vec<f64> {
        got.iter()
            .find(|s| label(s, "phase") == phase && label(s, "round") == round)
            .map(|s| s.samples.iter().map(|x| x.value).collect())
            .unwrap_or_default()
    };
    assert_eq!(values("load", ""), vec![777.0]);
    assert_eq!(values("probe", "2"), vec![80.0, 90.0, 100.0]);
    assert_eq!(got.len(), 3);
}

/// Where the store holds two sessions (SRD-116 §13), a phase frames
/// the series of the session it ran in and no other's, though the
/// other session's samples lie in the same stretch of the clock.
#[test]
fn a_phase_frames_only_the_series_of_its_own_session() {
    let two_sessions = store_with(|conn| {
        // A second session's host gauge, at the same times as the
        // first's, reading 1000 more.
        let other = instance(
            conn,
            "host_gauge",
            "gauge",
            &[("session", "t"), ("device", "sda")],
        );
        for i in 1..=10 {
            sample(conn, other, i * 10, 10, (1000 + i * 10) as f64);
        }
        // `scan` ran from 70 to 90 in session `s`, and from 20 to 50
        // in session `t`.
        for (session, end, took) in [("s", 90, 20), ("t", 50, 30)] {
            let id = instance(
                conn,
                "result_success",
                "counter",
                &[("phase", "scan"), ("session", session)],
            );
            sample(conn, id, end, took, 1.0);
        }
    });
    let got = two_sessions
        .select_range(
            &[
                Matcher::eq("__name__", "host_gauge"),
                Matcher::eq("device", "sda"),
                Matcher::eq("phase", "scan"),
                Matcher::eq("phase_samples", "within"),
            ],
            0,
            1000,
        )
        .unwrap()
        .into_series();
    let values = |session: &str| -> Vec<Vec<f64>> {
        got.iter()
            .filter(|s| label(s, "session") == session)
            .map(|s| s.samples.iter().map(|x| x.value).collect())
            .collect()
    };
    assert_eq!(values("s"), [vec![80.0, 90.0]]);
    assert_eq!(values("t"), [vec![1030.0, 1040.0, 1050.0]]);
    assert_eq!(got.len(), 2, "{got:?}");
}

#[test]
fn a_bad_mode_is_refused() {
    let bad = store()
        .select_range(
            &[
                Matcher::eq("__name__", "host_gauge"),
                Matcher::eq("phase_samples", "inside"),
            ],
            0,
            1000,
        )
        .unwrap_err()
        .to_string();
    assert!(
        bad.contains("within, overlapping, nearest, closing"),
        "{bad}"
    );
}

/// Without the matcher a session's series is read as it always was.
#[test]
fn without_the_matcher_nothing_changes() {
    let all = taken(&[]);
    assert_eq!(all.len(), 10);
    assert_eq!(taken(&[("phase", "load")]), Vec::<f64>::new());
}
