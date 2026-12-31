// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The view of several sessions (SRD-116 §13): every series stays its
//! own session's, whatever its labels and whatever id its session
//! recorded.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use nmbrs_metrics::labels::Labels;
use nmbrs_metrics::queryapi::sqlite::{ExecutionSelection, SqliteDataSource};
use nmbrs_metrics::queryapi::{Matcher, MetricAccess, Series};
use nmbrs_metrics::reporters::sqlite::SqliteReporter;
use nmbrs_metrics::scheduler::Reporter;
use nmbrs_metrics::snapshot::MetricSet;
use rusqlite::Connection;

use super::{SessionName, write};

/// A directory of this test's own under the test tmp dir.
fn scratch(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nmbrs-merge-{label}-{}", crate::scratch_suffix()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A db at `dir/<file>/metrics.db` holding one `recall_mean` gauge
/// sample under `labels`, written the way a run writes it.
fn db_with_gauge(dir: &Path, file: &str, labels: &[(&str, &str)], value: f64) -> PathBuf {
    let own = dir.join(file);
    std::fs::create_dir_all(&own).unwrap();
    let db = own.join("metrics.db");
    let mut reporter = SqliteReporter::new(&db).unwrap();
    let mut snap = MetricSet::new(Duration::from_secs(1));
    let mut all = Labels::empty();
    for (key, value) in labels {
        all = all.with(*key, *value);
    }
    snap.insert_gauge("recall_mean", all, value, Instant::now());
    reporter.report(&snap);
    reporter.flush();
    db
}

/// The view of `inputs`, written beside them.
fn view_of(dir: &Path, inputs: &[PathBuf]) -> (PathBuf, Vec<SessionName>) {
    let view = dir.join("view.db");
    let names = write(&view, inputs).expect("the sessions read together");
    (view, names)
}

/// Every `(spec, session column)` of the view, in spec order.
fn instances(view: &Path) -> Vec<(String, String)> {
    let conn = Connection::open(view).unwrap();
    let mut statement = conn
        .prepare("SELECT spec, session FROM metric_instance ORDER BY spec")
        .unwrap();
    statement
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
}

fn count(view: &Path, sql: &str) -> i64 {
    Connection::open(view)
        .unwrap()
        .query_row(sql, [], |r| r.get(0))
        .unwrap()
}

/// What a reader of the view gets for `recall_mean`: each series'
/// `session` label and its samples' values, in session order.
fn read(view: &Path, selection: ExecutionSelection) -> Vec<(String, Vec<f64>)> {
    let source = SqliteDataSource::open(view)
        .unwrap()
        .with_execution_selection(selection);
    let vector = source
        .select_range(&[Matcher::eq("__name__", "recall_mean")], 0, i64::MAX)
        .unwrap();
    let mut out: Vec<(String, Vec<f64>)> = vector
        .series()
        .iter()
        .map(|series: &Series| {
            let session = series
                .labels
                .iter()
                .find(|(key, _)| key == "session")
                .map(|(_, value)| value.clone())
                .unwrap_or_default();
            (session, series.samples.iter().map(|s| s.value).collect())
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Sessions whose series have the same labels but for the session are
/// two series in the view, each with its own sample.
///
/// The view used to drop the `session` label, which made such series
/// one series holding both sessions' samples: a value read at the end
/// was then the last session's, under whichever labels the first had.
#[test]
fn series_of_two_sessions_with_the_same_labels_stay_two_series() {
    let dir = scratch("same-labels");
    let inputs = vec![
        db_with_gauge(
            &dir,
            "a",
            &[("session", "s1"), ("exec_id", "1"), ("k", "10")],
            0.80,
        ),
        db_with_gauge(
            &dir,
            "b",
            &[("session", "s2"), ("exec_id", "1"), ("k", "10")],
            0.90,
        ),
    ];
    let (view, names) = view_of(&dir, &inputs);

    assert_eq!(
        instances(&view),
        [
            (
                "recall_mean{exec_id=\"1\",k=\"10\",session=\"s1\"}".to_string(),
                "s1".to_string()
            ),
            (
                "recall_mean{exec_id=\"1\",k=\"10\",session=\"s2\"}".to_string(),
                "s2".to_string()
            ),
        ]
    );
    assert_eq!(
        read(&view, ExecutionSelection::LatestPerInstance),
        [
            ("s1".to_string(), vec![0.80]),
            ("s2".to_string(), vec![0.90])
        ]
    );
    assert!(names.iter().all(|n| !n.renamed()), "{names:?}");
    assert_eq!(
        count(&view, "SELECT count(*) FROM executions"),
        2,
        "each session's execution comes with its series"
    );
}

/// Every session's key/value rows are in the view, under the name the
/// session reads under: its id as it recorded it, the origin of its
/// clock, and a table stored in it. Sessions that recorded one id keep
/// their own rows apart (SRD-77 §Invariants, 6).
#[test]
fn every_sessions_key_value_rows_are_in_the_view() {
    let dir = scratch("key-value");
    let run = |file: &str, value: f64| {
        let db = db_with_gauge(
            &dir,
            file,
            &[("session", "run"), ("exec_id", "1"), ("k", "10")],
            value,
        );
        let mut reporter = SqliteReporter::new(&db).unwrap();
        reporter.record_session("run").unwrap();
        reporter
            .set_session_metadata("run", "summary.peak", file)
            .unwrap();
        db
    };
    let inputs = vec![run("p1", 0.80), run("p2", 0.90)];
    let (view, _) = view_of(&dir, &inputs);

    let conn = Connection::open(&view).unwrap();
    let rows: Vec<(String, String, String)> = conn
        .prepare(
            "SELECT session, key, value FROM session_metadata \
             WHERE key IN ('session', 'summary.peak') ORDER BY session, key",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    let row = |session: &str, key: &str, value: &str| {
        (session.to_string(), key.to_string(), value.to_string())
    };
    assert_eq!(
        rows,
        [
            row("run", "session", "run"),
            row("run", "summary.peak", "p1"),
            row("run~2", "session", "run"),
            row("run~2", "summary.peak", "p2"),
        ]
    );
    assert_eq!(
        count(
            &view,
            "SELECT count(DISTINCT session) FROM session_metadata \
             WHERE key = 'session_epoch_utc_nanos'"
        ),
        2,
        "each session has the origin of its own clock"
    );
}

/// A series measured for the whole session has no execution in the
/// view either, and no execution row is written to stand for one.
#[test]
fn a_series_of_the_whole_session_has_no_execution_in_the_view() {
    let dir = scratch("session-wide");
    let inputs = vec![
        db_with_gauge(&dir, "a", &[("session", "s1"), ("k", "10")], 0.80),
        db_with_gauge(&dir, "b", &[("session", "s2"), ("k", "10")], 0.90),
    ];
    let (view, _) = view_of(&dir, &inputs);
    assert_eq!(
        count(
            &view,
            "SELECT count(*) FROM metric_instance WHERE exec_id IS NULL"
        ),
        2
    );
    assert_eq!(count(&view, "SELECT count(*) FROM executions"), 0);
    assert_eq!(
        read(&view, ExecutionSelection::LatestPerInstance),
        [
            ("s1".to_string(), vec![0.80]),
            ("s2".to_string(), vec![0.90])
        ]
    );
}

/// The view is written in one layout. A store that states the earlier
/// layout's level is refused as it is: it is read together with others
/// through a working copy brought to this build's layout.
#[test]
fn a_store_in_the_earlier_layout_is_not_read_together_as_it_is() {
    let dir = scratch("earlier-layout");
    let inputs = vec![
        db_with_gauge(&dir, "a", &[("session", "s1")], 0.80),
        db_with_gauge(&dir, "b", &[("session", "s2")], 0.90),
    ];
    Connection::open(&inputs[1])
        .unwrap()
        .execute_batch("PRAGMA user_version = 4;")
        .unwrap();
    let refused = write(&dir.join("view.db"), &inputs).unwrap_err();
    assert!(refused.contains("store layout"), "{refused}");
}

/// Sessions whose series differ are in the view too, each series under
/// the execution that recorded it.
#[test]
fn series_that_differ_by_a_label_are_each_in_the_view() {
    let dir = scratch("differ");
    let inputs = vec![
        db_with_gauge(&dir, "a", &[("session", "s1"), ("dataset", "small")], 0.80),
        db_with_gauge(&dir, "b", &[("session", "s2"), ("dataset", "large")], 0.90),
    ];
    let (view, _) = view_of(&dir, &inputs);
    assert_eq!(
        instances(&view),
        [
            (
                "recall_mean{dataset=\"large\",session=\"s2\"}".to_string(),
                "s2".to_string()
            ),
            (
                "recall_mean{dataset=\"small\",session=\"s1\"}".to_string(),
                "s1".to_string()
            ),
        ]
    );
    assert_eq!(count(&view, "SELECT count(*) FROM sample_value"), 2);
}

/// Each session numbers its own executions. A series one session
/// recorded under execution 1 and another under execution 3 is read
/// from both: the newest execution is each session's own.
///
/// Such sessions used to be refused together, because a reader that
/// compared their numbers would have dropped one.
#[test]
fn the_newest_execution_of_a_series_is_found_within_its_session() {
    let dir = scratch("executions");
    let first = db_with_gauge(
        &dir,
        "a",
        &[("session", "s1"), ("exec_id", "1"), ("k", "10")],
        0.80,
    );
    // The second session refined: it holds the series under two
    // executions, and its newest is the one read.
    let second = db_with_gauge(
        &dir,
        "b",
        &[("session", "s2"), ("exec_id", "2"), ("k", "10")],
        0.50,
    );
    {
        let mut reporter = SqliteReporter::new(&second).unwrap();
        let mut snap = MetricSet::new(Duration::from_secs(1));
        snap.insert_gauge(
            "recall_mean",
            Labels::of("session", "s2")
                .with("exec_id", "3")
                .with("k", "10"),
            0.90,
            Instant::now(),
        );
        reporter.report(&snap);
        reporter.flush();
    }
    let (view, _) = view_of(&dir, &[first, second]);

    let newest = [
        ("s1".to_string(), vec![0.80]),
        ("s2".to_string(), vec![0.90]),
    ];
    assert_eq!(read(&view, ExecutionSelection::LatestPerInstance), newest);
    assert_eq!(read(&view, ExecutionSelection::Latest), newest);
    assert_eq!(
        read(&view, ExecutionSelection::All),
        [
            ("s1".to_string(), vec![0.80]),
            ("s2".to_string(), vec![0.50]),
            ("s2".to_string(), vec![0.90]),
        ]
    );
}

/// Sessions that recorded the same id are read apart: the first keeps
/// the id, and each later one is numbered in the order given, in its
/// series' label and in its execution and phase rows.
#[test]
fn sessions_that_recorded_one_id_are_read_apart() {
    let dir = scratch("one-id");
    let run = |file: &str, value: f64| {
        db_with_gauge(
            &dir,
            file,
            &[("session", "run"), ("exec_id", "1"), ("k", "10")],
            value,
        )
    };
    let inputs = vec![run("p1", 0.80), run("p2", 0.90), run("p3", 0.95)];
    for (db, started) in inputs.iter().zip([10_i64, 20, 30]) {
        Connection::open(db)
            .unwrap()
            .execute(
                "INSERT INTO phase_outcomes \
                 (session, exec_id, phase_name, phase_labels, status, duration_secs, \
                  started_at_nanos, ended_at_nanos) \
                 VALUES ('run', 1, 'load', '', 'completed', 1.0, ?1, ?1 + 1)",
                [started],
            )
            .unwrap();
    }
    let (view, names) = view_of(&dir, &inputs);

    assert_eq!(
        read(&view, ExecutionSelection::LatestPerInstance),
        [
            ("run".to_string(), vec![0.80]),
            ("run~2".to_string(), vec![0.90]),
            ("run~3".to_string(), vec![0.95]),
        ]
    );
    assert_eq!(
        instances(&view)
            .into_iter()
            .map(|(_, session)| session)
            .collect::<Vec<_>>(),
        ["run", "run~2", "run~3"]
    );
    let named: Vec<(usize, &str, bool)> = names
        .iter()
        .map(|n| (n.input, n.name.as_str(), n.renamed()))
        .collect();
    assert_eq!(
        named,
        [(0, "run", false), (1, "run~2", true), (2, "run~3", true)]
    );

    let conn = Connection::open(&view).unwrap();
    let rows = |sql: &str| -> Vec<(String, i64)> {
        conn.prepare(sql)
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    assert_eq!(
        rows("SELECT session, started_at_nanos FROM phase_outcomes ORDER BY session"),
        [
            ("run".to_string(), 10),
            ("run~2".to_string(), 20),
            ("run~3".to_string(), 30)
        ],
        "each session's phases come with it, under its name"
    );
    assert_eq!(
        rows("SELECT session, count(*) FROM executions GROUP BY session ORDER BY session")
            .into_iter()
            .map(|(session, _)| session)
            .collect::<Vec<_>>(),
        ["run", "run~2", "run~3"]
    );
}

/// A series that recorded no session is its db's: every series of the
/// view has the dimension, and two dbs' series with no session and the
/// same labels are still two.
#[test]
fn a_series_that_recorded_no_session_is_given_its_dbs() {
    let dir = scratch("no-session");
    let inputs = vec![
        db_with_gauge(&dir, "a", &[("k", "10")], 0.80),
        db_with_gauge(&dir, "b", &[("k", "10")], 0.90),
    ];
    let (view, names) = view_of(&dir, &inputs);
    assert_eq!(
        read(&view, ExecutionSelection::LatestPerInstance),
        [
            ("session".to_string(), vec![0.80]),
            ("session~2".to_string(), vec![0.90])
        ]
    );
    assert!(names.iter().all(|n| !n.renamed()), "{names:?}");
    let labels: Vec<String> = Connection::open(&view)
        .unwrap()
        .prepare("SELECT value FROM instance_label WHERE key = 'session' ORDER BY value")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(labels, ["session", "session~2"]);
}

/// One db is its own view: nothing of it is renamed or relabelled.
#[test]
fn one_session_is_read_as_it_recorded_itself() {
    let dir = scratch("one");
    let input = db_with_gauge(&dir, "a", &[("session", "s1"), ("k", "10")], 0.80);
    let (view, names) = view_of(&dir, std::slice::from_ref(&input));
    assert_eq!(instances(&view), instances(&input));
    assert_eq!(
        names,
        [SessionName {
            input: 0,
            recorded: "s1".to_string(),
            name: "s1".to_string(),
        }]
    );
}

#[test]
fn no_input_is_refused() {
    let dir = scratch("none");
    let error = write(&dir.join("view.db"), &[]).unwrap_err();
    assert!(error.contains("at least one session db"), "{error}");
}
