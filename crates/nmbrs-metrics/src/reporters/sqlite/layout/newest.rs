// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A session's newest execution (SRD-77 §Invariants, 6).
//!
//! "The latest execution" is one thing for every reader: the
//! highest-numbered row of the session's `executions`. An execution is
//! in that table from the moment it starts, so one that has started
//! and has stored nothing else yet is already the newest. It is not
//! the newest execution that recorded some family, stored some key or
//! finished some phase: a reader that wants the newest value of each
//! thing asks for that by its own name (the newest execution of each
//! series is `ExecutionSelection::LatestPerInstance`).
//!
//! No execution is numbered 0. The earlier store layout wrote a row
//! numbered 0 to stand for the series of the whole session, and it is
//! not counted.

use rusqlite::Connection;

/// The SQL expression for the newest execution of the session that the
/// SQL expression `session` names, or NULL where it ran none.
pub fn newest_execution(session: &str) -> String {
    format!(
        "(SELECT MAX(newest.exec_id) FROM executions newest \
          WHERE newest.session = {session} AND newest.exec_id > 0)"
    )
}

/// The newest execution in a store that holds one session, or `None`
/// where the session ran none or the store has no `executions` table.
pub fn newest_execution_in(conn: &Connection) -> Option<u64> {
    conn.query_row(
        "SELECT MAX(exec_id) FROM executions WHERE exec_id > 0",
        [],
        |row| row.get::<_, Option<i64>>(0),
    )
    .ok()
    .flatten()
    .and_then(|id| u64::try_from(id).ok())
}

#[cfg(test)]
mod tests {
    use super::{newest_execution, newest_execution_in};
    use rusqlite::Connection;

    fn store(rows: &[(&str, i64)]) -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE executions (session TEXT, exec_id INTEGER);")
            .unwrap();
        for (session, exec_id) in rows {
            conn.execute(
                "INSERT INTO executions VALUES (?1, ?2)",
                rusqlite::params![session, exec_id],
            )
            .unwrap();
        }
        conn
    }

    #[test]
    fn the_newest_is_the_highest_numbered_execution_of_the_session() {
        let conn = store(&[("a", 1), ("a", 3), ("a", 2), ("b", 1)]);
        let of = |session: &str| -> Option<i64> {
            let sql = format!("SELECT {}", newest_execution("?1"));
            conn.query_row(&sql, [session], |row| row.get(0)).unwrap()
        };
        assert_eq!(of("a"), Some(3));
        assert_eq!(of("b"), Some(1));
        assert_eq!(of("c"), None);
    }

    #[test]
    fn a_row_numbered_0_is_no_execution() {
        assert_eq!(newest_execution_in(&store(&[("a", 0)])), None);
        assert_eq!(newest_execution_in(&store(&[("a", 0), ("a", 2)])), Some(2));
    }

    #[test]
    fn a_store_with_no_executions_has_no_newest() {
        assert_eq!(newest_execution_in(&store(&[])), None);
        let bare = Connection::open_in_memory().unwrap();
        assert_eq!(newest_execution_in(&bare), None);
    }
}
