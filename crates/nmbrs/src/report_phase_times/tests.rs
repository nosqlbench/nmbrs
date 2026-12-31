// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Tests of phase times as series.

use super::*;

fn pairs(text: &str) -> Vec<(String, String)> {
    scope_labels(text)
}

fn owned(labels: &[(&str, &str)]) -> Vec<(String, String)> {
    labels
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[test]
fn a_label_text_is_a_group_per_scope() {
    assert_eq!(pairs(""), owned(&[]));
    assert_eq!(pairs("(depth=10)"), owned(&[("depth", "10")]));
    assert_eq!(
        pairs("(depth=10), (stage=before, dataset=small)"),
        owned(&[("depth", "10"), ("stage", "before"), ("dataset", "small")])
    );
}

/// The text quotes nothing: a piece with no `name=` in front is the
/// rest of the value before it.
#[test]
fn a_value_holding_a_separator_keeps_it() {
    assert_eq!(
        pairs("(note=a, b), (k=1)"),
        owned(&[("note", "a, b"), ("k", "1")])
    );
    assert_eq!(pairs("(expr=x), (y)"), owned(&[("expr", "x), (y")]));
    assert_eq!(
        pairs("(url=http://h/?a=1)"),
        owned(&[("url", "http://h/?a=1")])
    );
}

/// A db with the outcomes of two executions of one phase and one of
/// another.
fn db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE executions (
            session TEXT NOT NULL, exec_id INTEGER NOT NULL,
            PRIMARY KEY (session, exec_id));
         INSERT INTO executions VALUES ('s', 1), ('s', 2);
         CREATE TABLE phase_outcomes (
            session TEXT NOT NULL, exec_id INTEGER NOT NULL, phase_name TEXT NOT NULL,
            phase_labels TEXT NOT NULL, status TEXT NOT NULL, duration_secs REAL NOT NULL,
            started_at_nanos INTEGER NOT NULL, ended_at_nanos INTEGER NOT NULL,
            PRIMARY KEY (session, exec_id, phase_name, phase_labels));
         INSERT INTO phase_outcomes VALUES
            ('s', 1, 'load', '(depth=10)', 'completed', 2.0, 1000000000, 3000000000),
            ('s', 2, 'load', '(depth=10)', 'completed', 4.0, 5000000000, 9000000000),
            ('s', 1, 'gate', '', 'completed', 1.5, 3500000000, 5000000000),
            ('s', 1, 'never', '', 'skipped', 0.0, 0, 0);",
    )
    .unwrap();
    conn
}

fn value(series: &[Series], name: &str, phase: &str) -> Vec<f64> {
    series
        .iter()
        .filter(|s| {
            let has = |k: &str, v: &str| s.labels.iter().any(|(lk, lv)| lk == k && lv == v);
            has("__name__", name) && has("phase", phase)
        })
        .map(|s| s.samples[0].value)
        .collect()
}

#[test]
fn a_phase_that_ran_has_its_three_times_and_one_that_did_not_has_none() {
    let series = series(&db(), ExecutionSelection::LatestPerInstance, 42).unwrap();
    assert_eq!(value(&series, STARTED, "gate"), [3.5e9]);
    assert_eq!(value(&series, ENDED, "gate"), [5.0e9]);
    assert_eq!(value(&series, DURATION, "gate"), [1.5e9]);
    assert!(value(&series, STARTED, "never").is_empty());
    assert!(series.iter().all(|s| s.samples[0].timestamp_ms == 42));

    let load = series
        .iter()
        .find(|s| {
            s.labels.contains(&("__name__".into(), ENDED.into()))
                && value(&[(*s).clone()], ENDED, "load").len() == 1
        })
        .expect("the load phase's end");
    assert!(load.labels.contains(&("depth".into(), "10".into())));
    assert!(load.labels.contains(&("exec_id".into(), "2".into())));
    // A phase's times carry its session, as its metrics do.
    assert!(load.labels.contains(&("session".into(), "s".into())));
}

/// Where the store holds two sessions (SRD-116 §13), each one's phases
/// are its own: told apart by `session`, and each read from its own
/// session's newest execution, whatever number the other's has.
#[test]
fn two_sessions_phases_are_each_read_from_their_own_newest_execution() {
    let conn = db();
    conn.execute_batch(
        "INSERT INTO executions VALUES ('t', 1);
         INSERT INTO phase_outcomes VALUES
            ('t', 1, 'load', '(depth=10)', 'completed', 6.0, 2000000000, 8000000000);",
    )
    .unwrap();
    let of = |selection| -> Vec<(String, f64)> {
        let mut found: Vec<(String, f64)> = series(&conn, selection, 0)
            .unwrap()
            .iter()
            .filter(|s| {
                s.labels.contains(&("__name__".into(), DURATION.into()))
                    && s.labels.contains(&("phase".into(), "load".into()))
            })
            .map(|s| {
                let session = s
                    .labels
                    .iter()
                    .find(|(key, _)| key == "session")
                    .map(|(_, value)| value.clone())
                    .unwrap_or_default();
                (session, s.samples[0].value)
            })
            .collect();
        found.sort_by(|a, b| a.0.cmp(&b.0));
        found
    };
    let newest = [("s".to_string(), 4.0e9), ("t".to_string(), 6.0e9)];
    assert_eq!(of(ExecutionSelection::LatestPerInstance), newest);
    assert_eq!(of(ExecutionSelection::Latest), newest);
}

#[test]
fn the_newest_execution_of_a_phase_is_the_one_read() {
    let conn = db();
    let of = |selection| value(&series(&conn, selection, 0).unwrap(), DURATION, "load");
    assert_eq!(of(ExecutionSelection::LatestPerInstance), [4.0e9]);
    assert_eq!(of(ExecutionSelection::All), [2.0e9, 4.0e9]);
    assert_eq!(of(ExecutionSelection::Specific(1)), [2.0e9]);
    assert_eq!(of(ExecutionSelection::Latest), [4.0e9]);
    // The gate ran only in the first execution: the newest execution
    // of the session does not hold it, the newest of the phase does.
    let gate = |selection| value(&series(&conn, selection, 0).unwrap(), DURATION, "gate");
    assert!(gate(ExecutionSelection::Latest).is_empty());
    assert_eq!(gate(ExecutionSelection::LatestPerInstance), [1.5e9]);
}

/// The latest execution is the newest the session started. One that
/// has started and finished no phase is already it, and holds no
/// phase's times yet.
#[test]
fn an_execution_that_has_finished_no_phase_is_the_latest() {
    let conn = db();
    conn.execute_batch("INSERT INTO executions VALUES ('s', 3);")
        .unwrap();
    let load = |selection| value(&series(&conn, selection, 0).unwrap(), DURATION, "load");
    assert!(load(ExecutionSelection::Latest).is_empty());
    assert_eq!(load(ExecutionSelection::Specific(2)), [4.0e9]);
    assert_eq!(load(ExecutionSelection::LatestPerInstance), [4.0e9]);
}

#[test]
fn a_db_from_before_phase_times_were_stored_has_none() {
    let conn = Connection::open_in_memory().unwrap();
    assert!(
        series(&conn, ExecutionSelection::All, 0)
            .unwrap()
            .is_empty()
    );
    conn.execute_batch("CREATE TABLE phase_outcomes (session TEXT, phase_name TEXT);")
        .unwrap();
    assert!(
        series(&conn, ExecutionSelection::All, 0)
            .unwrap()
            .is_empty()
    );
}
