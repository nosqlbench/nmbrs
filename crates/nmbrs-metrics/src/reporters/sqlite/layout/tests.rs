// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A store's layout: a new store is in this build's, one recorded in
//! the earlier layout is read and never recorded into, and a working
//! copy of one is brought to this build's (SRD-77 §Invariants, 6).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::Connection;

use super::super::SqliteReporter;
use super::{StoreLayout, layout_of_file, level, refuse_recording_into};
use crate::labels::Labels;
use crate::scheduler::Reporter;
use crate::snapshot::MetricSet;

/// A directory of this test's own under the test tmp dir, which no
/// earlier run has used.
fn scratch(label: &str) -> PathBuf {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "nmbrs-store-layout-{label}-{}-{now}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The three tables and two views of the earlier layout, as that
/// layout's writer made them, put in place of this build's.
const EARLIER_TABLES: &str = "
    DROP VIEW v_executions_session;
    DROP VIEW v_phase_outcomes_session;
    DROP TABLE instance_scope_event;
    DROP TABLE session_metadata;
    DROP TABLE metric_instance;
    CREATE TABLE metric_instance (
        id INTEGER PRIMARY KEY,
        family_id INTEGER NOT NULL REFERENCES metric_family(id),
        spec TEXT NOT NULL UNIQUE,
        session TEXT NOT NULL DEFAULT '',
        exec_id INTEGER NOT NULL DEFAULT 0,
        FOREIGN KEY (session, exec_id)
            REFERENCES executions(session, exec_id)
            DEFERRABLE INITIALLY DEFERRED
    );
    CREATE TABLE session_metadata (
        key TEXT PRIMARY KEY,
        value TEXT
    );
    CREATE TABLE instance_scope_event (
        instance_id      INTEGER NOT NULL REFERENCES metric_instance(id),
        session          TEXT    NOT NULL,
        exec_id          INTEGER NOT NULL,
        event            TEXT    NOT NULL CHECK (event IN ('enter','exit')),
        reason           TEXT    NOT NULL,
        at_utc_nanos     INTEGER NOT NULL,
        at_session_nanos INTEGER NOT NULL,
        spec             TEXT    NOT NULL,
        PRIMARY KEY (instance_id, exec_id, event)
    ) WITHOUT ROWID;
    CREATE VIEW v_executions_session AS
        SELECT e.*,
               e.started_at_nanos - (SELECT CAST(value AS INTEGER)
                   FROM session_metadata
                   WHERE key = 'session_epoch_utc_nanos')
                   AS started_at_session_nanos
        FROM executions e;
    CREATE VIEW v_phase_outcomes_session AS
        SELECT p.*,
               p.started_at_nanos - (SELECT CAST(value AS INTEGER)
                   FROM session_metadata
                   WHERE key = 'session_epoch_utc_nanos')
                   AS started_at_session_nanos
        FROM phase_outcomes p;
";

/// A store at `dir/metrics.db` in the earlier layout, holding what that
/// layout's writer recorded for session `s1`: one series of execution
/// 1, and one series of the whole session, held under execution 0 with
/// the row of `executions` that stood for it.
fn earlier_store(dir: &Path) -> PathBuf {
    let db = dir.join("metrics.db");
    // The tables both layouts share are made by this build's writer.
    drop(SqliteReporter::new(&db).unwrap());
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(EARLIER_TABLES).unwrap();
    conn.execute_batch(
        "INSERT INTO session_metadata (key, value) VALUES
             ('session', 's1'),
             ('session_epoch_utc_nanos', '1000'),
             ('summary.peak', 'cycles_total');
         INSERT INTO executions (session, exec_id, verb, started_at_nanos)
             VALUES ('s1', 0, 'pending', 0), ('s1', 1, 'run', 5000);
         INSERT INTO metric_family (id, name, type) VALUES (1, 'cycles_total', 'counter'),
             (2, 'host_cpu', 'gauge');
         INSERT INTO metric_instance (id, family_id, spec, session, exec_id) VALUES
             (1, 1, 'cycles_total{exec_id=\"1\",session=\"s1\"}', 's1', 1),
             (2, 2, 'host_cpu{session=\"s1\"}', 's1', 0);
         INSERT INTO instance_label (instance_id, key, value) VALUES
             (1, '__name__', 'cycles_total'), (1, 'exec_id', '1'), (1, 'session', 's1'),
             (2, '__name__', 'host_cpu'), (2, 'session', 's1');
         INSERT INTO sample_value (instance_id, timestamp_ms, interval_ms, count)
             VALUES (1, 10, 1000, 7);
         INSERT INTO sample_value (instance_id, timestamp_ms, interval_ms, mean)
             VALUES (2, 10, 1000, 0.5), (2, 20, 1000, 0.75);
         INSERT INTO instance_scope_event
             (instance_id, session, exec_id, event, reason, at_utc_nanos, at_session_nanos, spec)
             VALUES (1, 's1', 1, 'enter', 'first_sample', 6000, 5000, 'a'),
                    (2, 's1', 0, 'enter', 'first_sample', 6000, 5000, 'b'),
                    (2, 's1', 0, 'exit', 'shutdown', 9000, 8000, 'b');
         PRAGMA user_version = 4;",
    )
    .unwrap();
    db
}

/// The text of every table and view of the store, in name order.
fn schema_text(db: &Path) -> Vec<String> {
    let conn = Connection::open(db).unwrap();
    let mut statement = conn
        .prepare(
            "SELECT name || ': ' || sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY name",
        )
        .unwrap();
    statement
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn one<T: rusqlite::types::FromSql>(conn: &Connection, sql: &str) -> T {
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn a_new_store_is_in_this_builds_layout() {
    let db = scratch("new").join("metrics.db");
    drop(SqliteReporter::new(&db).unwrap());
    assert_eq!(layout_of_file(&db).unwrap(), StoreLayout::Current);
    let conn = Connection::open(&db).unwrap();
    assert_eq!(level(&conn).unwrap(), super::TABLES);
    SqliteReporter::ensure_read_indexes(&conn).unwrap();
    assert_eq!(level(&conn).unwrap(), super::INDEXED);
    assert_eq!(StoreLayout::of(&conn).unwrap(), StoreLayout::Current);
    assert!(refuse_recording_into(&db).is_ok());
}

#[test]
fn a_session_with_no_store_yet_may_be_recorded_into() {
    let db = scratch("absent").join("metrics.db");
    assert!(refuse_recording_into(&db).is_ok());
}

#[test]
fn an_earlier_store_is_read_and_not_recorded_into() {
    let db = earlier_store(&scratch("earlier"));
    let before = schema_text(&db);
    assert_eq!(layout_of_file(&db).unwrap(), StoreLayout::Earlier);

    // A session's writer refuses it, and so does the question asked
    // before a resume or a refine.
    let refused = SqliteReporter::open_live(&db)
        .err()
        .expect("the writer refuses");
    assert!(refused.contains("earlier layout"), "{refused}");
    assert!(
        refused.contains("cannot be resumed or refined"),
        "{refused}"
    );
    let refused = refuse_recording_into(&db).unwrap_err();
    assert!(refused.contains("Start a new session"), "{refused}");

    // A reader opens it, and what would write to it is refused.
    let mut reader = SqliteReporter::new(&db).unwrap();
    assert!(reader.record_session("s1").is_err());
    assert!(
        reader
            .set_session_metadata("s1", "summary.again", "x")
            .is_err()
    );
    let mut snap = MetricSet::new(Duration::from_secs(1));
    snap.insert_gauge(
        "host_cpu",
        Labels::empty().with("session", "s1").with("core", "1"),
        0.1,
        Instant::now(),
    );
    reader.report(&snap);
    drop(reader);

    // The store is as it was recorded: the same tables, the same rows,
    // the same level, and still one rollback-journal file.
    assert_eq!(schema_text(&db), before);
    let conn = Connection::open(&db).unwrap();
    assert_eq!(level(&conn).unwrap(), 4);
    assert_eq!(one::<i64>(&conn, "SELECT COUNT(*) FROM metric_instance"), 2);
    assert_eq!(
        one::<i64>(&conn, "SELECT COUNT(*) FROM session_metadata"),
        3
    );
    assert_eq!(one::<i64>(&conn, "SELECT COUNT(*) FROM executions"), 2);
    assert_eq!(one::<i64>(&conn, "SELECT COUNT(*) FROM sample_value"), 3);
    assert_eq!(one::<String>(&conn, "PRAGMA journal_mode"), "delete");
}

#[test]
fn an_earlier_store_without_indexes_is_indexed_at_its_own_level() {
    let db = earlier_store(&scratch("earlier-unindexed"));
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch("PRAGMA user_version = 3;").unwrap();
    SqliteReporter::ensure_read_indexes(&conn).unwrap();
    assert_eq!(level(&conn).unwrap(), 4);
    assert_eq!(StoreLayout::of(&conn).unwrap(), StoreLayout::Earlier);
}

#[test]
fn a_store_from_before_the_lifecycle_table_is_not_opened() {
    let db = earlier_store(&scratch("level-2"));
    Connection::open(&db)
        .unwrap()
        .execute_batch("PRAGMA user_version = 2;")
        .unwrap();
    let refused = SqliteReporter::new(&db).err().expect("refused");
    assert!(refused.contains("level 2"), "{refused}");
    assert!(layout_of_file(&db).is_err());
}

#[test]
fn a_working_copy_is_brought_to_this_builds_layout() {
    let dir = scratch("copy");
    let recorded = earlier_store(&dir);
    let before = schema_text(&recorded);
    let copy = dir.join("copy.db");
    std::fs::copy(&recorded, &copy).unwrap();

    drop(SqliteReporter::open_working_copy(&copy).unwrap());
    let conn = Connection::open(&copy).unwrap();
    assert_eq!(StoreLayout::of(&conn).unwrap(), StoreLayout::Current);

    // The series of the whole session has no execution, and the row
    // that stood for execution 0 is not in the copy.
    assert_eq!(
        one::<Option<i64>>(&conn, "SELECT exec_id FROM metric_instance WHERE id = 2"),
        None
    );
    assert_eq!(
        one::<Option<i64>>(&conn, "SELECT exec_id FROM metric_instance WHERE id = 1"),
        Some(1)
    );
    assert_eq!(
        one::<String>(&conn, "SELECT group_concat(exec_id) FROM executions"),
        "1"
    );
    // Its samples are still its samples.
    assert_eq!(
        one::<i64>(
            &conn,
            "SELECT COUNT(*) FROM sample_value sv JOIN metric_instance mi \
             ON mi.id = sv.instance_id WHERE mi.spec LIKE 'host_cpu%'"
        ),
        2
    );
    // Its scope events have no execution either.
    assert_eq!(
        one::<i64>(
            &conn,
            "SELECT COUNT(*) FROM instance_scope_event WHERE instance_id = 2 AND exec_id IS NULL"
        ),
        2
    );
    // The key/value rows are the session's.
    assert_eq!(
        one::<String>(
            &conn,
            "SELECT group_concat(session || '/' || key, ' ') FROM \
             (SELECT session, key FROM session_metadata ORDER BY key)"
        ),
        "s1/session s1/session_epoch_utc_nanos s1/summary.peak"
    );
    // Session time is read from the session's own clock origin.
    assert_eq!(
        one::<i64>(
            &conn,
            "SELECT started_at_session_nanos FROM v_executions_session WHERE exec_id = 1"
        ),
        4000
    );
    // No row of the copy refers to a row that is not there.
    assert_eq!(
        one::<i64>(&conn, "SELECT COUNT(*) FROM pragma_foreign_key_check"),
        0
    );
    // The recorded store is as it was.
    assert_eq!(schema_text(&recorded), before);
    assert_eq!(layout_of_file(&recorded).unwrap(), StoreLayout::Earlier);

    // A copy already in this build's layout is left as it is.
    let text = schema_text(&copy);
    drop(conn);
    drop(SqliteReporter::open_working_copy(&copy).unwrap());
    assert_eq!(schema_text(&copy), text);
}

#[test]
fn a_series_of_the_whole_session_is_anchored_to_the_session_alone() {
    let db = scratch("session-wide").join("metrics.db");
    let mut reporter = SqliteReporter::new(&db).unwrap();
    reporter.record_session("s1").unwrap();
    let mut snap = MetricSet::new(Duration::from_secs(1));
    snap.insert_gauge(
        "host_cpu",
        Labels::empty().with("session", "s1"),
        0.5,
        Instant::now(),
    );
    reporter.report(&snap);
    drop(reporter);
    let conn = Connection::open(&db).unwrap();
    assert_eq!(
        one::<Option<i64>>(&conn, "SELECT exec_id FROM metric_instance"),
        None
    );
    assert_eq!(one::<i64>(&conn, "SELECT COUNT(*) FROM sample_value"), 1);
    // No execution stands for "none".
    assert_eq!(one::<i64>(&conn, "SELECT COUNT(*) FROM executions"), 0);
    assert_eq!(
        one::<i64>(
            &conn,
            "SELECT COUNT(*) FROM instance_scope_event WHERE exec_id IS NULL AND event = 'enter'"
        ),
        1
    );
}

#[test]
fn each_session_has_its_own_rows_and_clock_origin() {
    let db = scratch("two-sessions").join("metrics.db");
    let mut reporter = SqliteReporter::new(&db).unwrap();
    reporter.record_session("s1").unwrap();
    reporter.insert_execution_start("s2", 1, "run", None, 42_000, "", "");
    reporter.record_session("s2").unwrap();
    reporter
        .set_session_metadata("s1", "summary.peak", "one")
        .unwrap();
    reporter
        .set_session_metadata("s2", "summary.peak", "two")
        .unwrap();
    // A stored table written again replaces itself, for its session.
    reporter
        .set_session_metadata("s2", "summary.peak", "three")
        .unwrap();
    // Recording a session again moves nothing.
    reporter.record_session("s2").unwrap();
    assert_eq!(reporter.sessions(), ["s1", "s2"]);
    drop(reporter);
    let conn = Connection::open(&db).unwrap();
    assert_eq!(
        one::<String>(
            &conn,
            "SELECT group_concat(session || '=' || value, ' ') FROM \
             (SELECT session, value FROM session_metadata \
              WHERE key = 'summary.peak' ORDER BY session)"
        ),
        "s1=one s2=three"
    );
    // A session with an execution takes its earliest start as its
    // origin; one with none takes the moment it was recorded.
    assert_eq!(
        super::session_value(&conn, "s2", super::EPOCH_KEY).as_deref(),
        Some("42000")
    );
    let first: i64 = super::session_value(&conn, "s1", super::EPOCH_KEY)
        .unwrap()
        .parse()
        .unwrap();
    assert!(first > 42_000);
    // A reader that names no session is given the first session's.
    assert_eq!(
        super::stored_value(&conn, "summary.peak").as_deref(),
        Some("one")
    );
}
