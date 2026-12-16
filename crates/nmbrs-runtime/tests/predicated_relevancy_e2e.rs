// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Relevancy and admission under a predicate (SRD-115 §4.5, §4.8),
//! driven through `ValidatingDispenser` as a predicated search drives
//! it: a ground-truth row padded with sentinels where the predicate
//! admits fewer than `k` rows, a result that is legitimately shorter
//! than the retrieval window, and the list of rows the predicate
//! admits.
//!
//! Each test stands in for one cycle of a filtered probe. The inner
//! dispenser returns the keys a target would; a [`CycleValues`] wire
//! source supplies what the dataset would publish for that query.

use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;

use nmbrs_metrics::labels::Labels;
use nmbrs_runtime::adapter::{
    ExecCtx, ExecutionError, OpDispenser, OpResult, ResolvedFields, ResultBody,
};
use nmbrs_runtime::bound_op::OpBinding;
use nmbrs_runtime::fixture::ScopeFixture;
use nmbrs_runtime::validation::{ValidatingDispenser, ValidationMetrics};
use nmbrs_runtime::wires::WireSource;
use polydat::ast::{SliceArc, Value};
use polydat::dataset_value::DatasetValue;
use polydat::dataset_value::vectordata::ground_truth::OrdinalSet;
/// The interpreter kernel of `source` under default compile options.
fn interpreter_kernel(
    source: &str,
) -> Result<polydat::kernel::PolydatKernel, polydat::KernelError> {
    polydat::dsl::compile_interpreter(source, &polydat::dsl::CompileOptions::default())
}
use polydat::kernel::PolydatProgram;

/// A result body of rows with one `key` column, as a CQL
/// `SELECT key ...` returns.
#[derive(Debug)]
struct KeyRows(Vec<i64>);

impl ResultBody for KeyRows {
    fn to_json(&self) -> serde_json::Value {
        serde_json::Value::Array(
            self.0
                .iter()
                .map(|k| serde_json::json!({ "key": k.to_string() }))
                .collect(),
        )
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn element_count(&self) -> u64 {
        self.0.len() as u64
    }
}

/// The target: returns the same keys every cycle.
struct Returns(Vec<i64>);

impl OpDispenser for Returns {
    fn execute<'a>(
        &'a self,
        _cycle: u64,
        _ctx: &'a ExecCtx<'a>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<OpResult, ExecutionError>> + Send + 'a>,
    > {
        let keys = self.0.clone();
        Box::pin(async move {
            Ok(OpResult {
                body: Some(Box::new(KeyRows(keys))),
                skipped: false,
            })
        })
    }
}

/// What the dataset publishes for the cycle's query.
struct CycleValues(HashMap<&'static str, Value>);

impl CycleValues {
    /// A query whose live neighbors are `ground_truth`, as the dataset
    /// layer delivers them (no padding), and whose predicate admits
    /// `admitted`.
    fn query(ground_truth: &[i64], admitted: &[u64]) -> Self {
        Self(HashMap::from([
            (
                "ground_truth",
                Value::VecI64(SliceArc::from_vec(ground_truth.to_vec())),
            ),
            (
                "admitted",
                Value::Dataset(DatasetValue::AdmittedRows(Arc::new(
                    OrdinalSet::from_ordinals(admitted),
                ))),
            ),
            ("admitted_count", Value::U64(admitted.len() as u64)),
        ]))
    }
}

impl WireSource for CycleValues {
    fn get(&self, name: &str) -> Option<Value> {
        self.0.get(name).cloned()
    }
    fn names(&self) -> Box<dyn Iterator<Item = String> + '_> {
        Box::new(self.0.keys().map(|k| k.to_string()))
    }
}

/// A program declaring the three wires, so the wrapper's
/// construction-time pull registration finds them.
fn program() -> Arc<PolydatProgram> {
    interpreter_kernel(PROBE_WIRES)
        .expect("the wires a predicated probe reads")
        .program()
        .clone()
}

/// The wires a predicated probe reads.
const PROBE_WIRES: &str = "input cycle: u64\n\
                           extern ground_truth: str =\"\"\n\
                           extern admitted: admitted_rows\n\
                           extern admitted_count: u64 = 0\n";

/// An op with no matter of its own, bound against a phase compiled from
/// `source`: what the validation wrapper reads construction-time values
/// from and resolves its names against.
fn bind_op_under(source: &str) -> OpBinding {
    nmbrs_runtime::synthesis::OpBuilder::new(
        interpreter_kernel(source).expect("the phase compiles"),
    )
    .bind_op("op")
}

/// A filtered probe at depth `k`, retrieval window `r`, with the given
/// `evaluations:` members hoisted as the parser hoists them.
fn probe(evaluations: serde_json::Value) -> nmbrs_workload::model::ParsedOp {
    let mut op = nmbrs_workload::model::ParsedOp::simple(
        "select_ann_filtered",
        "SELECT key FROM t WHERE f = ? ORDER BY value ANN OF ? LIMIT 5",
    );
    for (kind, block) in evaluations.as_object().expect("a mapping of evaluations") {
        op.params.insert(kind.clone(), block.clone());
    }
    op
}

fn relevancy_with_admitted() -> serde_json::Value {
    serde_json::json!({
        "actual": "key",
        "expected": "ground_truth",
        "k": 5,
        "r": 5,
        "admitted": "admitted_count",
        "functions": ["recall", "recall_attainable"],
    })
}

fn wrap(
    target: Vec<i64>,
    op: &nmbrs_workload::model::ParsedOp,
) -> Result<(Arc<dyn OpDispenser>, Arc<ValidationMetrics>), String> {
    wrap_target(Arc::new(Returns(target)), op)
}

/// A target that replies with this JSON body every cycle, or with no
/// response at all.
struct Replies(Option<serde_json::Value>);

impl OpDispenser for Replies {
    fn execute<'a>(
        &'a self,
        _cycle: u64,
        _ctx: &'a ExecCtx<'a>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<OpResult, ExecutionError>> + Send + 'a>,
    > {
        let body = self.0.clone();
        Box::pin(async move {
            Ok(OpResult {
                body: body
                    .map(|b| Box::new(nmbrs_runtime::adapter::JsonBody(b)) as Box<dyn ResultBody>),
                skipped: false,
            })
        })
    }
}

fn wrap_target(
    target: Arc<dyn OpDispenser>,
    op: &nmbrs_workload::model::ParsedOp,
) -> Result<(Arc<dyn OpDispenser>, Arc<ValidationMetrics>), String> {
    let binding = bind_op_under(PROBE_WIRES);
    let mut fx = ScopeFixture::new(binding.program().clone());
    let (wrapped, metrics) = ValidatingDispenser::wrap(
        target,
        op,
        &Labels::of("session", "test"),
        &binding,
        &mut fx,
    )?;
    Ok((wrapped, metrics.expect("an evaluation was declared")))
}

/// Run one cycle and return what the wrapper made of it.
async fn run(
    wrapped: &Arc<dyn OpDispenser>,
    values: &CycleValues,
) -> Result<OpResult, ExecutionError> {
    let program = program();
    let fx = ScopeFixture::new(program.clone());
    let plan = fx.seal();
    let mut kernel = polydat::KernelProgram::create_kernel(program);
    let pulls = plan.resolve(kernel.as_mut());
    let fields = ResolvedFields::new(Vec::new(), Vec::new());
    let ctx = ExecCtx::with_wires(&fields, &pulls, values);
    wrapped.execute(0, &ctx).await
}

fn scores(metrics: &ValidationMetrics, function: &str) -> (usize, f64) {
    let snap = metrics.relevancy_stats[function].snapshot();
    (snap.len(), snap.mean())
}

fn op_error(result: Result<OpResult, ExecutionError>) -> (String, String) {
    match result {
        Err(ExecutionError::Op(e)) => (e.error_name, e.message),
        Err(other) => panic!("expected an op error, got {other:?}"),
        Ok(_) => panic!("expected an op error, got a result"),
    }
}

/// Three rows qualify at depth five and the target returns all three:
/// strict recall reads 3/5 by construction, attainable recall reads 1.
#[tokio::test]
async fn a_short_row_found_in_full_reads_through_on_attainable_recall() {
    let op = probe(serde_json::json!({ "relevancy": relevancy_with_admitted() }));
    let (wrapped, metrics) = wrap(vec![7, 3, 12], &op).unwrap();
    let query = CycleValues::query(&[3, 7, 12], &[3, 7, 12]);

    run(&wrapped, &query)
        .await
        .expect("three of three admitted rows");

    let (n, recall) = scores(&metrics, "recall");
    assert_eq!(n, 1);
    assert!(
        (recall - 0.6).abs() < 1e-9,
        "strict recall divides by k: {recall}"
    );
    let (n, attainable) = scores(&metrics, "recall_attainable");
    assert_eq!(n, 1);
    assert!(
        (attainable - 1.0).abs() < 1e-9,
        "everything there was: {attainable}"
    );
    assert_eq!(metrics.empty_rows(), 0);
}

/// A key that names no row scores nothing, and a missed neighbor
/// counts against attainable recall.
#[tokio::test]
async fn a_key_that_names_no_row_is_never_a_hit() {
    let op = probe(serde_json::json!({ "relevancy": {
        "actual": "key", "expected": "ground_truth", "k": 5,
        "functions": ["recall", "recall_attainable"],
    }}));
    let (wrapped, metrics) = wrap(vec![3, -1, -1], &op).unwrap();
    let query = CycleValues::query(&[3, 7, 12], &[3, 7, 12]);

    run(&wrapped, &query).await.expect("scored");

    let (_, recall) = scores(&metrics, "recall");
    assert!((recall - 0.2).abs() < 1e-9, "one neighbor of k=5: {recall}");
    let (_, attainable) = scores(&metrics, "recall_attainable");
    assert!(
        (attainable - 1.0 / 3.0).abs() < 1e-9,
        "one of three: {attainable}"
    );
}

/// A predicate that admits nothing: the correct result is empty. It
/// has no attainable recall, and it is counted instead of scored.
#[tokio::test]
async fn a_row_with_no_neighbors_is_counted_not_scored() {
    let op = probe(serde_json::json!({ "relevancy": relevancy_with_admitted() }));
    let (wrapped, metrics) = wrap(vec![], &op).unwrap();
    let query = CycleValues::query(&[], &[]);

    run(&wrapped, &query)
        .await
        .expect("an empty result is correct here");

    assert_eq!(metrics.empty_rows(), 1);
    assert_eq!(
        scores(&metrics, "recall_attainable").0,
        0,
        "no score recorded"
    );
    let (n, recall) = scores(&metrics, "recall");
    assert_eq!(
        (n, recall),
        (1, 0.0),
        "strict recall reads zero by construction"
    );
}

/// Without `admitted:` the retrieval-window contract is what it was:
/// exactly `r` rows.
#[tokio::test]
async fn without_an_admitted_count_a_short_result_breaks_the_window() {
    let op = probe(serde_json::json!({ "relevancy": {
        "actual": "key", "expected": "ground_truth", "k": 5, "r": 5,
    }}));
    let (wrapped, _) = wrap(vec![7, 3, 12], &op).unwrap();
    let query = CycleValues::query(&[3, 7, 12], &[3, 7, 12]);

    let (name, message) = op_error(run(&wrapped, &query).await);
    assert_eq!(name, "relevancy_error");
    assert!(message.contains("expected exactly r=5"), "{message}");
}

/// With it, the window is `min(r, admitted)` exactly: fewer rows than
/// qualify is a target dropping rows, and it fails as loudly as a
/// short result did before.
#[tokio::test]
async fn a_result_shorter_than_what_is_admitted_breaks_the_window() {
    let op = probe(serde_json::json!({ "relevancy": relevancy_with_admitted() }));
    let (wrapped, _) = wrap(vec![7, 3], &op).unwrap();
    let query = CycleValues::query(&[3, 7, 12], &[3, 7, 12]);

    let (name, message) = op_error(run(&wrapped, &query).await);
    assert_eq!(name, "relevancy_error");
    assert!(message.contains("expected exactly 3 results"), "{message}");
    assert!(message.contains("admits 3 rows"), "{message}");
}

/// More rows than the predicate admits cannot all be admitted rows.
#[tokio::test]
async fn a_result_longer_than_what_is_admitted_breaks_the_window() {
    let op = probe(serde_json::json!({ "relevancy": relevancy_with_admitted() }));
    let (wrapped, _) = wrap(vec![7, 3, 12, 40], &op).unwrap();
    let query = CycleValues::query(&[3, 7, 12], &[3, 7, 12]);

    let (name, message) = op_error(run(&wrapped, &query).await);
    assert_eq!(name, "relevancy_error");
    assert!(message.contains("expected exactly 3 results"), "{message}");
    assert!(message.contains("got 4"), "{message}");
}

/// A predicate admitting more than `r` rows leaves the window at `r`.
#[tokio::test]
async fn a_wide_predicate_leaves_the_window_at_r() {
    let op = probe(serde_json::json!({ "relevancy": relevancy_with_admitted() }));
    let (wrapped, metrics) = wrap(vec![1, 2, 3, 4, 5], &op).unwrap();
    let query = CycleValues::query(&[1, 2, 3, 4, 5], &[1, 2, 3, 4, 5, 6, 7, 8]);

    run(&wrapped, &query)
        .await
        .expect("five of eight admitted rows");
    let (_, recall) = scores(&metrics, "recall");
    assert!((recall - 1.0).abs() < 1e-9);
}

/// `admitted:` only ever caps `r:`. Declared without it, it would be
/// read every cycle and change nothing, so it is refused.
#[test]
fn an_admitted_count_without_a_window_is_refused() {
    let op = probe(serde_json::json!({ "relevancy": {
        "actual": "key", "expected": "ground_truth", "k": 5,
        "admitted": "admitted_count",
    }}));
    let err = wrap(vec![], &op).err().expect("refused at construction");
    assert!(err.contains("declares no `r:`"), "{err}");
}

/// A wire the program does not have is found at construction.
#[test]
fn an_unknown_admitted_wire_is_refused_at_construction() {
    let relevancy = probe(serde_json::json!({ "relevancy": {
        "actual": "key", "expected": "ground_truth", "k": 5, "r": 5,
        "admitted": "no_such_count",
    }}));
    let err = wrap(vec![], &relevancy).err().expect("refused");
    assert!(err.contains("relevancy.admitted"), "{err}");

    let admission = probe(serde_json::json!({ "admission": {
        "actual": "key", "admitted": "no_such_list",
    }}));
    let err = wrap(vec![], &admission).err().expect("refused");
    assert!(err.contains("admission.admitted"), "{err}");
}

/// Every returned row is admitted: the validation passes.
#[tokio::test]
async fn admitted_rows_pass_the_admission_check() {
    let op = probe(serde_json::json!({
        "admission": { "actual": "key", "admitted": "admitted" },
        "strict": true,
    }));
    let (wrapped, metrics) = wrap(vec![12, 3], &op).unwrap();
    let query = CycleValues::query(&[3, 7, 12], &[3, 7, 12]);

    run(&wrapped, &query).await.expect("both rows are admitted");
    assert_eq!((metrics.passed(), metrics.failed()), (1, 0));
}

/// A row the filter excludes is a failed validation even though
/// recall on the cycle is perfect: the target found every neighbor
/// and also leaked a row. Not strict, so the op itself succeeds.
#[tokio::test]
async fn a_leaked_row_fails_admission_whatever_recall_says() {
    let op = probe(serde_json::json!({
        "relevancy": {
            "actual": "key", "expected": "ground_truth", "k": 5,
            "functions": ["recall_attainable"],
        },
        "admission": { "actual": "key", "admitted": "admitted" },
    }));
    let (wrapped, metrics) = wrap(vec![3, 7, 12, 99], &op).unwrap();
    let query = CycleValues::query(&[3, 7, 12], &[3, 7, 12]);

    run(&wrapped, &query)
        .await
        .expect("not strict: counted, not raised");

    let (_, attainable) = scores(&metrics, "recall_attainable");
    assert!((attainable - 1.0).abs() < 1e-9, "every neighbor was found");
    assert_eq!((metrics.passed(), metrics.failed()), (0, 1));
}

/// Under `strict` the leak fails the op and names the row.
#[tokio::test]
async fn a_leaked_row_fails_the_op_under_strict() {
    let op = probe(serde_json::json!({
        "admission": { "actual": "key", "admitted": "admitted" },
        "strict": true,
    }));
    let (wrapped, metrics) = wrap(vec![3, 99, 7], &op).unwrap();
    let query = CycleValues::query(&[3, 7, 12], &[3, 7, 12]);

    let (name, message) = op_error(run(&wrapped, &query).await);
    assert_eq!(name, "validation_failed");
    assert!(message.contains("returned row 99"), "{message}");
    assert!(message.contains("does not admit"), "{message}");
    assert_eq!(metrics.failed(), 1);
}

fn admission_only() -> nmbrs_workload::model::ParsedOp {
    probe(serde_json::json!({
        "admission": { "actual": "key", "admitted": "admitted" },
        "strict": true,
    }))
}

/// No response returned no row that could be checked: the check
/// fails, it does not pass for want of a row to reject (SRD-125 §5).
#[tokio::test]
async fn no_response_fails_admission() {
    let (wrapped, metrics) = wrap_target(Arc::new(Replies(None)), &admission_only()).unwrap();
    let query = CycleValues::query(&[3], &[3]);
    let (name, message) = op_error(run(&wrapped, &query).await);
    assert_eq!(name, "validation_failed");
    assert!(message.contains("returned no response"), "{message}");
    assert_eq!(metrics.failed(), 1);
}

/// A row whose key cannot be read is a row the check cannot clear: a
/// misspelt `actual:` field fails, where it used to read no keys and
/// pass.
#[tokio::test]
async fn a_row_without_its_key_fails_admission() {
    let rows = serde_json::json!([{ "key": "3" }, { "kee": "99" }]);
    let (wrapped, _) = wrap_target(Arc::new(Replies(Some(rows))), &admission_only()).unwrap();
    let query = CycleValues::query(&[3], &[3]);
    let (_, message) = op_error(run(&wrapped, &query).await);
    assert!(message.contains("row 1 has no `key` field"), "{message}");
}

/// No response is not a miss: no recall score is recorded for it, and
/// the cycle is a failed validation (SRD-125 §5a).
#[tokio::test]
async fn no_response_is_not_scored_as_a_miss() {
    let op = probe(serde_json::json!({ "relevancy": {
        "actual": "key", "expected": "ground_truth", "k": 5,
        "functions": ["recall"],
    }}));
    let (wrapped, metrics) = wrap_target(Arc::new(Replies(None)), &op).unwrap();
    let query = CycleValues::query(&[3, 7], &[3, 7]);
    run(&wrapped, &query).await.expect("not strict");
    let (n, _) = scores(&metrics, "recall");
    assert_eq!(n, 0, "no score for a cycle with no response");
    assert_eq!((metrics.passed(), metrics.failed()), (0, 1));
}

/// Zero rows returned no row the predicate excludes.
#[tokio::test]
async fn zero_rows_pass_admission() {
    let (wrapped, metrics) = wrap_target(
        Arc::new(Replies(Some(serde_json::json!([])))),
        &admission_only(),
    )
    .unwrap();
    let query = CycleValues::query(&[3], &[3]);
    run(&wrapped, &query).await.expect("nothing was returned");
    assert_eq!((metrics.passed(), metrics.failed()), (1, 0));
}

/// An `admitted:` wire that is not declared `admitted_rows` is a
/// workload defect, found before any cycle from the wire's type.
#[test]
fn an_admitted_wire_of_the_wrong_type_is_refused_at_construction() {
    let op = probe(serde_json::json!({
        "admission": { "actual": "key", "admitted": "admitted_count" },
    }));
    let err = wrap(vec![3], &op).err().expect("refused at construction");
    assert!(err.contains("admission.admitted"), "{err}");
    assert!(err.contains("is a u64, not `admitted_rows`"), "{err}");
    assert!(err.contains("admitted_rows_at"), "{err}");
}
