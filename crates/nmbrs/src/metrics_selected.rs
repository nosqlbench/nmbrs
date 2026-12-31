// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The series and samples a `nmbrs metrics` command reads for the
//! execution it was asked for (SRD-77 §Invariants, 6).
//!
//! `last`, `match`, `groups`, `list` and `show` each read a session's
//! store with statements of their own. What one execution means is not
//! theirs to say: it is the store reader's
//! ([`ExecutionRead`]). A series the execution recorded is read whole,
//! and a series of the whole session (a host measure, a tailed log) is
//! read over the stretch of the clock the execution ran in. Every
//! command builds its statements here, so they agree with each other
//! and with a query.

use nmbrs_metrics::queryapi::sqlite::ExecutionRead;

/// What a command reads: one execution, or every one.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Selected(Option<ExecutionRead>);

impl Selected {
    /// The read of `exec_id`, or of every execution for `None`.
    pub(crate) fn new(exec_id: Option<u64>) -> Self {
        Self(exec_id.map(ExecutionRead::of))
    }

    /// The statement that lists the series read: `columns` of
    /// `metric_instance mi`, in the order of their specs.
    pub(crate) fn series_sql(&self, columns: &str) -> String {
        let narrowed = self
            .0
            .map(|read| format!(" WHERE {}", read.series("mi")))
            .unwrap_or_default();
        format!("SELECT {columns} FROM metric_instance mi{narrowed} ORDER BY mi.spec")
    }

    /// The statement that reads `columns` of the samples of the series
    /// whose id is the statement's first parameter, ended by `tail`
    /// (an `ORDER BY`, a `LIMIT`).
    pub(crate) fn samples_of_one_sql(&self, columns: &str, tail: &str) -> String {
        self.samples_sql(columns, "sv.instance_id = ?1", tail)
    }

    /// The statement that reads `columns` of the samples of every
    /// series read, ended by `tail`.
    pub(crate) fn samples_of_all_sql(&self, columns: &str, tail: &str) -> String {
        self.samples_sql(columns, "1", tail)
    }

    /// `CROSS JOIN` holds the samples as the outer table: each is
    /// looked up to its series by row id, and the series are not
    /// walked with a scan of the samples for each.
    fn samples_sql(&self, columns: &str, only: &str, tail: &str) -> String {
        match self.0 {
            None => format!("SELECT {columns} FROM sample_value sv WHERE {only} {tail}"),
            Some(read) => format!(
                "SELECT {columns} FROM sample_value sv \
                 CROSS JOIN metric_instance mi ON mi.id = sv.instance_id \
                 WHERE {only} AND {} AND {} {tail}",
                read.series("mi"),
                read.sample("mi", "sv"),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Selected;
    use rusqlite::Connection;

    /// A store of one session `s` that ran execution 1 from 1000 ms to
    /// 2000 ms and execution 2 from 3000 ms to 4000 ms. `host` is the
    /// session's, sampled every 500 ms from 500 to 4500; `own` was
    /// recorded by each execution, once.
    fn store() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE executions (session TEXT, exec_id INTEGER,
                 started_at_nanos INTEGER, ended_at_nanos INTEGER);
             CREATE TABLE metric_instance (id INTEGER PRIMARY KEY, spec TEXT,
                 session TEXT, exec_id INTEGER);
             CREATE TABLE sample_value (instance_id INTEGER, timestamp_ms INTEGER,
                 interval_ms INTEGER, mean REAL);
             INSERT INTO executions VALUES ('s', 1, 1000000000, 2000000000);
             INSERT INTO executions VALUES ('s', 2, 3000000000, 4000000000);
             INSERT INTO metric_instance VALUES (1, 'host{session=\"s\"}', 's', NULL);
             INSERT INTO metric_instance VALUES (2, 'own{exec_id=\"1\"}', 's', 1);
             INSERT INTO metric_instance VALUES (3, 'own{exec_id=\"2\"}', 's', 2);
             INSERT INTO sample_value VALUES (2, 1500, 500, 10.0);
             INSERT INTO sample_value VALUES (3, 3500, 500, 20.0);",
        )
        .unwrap();
        for i in 1..=9 {
            conn.execute(
                "INSERT INTO sample_value VALUES (1, ?1, 500, ?2)",
                rusqlite::params![i * 500, (i * 500) as f64],
            )
            .unwrap();
        }
        conn
    }

    fn series(conn: &Connection, selected: Selected) -> Vec<i64> {
        let mut stmt = conn.prepare(&selected.series_sql("mi.id")).unwrap();
        let ids = stmt.query_map([], |row| row.get(0)).unwrap();
        ids.map(Result::unwrap).collect()
    }

    fn samples(conn: &Connection, selected: Selected, series: i64) -> Vec<f64> {
        let sql = selected.samples_of_one_sql("sv.mean", "ORDER BY sv.timestamp_ms");
        let mut stmt = conn.prepare(&sql).unwrap();
        let values = stmt.query_map([series], |row| row.get(0)).unwrap();
        values.map(Result::unwrap).collect()
    }

    #[test]
    fn one_execution_reads_its_own_series_and_the_sessions_over_its_span() {
        let conn = store();
        let first = Selected::new(Some(1));
        assert_eq!(series(&conn, first), [1, 2]);
        assert_eq!(samples(&conn, first, 1), [1500.0, 2000.0]);
        assert_eq!(samples(&conn, first, 2), [10.0]);
        // Another execution's series is not this one's.
        assert!(samples(&conn, first, 3).is_empty());

        let second = Selected::new(Some(2));
        assert_eq!(series(&conn, second), [1, 3]);
        assert_eq!(samples(&conn, second, 1), [3500.0, 4000.0]);
    }

    #[test]
    fn every_execution_reads_every_series_whole() {
        let conn = store();
        let all = Selected::new(None);
        assert_eq!(series(&conn, all), [1, 2, 3]);
        assert_eq!(samples(&conn, all, 1).len(), 9);
    }

    #[test]
    fn the_pass_over_all_samples_reads_what_the_per_series_reads_do() {
        let conn = store();
        let sql = Selected::new(Some(2)).samples_of_all_sql(
            "sv.instance_id, sv.mean",
            "ORDER BY sv.instance_id, sv.timestamp_ms",
        );
        let mut stmt = conn.prepare(&sql).unwrap();
        let rows: Vec<(i64, f64)> = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(rows, [(1, 3500.0), (1, 4000.0), (3, 20.0)]);
    }

    #[test]
    fn an_execution_the_session_did_not_run_reads_nothing() {
        let conn = store();
        let none = Selected::new(Some(7));
        assert!(series(&conn, none).is_empty());
        assert!(samples(&conn, none, 1).is_empty());
    }
}
