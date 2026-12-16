// SPDX-License-Identifier: Apache-2.0

//! What an op returns, and the record of each execution.

use std::any::Any;
use std::io::Write as _;
use std::sync::Mutex;

use nmbrs_runtime::adapter::ResultBody;

/// The result of one statement: its columns and rows, or the count of
/// rows a write affected.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PgResultBody {
    pub columns: Vec<String>,
    /// One array per row, cells in column order.
    pub rows: Vec<Vec<serde_json::Value>>,
    /// Rows a write affected (`INSERT`, `UPDATE`, `DELETE`, `COPY`); 0
    /// for a query.
    pub affected: u64,
}

impl ResultBody for PgResultBody {
    /// Rows as objects keyed by column name, as the CQL adapter's
    /// bodies are, so `verify:` and `result:` paths read `rows[0].name`.
    /// Where two columns share a name, the later one is the one an
    /// object keeps; [`PgResultBody::rows`] has both.
    fn to_json(&self) -> serde_json::Value {
        serde_json::Value::Array(
            self.rows
                .iter()
                .map(|row| {
                    serde_json::Value::Object(
                        self.columns
                            .iter()
                            .cloned()
                            .zip(row.iter().cloned())
                            .collect(),
                    )
                })
                .collect(),
        )
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    /// Rows returned by a query, else rows affected by a write.
    fn element_count(&self) -> u64 {
        if self.rows.is_empty() {
            self.affected
        } else {
            self.rows.len() as u64
        }
    }
}

/// The outcome of one execution, as `results_file` records it.
pub struct Outcome<'a> {
    pub op: &'a str,
    pub cycle: u64,
    pub start_unix_ns: u128,
    pub elapsed_ns: u128,
    pub result: Result<&'a PgResultBody, (&'a str, &'a str)>,
    /// Write the result's columns and rows, not only their count.
    pub with_rows: bool,
}

/// The `results_file`: one JSON line per execution, written as it ends.
pub struct Recorder {
    path: String,
    file: Mutex<std::io::BufWriter<std::fs::File>>,
}

impl Recorder {
    /// Open `path` for appending, creating it when absent.
    pub fn open(path: &str) -> Result<Self, String> {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|e| format!("pg: cannot open results_file '{path}': {e}"))?;
        Ok(Self {
            path: path.to_string(),
            file: Mutex::new(std::io::BufWriter::new(file)),
        })
    }

    /// Append one execution's line and flush it, so a run that stops
    /// keeps every line written before it stopped.
    pub fn record(&self, outcome: &Outcome<'_>) -> Result<(), String> {
        let mut line = serde_json::json!({
            "op": outcome.op,
            "cycle": outcome.cycle,
            "start_unix_ns": outcome.start_unix_ns.to_string(),
            "elapsed_ns": outcome.elapsed_ns.to_string(),
        });
        let fields = line.as_object_mut().expect("built as an object");
        match outcome.result {
            Ok(body) => {
                fields.insert("status".into(), "ok".into());
                fields.insert("rows".into(), body.rows.len().into());
                fields.insert("affected".into(), body.affected.into());
                if outcome.with_rows {
                    fields.insert("columns".into(), body.columns.clone().into());
                    fields.insert(
                        "data".into(),
                        serde_json::Value::Array(
                            body.rows
                                .iter()
                                .map(|row| serde_json::Value::Array(row.clone()))
                                .collect(),
                        ),
                    );
                }
            }
            Err((error_name, message)) => {
                fields.insert("status".into(), "error".into());
                fields.insert("error_name".into(), error_name.into());
                fields.insert("message".into(), message.into());
            }
        }
        let mut file = self.file.lock().expect("results_file lock poisoned");
        serde_json::to_writer(&mut *file, &line)
            .map_err(|e| e.to_string())
            .and_then(|()| file.write_all(b"\n").map_err(|e| e.to_string()))
            .and_then(|()| file.flush().map_err(|e| e.to_string()))
            .map_err(|e| format!("pg: cannot write results_file '{}': {e}", self.path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_counts_its_rows_and_a_write_its_affected_rows() {
        let query = PgResultBody {
            columns: vec!["a".into(), "b".into()],
            rows: vec![vec![1.into(), "x".into()]],
            affected: 0,
        };
        assert_eq!(query.element_count(), 1);
        assert_eq!(query.to_json(), serde_json::json!([{"a": 1, "b": "x"}]));
        let write = PgResultBody {
            affected: 1000,
            ..Default::default()
        };
        assert_eq!(write.element_count(), 1000);
    }

    #[test]
    fn each_execution_is_one_line() {
        let dir = std::env::temp_dir().join(format!("nmbrs-pg-rec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("results.jsonl");
        let recorder = Recorder::open(path.to_str().unwrap()).unwrap();
        let body = PgResultBody {
            columns: vec!["n".into()],
            rows: vec![vec![3.into()]],
            affected: 0,
        };
        for (cycle, result) in [(0, Ok(&body)), (1, Err(("Timeout", "57014")))] {
            recorder
                .record(&Outcome {
                    op: "q1",
                    cycle,
                    start_unix_ns: 1,
                    elapsed_ns: 2,
                    result,
                    with_rows: true,
                })
                .unwrap();
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["data"], serde_json::json!([[3]]));
        assert_eq!(lines[1]["status"], "error");
        assert_eq!(lines[1]["error_name"], "Timeout");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
