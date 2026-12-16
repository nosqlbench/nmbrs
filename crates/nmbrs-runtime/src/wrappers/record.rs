// SPDX-License-Identifier: Apache-2.0

//! `record_file` wrapper: one JSON line per execution, whatever the adapter.
//!
//! A coverage workload compares each op's answer from two servers that speak
//! the same protocol. The pg adapter has its own `results_file`; the others
//! have none. This wrapper writes, for any adapter, the op's terminal outcome
//! (after retries and `verify:`) as one line of JSON:
//!
//! ```json
//! {"op":"types__map","cycle":3,"status":"ok","rows":1,"body":[...],"fields":{...}}
//! {"op":"lwt__if_exists","cycle":4,"status":"error","scope":"op",
//!  "error_name":"Invalid","message":"...","fields":{...}}
//! ```
//!
//! `fields` is the op's static field map (its statement text before
//! substitution), so a reader can tell what was asked without the workload.
//!
//! Triggered by a non-empty `record_file:` on the op, which a workload
//! usually declares once in `params:` (op params inherit workload params)
//! and a run sets on the command line. An empty value leaves it off.
//!
//! A line that cannot be written fails the op as the adapter-level error
//! `RecordFile`: a comparison that silently lost an answer would report the
//! op as missing, not as the I/O failure it was.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use crate::adapter::{AdapterError, ExecutionError, OpDispenser, OpResult, WrappingDispenser};
use crate::wrapper_registry::{WrapperName, WrapperRegistration, WrapperSubject};

/// SRD-32a wrapper name.
pub const NAME: WrapperName = WrapperName::new("record_file");

/// The op field (and usual workload param) that names the file.
pub const FIELD: &str = "record_file";

/// The record path an op template names, if any. Empty means off.
pub fn path_of(params: &HashMap<String, serde_json::Value>) -> Option<String> {
    params
        .get(FIELD)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// Trigger: the op carries a `record_file` field at all. An empty value
/// (a workload's default) still selects the wrapper, which then installs
/// nothing; otherwise field ownership would reject every op of a workload
/// that declares `record_file: ""` and is run without one.
fn triggers(s: WrapperSubject) -> bool {
    s.op().is_some_and(|t| t.params.contains_key(FIELD))
}

fn describe_assignment(s: WrapperSubject) -> Option<String> {
    let path = path_of(&s.op()?.params)?;
    Some(format!("record_file: {path} (one JSON line per execution)"))
}

inventory::submit! {
    WrapperRegistration {
        name: NAME,
        owned_fields: &[FIELD],
        triggers,
        requires_inner: &[super::traverse::NAME],
        forbids_outer: &[],
        mutually_exclusive_with: &[],
        describe_assignment,
        levels: &[crate::wrapper_registry::WrapperLevel::Op],
    }
}

type SharedFile = Arc<Mutex<std::fs::File>>;

/// One open handle per path for the whole process, so every op that
/// records to a file appends through the same handle and lines never
/// interleave.
fn open_shared(path: &Path) -> std::io::Result<SharedFile> {
    static FILES: OnceLock<Mutex<HashMap<PathBuf, SharedFile>>> = OnceLock::new();
    let files = FILES.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = files.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(f) = map.get(path) {
        return Ok(f.clone());
    }
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    let shared = Arc::new(Mutex::new(file));
    map.insert(path.to_path_buf(), shared.clone());
    Ok(shared)
}

/// The JSON line for one execution's outcome.
pub fn record_line(
    op: &str,
    cycle: u64,
    fields: &serde_json::Value,
    outcome: &Result<OpResult, ExecutionError>,
) -> serde_json::Value {
    let mut line = serde_json::json!({ "op": op, "cycle": cycle });
    let obj = line.as_object_mut().expect("a json! object literal");
    match outcome {
        Ok(r) if r.skipped => {
            obj.insert("status".into(), "skipped".into());
        }
        Ok(r) => {
            obj.insert("status".into(), "ok".into());
            match &r.body {
                Some(b) => {
                    obj.insert("rows".into(), b.element_count().into());
                    obj.insert("body".into(), b.to_json());
                }
                None => {
                    obj.insert("rows".into(), 0.into());
                    obj.insert("body".into(), serde_json::Value::Null);
                }
            }
        }
        Err(e) => {
            obj.insert("status".into(), "error".into());
            let scope = if e.is_adapter_level() {
                "adapter"
            } else {
                "op"
            };
            obj.insert("scope".into(), scope.into());
            obj.insert("error_name".into(), e.error().error_name.clone().into());
            obj.insert("message".into(), e.error().message.clone().into());
        }
    }
    obj.insert("fields".into(), fields.clone());
    line
}

/// Writes every execution's outcome to a shared JSONL file.
pub struct RecordDispenser {
    inner: Arc<dyn OpDispenser>,
    op_name: String,
    fields: serde_json::Value,
    path: PathBuf,
    file: SharedFile,
}

impl RecordDispenser {
    /// Wrap `inner`, opening (or sharing) the file at `path`. A file that
    /// cannot be opened is an init error naming the path.
    pub fn wrap(
        inner: Arc<dyn OpDispenser>,
        op_name: String,
        fields: serde_json::Value,
        path: &str,
    ) -> Result<Arc<dyn OpDispenser>, String> {
        let path = PathBuf::from(path);
        let file = open_shared(&path).map_err(|e| {
            format!(
                "op '{op_name}': record_file '{}' cannot be opened: {e}",
                path.display()
            )
        })?;
        Ok(Arc::new(Self {
            inner,
            op_name,
            fields,
            path,
            file,
        }))
    }

    fn write(&self, line: &serde_json::Value) -> std::io::Result<()> {
        let mut text = serde_json::to_string(line).map_err(std::io::Error::other)?;
        text.push('\n');
        let mut f = self.file.lock().unwrap_or_else(|p| p.into_inner());
        f.write_all(text.as_bytes())?;
        f.flush()
    }
}

impl WrappingDispenser for RecordDispenser {}

impl OpDispenser for RecordDispenser {
    fn execute<'a>(
        &'a self,
        cycle: u64,
        ctx: &'a crate::fixture::ExecCtx<'a>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<OpResult, ExecutionError>> + Send + 'a>,
    > {
        Box::pin(async move {
            let outcome = self.inner.execute(cycle, ctx).await;
            let line = record_line(&self.op_name, cycle, &self.fields, &outcome);
            if let Err(e) = self.write(&line) {
                return Err(ExecutionError::Adapter(AdapterError {
                    error_name: "RecordFile".into(),
                    message: format!(
                        "op '{}': cannot write record_file '{}': {e}",
                        self.op_name,
                        self.path.display()
                    ),
                    retryable: false,
                }));
            }
            outcome
        })
    }

    fn inner_dispenser(&self) -> Option<&dyn OpDispenser> {
        Some(self.inner.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{JsonBody, TextBody};

    fn fields() -> serde_json::Value {
        serde_json::json!({"stmt": "SELECT 1"})
    }

    #[test]
    fn ok_outcome_records_body_and_rows() {
        let r: Result<OpResult, ExecutionError> = Ok(OpResult {
            body: Some(Box::new(JsonBody(serde_json::json!([{"a": 1}, {"a": 2}])))),
            skipped: false,
        });
        let line = record_line("q", 7, &fields(), &r);
        assert_eq!(line["status"], "ok");
        assert_eq!(line["rows"], 2);
        assert_eq!(line["cycle"], 7);
        assert_eq!(line["body"][1]["a"], 2);
        assert_eq!(line["fields"]["stmt"], "SELECT 1");
    }

    #[test]
    fn bodyless_ok_records_null_body() {
        let r: Result<OpResult, ExecutionError> = Ok(OpResult::default());
        let line = record_line("ddl", 0, &fields(), &r);
        assert_eq!(line["status"], "ok");
        assert_eq!(line["rows"], 0);
        assert!(line["body"].is_null());
    }

    #[test]
    fn error_outcome_records_name_message_and_scope() {
        let r: Result<OpResult, ExecutionError> = Err(ExecutionError::Adapter(AdapterError {
            error_name: "Invalid".into(),
            message: "no such table".into(),
            retryable: false,
        }));
        let line = record_line("q", 1, &fields(), &r);
        assert_eq!(line["status"], "error");
        assert_eq!(line["scope"], "adapter");
        assert_eq!(line["error_name"], "Invalid");
        assert_eq!(line["message"], "no such table");
        assert!(line.get("body").is_none());
    }

    #[test]
    fn skipped_outcome_is_named() {
        let line = record_line("q", 1, &fields(), &Ok(OpResult::skipped()));
        assert_eq!(line["status"], "skipped");
    }

    #[test]
    fn empty_value_is_off() {
        let mut p = HashMap::new();
        p.insert(FIELD.to_string(), serde_json::json!("  "));
        assert_eq!(path_of(&p), None);
        p.insert(FIELD.to_string(), serde_json::json!("/x/r.jsonl"));
        assert_eq!(path_of(&p).as_deref(), Some("/x/r.jsonl"));
    }

    #[tokio::test]
    async fn lines_from_two_ops_share_one_file() {
        let dir = std::env::temp_dir().join(format!("nmbrs-record-{}", std::process::id()));
        let path = dir.join("r.jsonl");
        if path.exists() {
            std::fs::remove_file(&path).expect("remove a stale test file");
        }
        let a = open_shared(&path).expect("open");
        let b = open_shared(&path).expect("open again");
        assert!(Arc::ptr_eq(&a, &b), "one handle per path");
        let text = TextBody("x".into());
        let r: Result<OpResult, ExecutionError> = Ok(OpResult {
            body: Some(Box::new(text)),
            skipped: false,
        });
        for op in ["a", "b"] {
            let mut t = serde_json::to_string(&record_line(op, 0, &fields(), &r)).unwrap();
            t.push('\n');
            a.lock().unwrap().write_all(t.as_bytes()).unwrap();
        }
        let got = std::fs::read_to_string(&path).unwrap();
        let ops: Vec<String> = got
            .lines()
            .map(|l| {
                serde_json::from_str::<serde_json::Value>(l).unwrap()["op"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(ops, ["a", "b"]);
        std::fs::remove_dir_all(&dir).expect("clean up the test directory");
    }
}
