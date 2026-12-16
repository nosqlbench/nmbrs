// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A `verify:` check never passes on a missing response (SRD-124).
//!
//! - With no response, every check fails, naming what it would have
//!   checked (V2).
//! - An op that declares it can succeed with no response counts such a
//!   cycle as not evaluated, neither passed nor failed (V3).
//! - A skipped op is not verified.
//! - A malformed block or bound is refused before the first cycle (V5).

use std::any::Any;
use std::sync::Arc;

use nmbrs_metrics::labels::Labels;
use nmbrs_runtime::adapter::{
    ExecCtx, ExecutionError, OpDispenser, OpResult, ResolvedFields, ResultBody,
};
use nmbrs_runtime::fixture::ScopeFixture;
use nmbrs_runtime::validation::{ValidatingDispenser, ValidationMetrics};
use nmbrs_runtime::wires::WireSource;
use polydat::ast::Value;

const PHASE: &str = "input cycle: u64\n";

/// A JSON response with one `status` field.
#[derive(Debug)]
struct Status(u64);

impl ResultBody for Status {
    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({ "status": self.0 })
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// What the target op returns each cycle.
#[derive(Clone, Copy)]
enum Reply {
    Status(u64),
    NoResponse,
    Skipped,
}

/// The target op, and whether it declares an empty success.
struct Target {
    reply: Reply,
    declares_empty_success: bool,
}

impl OpDispenser for Target {
    fn succeeds_without_response(&self) -> bool {
        self.declares_empty_success
    }

    fn execute<'a>(
        &'a self,
        _cycle: u64,
        _ctx: &'a ExecCtx<'a>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<OpResult, ExecutionError>> + Send + 'a>,
    > {
        let reply = self.reply;
        Box::pin(async move {
            Ok(match reply {
                Reply::Status(s) => OpResult {
                    body: Some(Box::new(Status(s))),
                    skipped: false,
                },
                Reply::NoResponse => OpResult {
                    body: None,
                    skipped: false,
                },
                Reply::Skipped => OpResult::skipped(),
            })
        })
    }
}

struct NoWires;

impl WireSource for NoWires {
    fn get(&self, _name: &str) -> Option<Value> {
        None
    }
    fn names(&self) -> Box<dyn Iterator<Item = String> + '_> {
        Box::new(std::iter::empty())
    }
}

fn op(verify: serde_json::Value, strict: bool) -> nmbrs_workload::model::ParsedOp {
    let mut op = nmbrs_workload::model::ParsedOp::simple("probe", "GET /");
    op.params.insert("verify".into(), verify);
    if strict {
        op.params.insert("strict".into(), serde_json::json!(true));
    }
    op
}

fn wrap(
    target: Target,
    op: &nmbrs_workload::model::ParsedOp,
) -> Result<(Arc<dyn OpDispenser>, Arc<ValidationMetrics>), String> {
    let kernel = polydat::dsl::compile_interpreter(PHASE, &polydat::dsl::CompileOptions::default())
        .expect("the phase compiles");
    let binding = nmbrs_runtime::synthesis::OpBuilder::new(kernel).bind_op("op");
    let mut fx = ScopeFixture::new(binding.program().clone());
    let (wrapped, metrics) = ValidatingDispenser::wrap(
        Arc::new(target),
        op,
        &Labels::of("session", "test"),
        &binding,
        &mut fx,
    )?;
    Ok((wrapped, metrics.expect("verify: was declared")))
}

async fn run(wrapped: &Arc<dyn OpDispenser>) -> Result<OpResult, ExecutionError> {
    let kernel = polydat::dsl::compile_interpreter(PHASE, &polydat::dsl::CompileOptions::default())
        .expect("the phase compiles");
    let program = kernel.program().clone();
    let plan = ScopeFixture::new(program.clone()).seal();
    let mut kernel = polydat::KernelProgram::create_kernel(program);
    let pulls = plan.resolve(kernel.as_mut());
    let fields = ResolvedFields::new(Vec::new(), Vec::new());
    let ctx = ExecCtx::with_wires(&fields, &pulls, &NoWires);
    wrapped.execute(0, &ctx).await
}

fn counts(m: &ValidationMetrics) -> (u64, u64, u64) {
    (m.passed(), m.failed(), m.not_evaluated())
}

fn status_200() -> serde_json::Value {
    serde_json::json!([{ "field": "status", "eq": "200" }])
}

#[tokio::test]
async fn a_response_is_checked() {
    for (status, expect) in [(200, (1, 0, 0)), (500, (0, 1, 0))] {
        let (wrapped, metrics) = wrap(
            Target {
                reply: Reply::Status(status),
                declares_empty_success: false,
            },
            &op(status_200(), false),
        )
        .unwrap();
        run(&wrapped).await.expect("not strict");
        assert_eq!(counts(&metrics), expect, "status {status}");
    }
}

/// Every kind of check fails when there is no response; none passes
/// because there was nothing to contradict it.
#[tokio::test]
async fn no_response_fails_every_check() {
    for check in [
        serde_json::json!({ "field": "status", "eq": "200" }),
        serde_json::json!({ "field": "status", "contains": "2" }),
        serde_json::json!({ "field": "status", "gte": 1 }),
        serde_json::json!({ "field": "status", "lte": 999 }),
        serde_json::json!({ "field": "status", "is": "null" }),
        serde_json::json!({ "field": "status", "is": "not_null" }),
        serde_json::json!({ "min_rows": 1 }),
    ] {
        let (wrapped, metrics) = wrap(
            Target {
                reply: Reply::NoResponse,
                declares_empty_success: false,
            },
            &op(serde_json::json!([check.clone()]), false),
        )
        .unwrap();
        run(&wrapped).await.expect("not strict");
        assert_eq!(counts(&metrics), (0, 1, 0), "{check}");
    }
}

#[tokio::test]
async fn under_strict_no_response_is_an_op_error_naming_the_check() {
    let (wrapped, _) = wrap(
        Target {
            reply: Reply::NoResponse,
            declares_empty_success: false,
        },
        &op(status_200(), true),
    )
    .unwrap();
    match run(&wrapped).await {
        Err(ExecutionError::Op(e)) => {
            assert_eq!(e.error_name, "validation_failed");
            assert!(e.message.contains("returned no response"), "{}", e.message);
            assert!(
                e.message.contains("field 'status' eq '200'"),
                "{}",
                e.message
            );
        }
        other => panic!("expected a validation error, got {:?}", other.map(|_| ())),
    }
}

/// An op that declares an empty success is not evaluated on a cycle
/// with no response, even under `strict`, and is checked on a cycle
/// with one.
#[tokio::test]
async fn a_declared_empty_success_is_not_evaluated() {
    let (wrapped, metrics) = wrap(
        Target {
            reply: Reply::NoResponse,
            declares_empty_success: true,
        },
        &op(status_200(), true),
    )
    .unwrap();
    run(&wrapped).await.expect("not evaluated is not an error");
    assert_eq!(counts(&metrics), (0, 0, 1));

    let (wrapped, metrics) = wrap(
        Target {
            reply: Reply::Status(500),
            declares_empty_success: true,
        },
        &op(status_200(), false),
    )
    .unwrap();
    run(&wrapped).await.expect("not strict");
    assert_eq!(counts(&metrics), (0, 1, 0), "a response is still checked");
}

#[tokio::test]
async fn a_skipped_op_is_not_verified() {
    let (wrapped, metrics) = wrap(
        Target {
            reply: Reply::Skipped,
            declares_empty_success: false,
        },
        &op(status_200(), true),
    )
    .unwrap();
    let result = run(&wrapped).await.expect("a skip is not an error");
    assert!(result.skipped);
    assert_eq!(counts(&metrics), (0, 0, 0));
}

/// A bound that is not a number once placeholders resolve, or a block
/// that is not a list, is refused when the op is set up.
#[test]
fn a_malformed_block_is_refused_at_setup() {
    for verify in [
        serde_json::json!([{ "field": "v", "lte": "{unresolved}" }]),
        serde_json::json!([{ "min_rows": 0 }]),
        serde_json::json!("min_rows >= 1"),
        serde_json::json!({ "min_rows": 1 }),
    ] {
        let target = Target {
            reply: Reply::NoResponse,
            declares_empty_success: false,
        };
        let err = match wrap(target, &op(verify.clone(), false)) {
            Ok(_) => panic!("{verify} must be refused"),
            Err(e) => e,
        };
        assert!(err.contains("op 'probe'"), "{err}");
    }
}
