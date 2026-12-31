// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A series of the whole session read for one execution (SRD-77
//! §Invariants, 6; SRD-118 §5.1).
//!
//! The session's series have no execution. A reader that asks for one
//! execution reads them over the stretch of the clock that execution
//! ran in, and a phase-framed read pairs them with that execution's
//! phases by time.
//!
//! The store is made by the real writer, in this build's layout, and
//! its rows are then written with times of the test's choosing:
//!
//! - session `s` ran execution 1 from 1000 ms to 2000 ms and execution
//!   2 from 3000 ms to 4000 ms;
//! - `host_gauge` is the session's, sampled every 500 ms from 500 to
//!   4500, each value its own timestamp;
//! - phase `a` ran in each execution, for the whole of it;
//! - `depth` is a gauge the phase records itself: 10 in execution 1 and
//!   20 in execution 2.
//!
//! The database is a file under the redirected `TMPDIR`
//! (`target/test-tmp`).

#![cfg(feature = "sqlite")]

use std::path::PathBuf;

use nmbrs_metrics::queryapi::sqlite::{ExecutionSelection, SqliteDataSource};
use nmbrs_metrics::queryapi::{Matcher, MetricAccess, Series};
use nmbrs_metrics::reporters::sqlite::SqliteReporter;
use rusqlite::{Connection, params};

const MS: i64 = 1_000_000;

fn scratch(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "nmbrs-session-series-{label}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn execution(conn: &Connection, session: &str, id: i64, started_ms: i64, ended_ms: Option<i64>) {
    conn.execute(
        "INSERT INTO executions (session, exec_id, verb, started_at_nanos, ended_at_nanos) \
         VALUES (?1, ?2, 'run', ?3, ?4)",
        params![session, id, started_ms * MS, ended_ms.map(|ms| ms * MS)],
    )
    .unwrap();
}

/// A series of `family` with `labels`, anchored to `session` and to
/// `exec`, or to the session alone.
fn series(
    conn: &Connection,
    family: &str,
    kind: &str,
    session: &str,
    exec: Option<i64>,
    labels: &[(&str, &str)],
) -> i64 {
    conn.execute(
        "INSERT OR IGNORE INTO metric_family (name, type) VALUES (?1, ?2)",
        params![family, kind],
    )
    .unwrap();
    let family_id: i64 = conn
        .query_row(
            "SELECT id FROM metric_family WHERE name = ?1",
            params![family],
            |row| row.get(0),
        )
        .unwrap();
    let exec_text = exec.map(|id| id.to_string());
    let mut all: Vec<(&str, &str)> = vec![("session", session)];
    if let Some(text) = exec_text.as_deref() {
        all.push(("exec_id", text));
    }
    all.extend_from_slice(labels);
    let pairs: Vec<String> = all.iter().map(|(k, v)| format!("{k}=\"{v}\"")).collect();
    conn.execute(
        "INSERT INTO metric_instance (family_id, spec, session, exec_id) VALUES (?1, ?2, ?3, ?4)",
        params![
            family_id,
            format!("{family}{{{}}}", pairs.join(",")),
            session,
            exec
        ],
    )
    .unwrap();
    let id = conn.last_insert_rowid();
    for (key, value) in all.iter().chain(&[("__name__", family)]) {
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

/// The session's gauge, sampled every 500 ms from 500 to 4500.
fn host_gauge(conn: &Connection, session: &str, exec: Option<i64>) {
    let id = series(conn, "host_gauge", "gauge", session, exec, &[]);
    for i in 1..=9 {
        sample(conn, id, i * 500, 500, (i * 500) as f64);
    }
}

/// The store, with whatever `more` adds to it.
fn store_with(label: &str, more: impl FnOnce(&Connection)) -> PathBuf {
    let db = scratch(label).join("metrics.db");
    drop(SqliteReporter::new(&db).expect("create the store"));
    let conn = Connection::open(&db).unwrap();
    execution(&conn, "s", 1, 1000, Some(2000));
    execution(&conn, "s", 2, 3000, Some(4000));
    host_gauge(&conn, "s", None);
    for (exec, ended, depth) in [(1, 2000, 10.0), (2, 4000, 20.0)] {
        let ran = series(
            &conn,
            "result_success",
            "counter",
            "s",
            Some(exec),
            &[("phase", "a")],
        );
        sample(&conn, ran, ended, 1000, 1.0);
        let own = series(&conn, "depth", "gauge", "s", Some(exec), &[("phase", "a")]);
        sample(&conn, own, ended - 500, 500, depth);
    }
    more(&conn);
    db
}

fn read(db: &PathBuf, selection: ExecutionSelection, matchers: &[(&str, &str)]) -> Vec<Series> {
    let matchers: Vec<Matcher> = matchers.iter().map(|(k, v)| Matcher::eq(*k, *v)).collect();
    SqliteDataSource::open(db)
        .expect("open the store")
        .with_execution_selection(selection)
        .select_range(&matchers, 0, 100_000)
        .expect("read")
        .into_series()
}

/// The values of the one series a read yields, or none.
fn values(db: &PathBuf, selection: ExecutionSelection, matchers: &[(&str, &str)]) -> Vec<f64> {
    let got = read(db, selection, matchers);
    assert!(got.len() <= 1, "{got:?}");
    got.first()
        .map(|series| series.samples.iter().map(|sample| sample.value).collect())
        .unwrap_or_default()
}

const HOST: &[(&str, &str)] = &[("__name__", "host_gauge"), ("session", "s")];

#[test]
fn the_sessions_series_is_read_over_the_selected_executions_span() {
    let db = store_with("span", |_| {});
    let whole: Vec<f64> = (1..=9).map(|i| (i * 500) as f64).collect();

    // No one execution is asked for: the series is read whole.
    assert_eq!(
        values(&db, ExecutionSelection::LatestPerInstance, HOST),
        whole
    );
    assert_eq!(values(&db, ExecutionSelection::All, HOST), whole);

    // Execution 1 ran from 1000 to 2000. The sample at 1000 covers the
    // 500 ms before it began, and the one at 2500 the 500 ms after it
    // ended.
    assert_eq!(
        values(&db, ExecutionSelection::Specific(1), HOST),
        [1500.0, 2000.0]
    );
    assert_eq!(
        values(&db, ExecutionSelection::Specific(2), HOST),
        [3500.0, 4000.0]
    );
    // The newest execution of the session is 2.
    assert_eq!(
        values(&db, ExecutionSelection::Latest, HOST),
        [3500.0, 4000.0]
    );
    // An execution the session did not run has no span.
    assert!(values(&db, ExecutionSelection::Specific(7), HOST).is_empty());
}

#[test]
fn an_execution_that_has_not_ended_is_read_to_the_end_of_the_series() {
    let db = store_with("running", |conn| execution(conn, "s", 3, 3800, None));
    assert_eq!(
        values(&db, ExecutionSelection::Specific(3), HOST),
        [4000.0, 4500.0]
    );
    assert_eq!(
        values(&db, ExecutionSelection::Latest, HOST),
        [4000.0, 4500.0]
    );
}

#[test]
fn a_session_with_no_execution_has_no_span_to_read_over() {
    let db = store_with("no-execution", |conn| host_gauge(conn, "t", None));
    let of_t: &[(&str, &str)] = &[("__name__", "host_gauge"), ("session", "t")];
    // The session ran no execution, so it has no newest one.
    assert!(values(&db, ExecutionSelection::Latest, of_t).is_empty());
    // Execution 1 is another session's.
    assert!(values(&db, ExecutionSelection::Specific(1), of_t).is_empty());
    // Its series is read whole where no one execution is asked for.
    assert_eq!(values(&db, ExecutionSelection::All, of_t).len(), 9);
    assert_eq!(
        values(&db, ExecutionSelection::LatestPerInstance, of_t).len(),
        9
    );
}

/// The latest execution is the session's newest, by its `executions`
/// rows. A family that only an older execution recorded is not read
/// under it: the newest execution of each series is another selection.
#[test]
fn latest_is_the_sessions_newest_execution() {
    let db = store_with("newest", |conn| {
        // Execution 3 has started and has recorded nothing yet.
        execution(conn, "s", 3, 5000, None);
    });
    let depth: &[(&str, &str)] = &[("__name__", "depth")];
    assert!(values(&db, ExecutionSelection::Latest, depth).is_empty());
    assert_eq!(
        values(&db, ExecutionSelection::Latest, depth),
        values(&db, ExecutionSelection::Specific(3), depth)
    );
    assert_eq!(
        values(&db, ExecutionSelection::LatestPerInstance, depth),
        [20.0]
    );
    // The session's series has no sample in execution 3's span yet.
    assert!(values(&db, ExecutionSelection::Latest, HOST).is_empty());
}

#[test]
fn a_series_an_execution_recorded_is_selected_by_its_execution() {
    let db = store_with("own", |_| {});
    let depth: &[(&str, &str)] = &[("__name__", "depth")];
    assert_eq!(values(&db, ExecutionSelection::Specific(1), depth), [10.0]);
    assert_eq!(values(&db, ExecutionSelection::Specific(2), depth), [20.0]);
    assert_eq!(values(&db, ExecutionSelection::Latest, depth), [20.0]);
    assert_eq!(
        values(&db, ExecutionSelection::LatestPerInstance, depth),
        [20.0]
    );
    assert_eq!(read(&db, ExecutionSelection::All, depth).len(), 2);
}

/// A phase-framed read pairs the session's series with the selected
/// execution's phases. The series is read whichever execution that is.
#[test]
fn a_phase_framed_read_pairs_the_series_with_the_selected_executions_phases() {
    let db = store_with("framed", |_| {});
    let framed: &[(&str, &str)] = &[
        ("__name__", "host_gauge"),
        ("phase", "a"),
        ("phase_samples", "overlapping"),
    ];
    let exec_of = |series: &Series| -> String {
        series
            .labels
            .iter()
            .find(|(key, _)| key == "exec_id")
            .map(|(_, value)| value.clone())
            .unwrap_or_default()
    };

    for (selection, exec, expected) in [
        (ExecutionSelection::Specific(1), "1", [1500.0, 2000.0]),
        (ExecutionSelection::Specific(2), "2", [3500.0, 4000.0]),
        (ExecutionSelection::Latest, "2", [3500.0, 4000.0]),
        (ExecutionSelection::LatestPerInstance, "2", [3500.0, 4000.0]),
    ] {
        let got = read(&db, selection, framed);
        assert_eq!(got.len(), 1, "{selection:?}: {got:?}");
        assert_eq!(exec_of(&got[0]), exec, "{selection:?}");
        let taken: Vec<f64> = got[0].samples.iter().map(|sample| sample.value).collect();
        assert_eq!(taken, expected, "{selection:?}");
    }

    // Every execution's activation of the phase.
    let mut all: Vec<(String, Vec<f64>)> = read(&db, ExecutionSelection::All, framed)
        .iter()
        .map(|series| {
            (
                exec_of(series),
                series.samples.iter().map(|sample| sample.value).collect(),
            )
        })
        .collect();
    all.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        all,
        [
            ("1".to_string(), vec![1500.0, 2000.0]),
            ("2".to_string(), vec![3500.0, 4000.0]),
        ]
    );
}

/// The earlier store layout held a series of the whole session under
/// execution 0, with a row of `executions` that started at 0 to stand
/// for it. Such a series is read the same way.
#[test]
fn a_series_held_under_execution_0_is_the_sessions() {
    let db = store_with("execution-0", |conn| {
        conn.execute(
            "INSERT INTO executions (session, exec_id, verb, started_at_nanos) \
             VALUES ('e', 0, 'pending', 0)",
            [],
        )
        .unwrap();
        execution(conn, "e", 1, 1000, Some(2000));
        host_gauge(conn, "e", Some(0));
    });
    let of_e: &[(&str, &str)] = &[("__name__", "host_gauge"), ("session", "e")];
    assert_eq!(
        values(&db, ExecutionSelection::Specific(1), of_e),
        [1500.0, 2000.0]
    );
    assert_eq!(
        values(&db, ExecutionSelection::Latest, of_e),
        [1500.0, 2000.0]
    );
    // Execution 0 is no execution: it has no span.
    assert!(values(&db, ExecutionSelection::Specific(0), of_e).is_empty());
    assert_eq!(values(&db, ExecutionSelection::All, of_e).len(), 9);
}
