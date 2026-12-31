// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Result validation and relevancy measurement (SRD 47).
//!
//! Provides `ValidatingDispenser`, a composable op dispenser wrapper
//! that verifies operation results against expected values and computes
//! information retrieval metrics (recall@k, precision@k, etc.).
//!
//! Applied only to templates that declare `verify:` or `relevancy:`
//! blocks — zero overhead for templates without validation.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use nmbrs_metrics::labels::Labels;

use crate::adapter::{ExecutionError, OpDispenser, OpResult, WrappingDispenser};
use crate::relevancy::{self, RelevancyFn};
use crate::wires::WireSource;
use crate::wrapper_registry::{WrapperName, WrapperRegistration, WrapperSubject};
use nmbrs_workload::op_verify::VerifyClause;

/// SRD-32a wrapper name for the validation layer. Exposed at
/// the module level so other wrappers' `forbids_outer` /
/// `requires_inner` slices can reference it without depending
/// on `wrapper_registrations` for the constant.
pub const WRAPPER_NAME: WrapperName = WrapperName::new("validate");

/// Trigger: op carries `verify:`, `relevancy:` or `admission:`.
fn wrapper_triggers(s: WrapperSubject) -> bool {
    let Some(template) = s.op() else {
        return false;
    };
    template.params.contains_key("verify")
        || template.params.contains_key("relevancy")
        || template.params.contains_key(crate::admission::PARAM)
}

fn wrapper_describe_assignment(s: WrapperSubject) -> Option<String> {
    let template = s.op()?;
    let strict = template
        .params
        .get("strict")
        .and_then(|v| nmbrs_workload::boolean::json_bool("strict", v).ok())
        .unwrap_or(false);
    let mut parts: Vec<String> = Vec::new();
    if let Some(v) = template.params.get("verify") {
        parts.push(format!(
            "verify={}",
            crate::wrapper_registrations::short_value(v)
        ));
    }
    if let Some(v) = template.params.get("relevancy") {
        parts.push(format!(
            "relevancy={}",
            crate::wrapper_registrations::short_value(v)
        ));
    }
    if let Some(v) = template.params.get(crate::admission::PARAM) {
        parts.push(format!(
            "admission={}",
            crate::wrapper_registrations::short_value(v)
        ));
    }
    if parts.is_empty() {
        return None;
    }
    let body = parts.join(", ");
    Some(if strict {
        format!("validate: {body} (strict)")
    } else {
        format!("validate: {body}")
    })
}

inventory::submit! {
    WrapperRegistration {
        name: WRAPPER_NAME,
        owned_fields: &["verify", "relevancy", "admission", "strict"],
        triggers: wrapper_triggers,
        requires_inner: &[crate::wrappers::traverse::NAME],
        forbids_outer: &[],
        mutually_exclusive_with: &[],
        describe_assignment: wrapper_describe_assignment,
        levels: &[crate::wrapper_registry::WrapperLevel::Op],
    }
}

// =========================================================================
// Validation configuration (parsed from workload YAML at init time)
// =========================================================================

/// Closed vocabulary of op-template `params:` keys the runtime
/// itself consumes (validation, batching, polling, op weighting,
/// adapter selection). Joined at validation time with
/// `crate::runner::KNOWN_PARAMS` (workload/CLI-level keys that
/// get blast-merged into every op's params during parse) and the
/// adapter's
/// [`crate::adapter::DriverAdapter::known_op_params`] declarations
/// to form the full allow-list. Unknown keys are rejected at op
/// setup time so silent-ignore traps like `evaluations: { relevancy: ... }`
/// (a wrapper key the runtime never reads) cannot hide a
/// misconfigured op.
/// Core op-template params consumed directly by the runtime or the
/// adapter layer that are NOT owned by any wrapper. Wrapper fields
/// (`verify`, `poll`, `memo`, `readout`, `errors`, `tries`, `while`,
/// `rate`, `fields`, …) are deliberately absent: the op
/// closed-vocabulary guard accepts them via
/// [`crate::wrapper_registry::WrapperRegistry::owns_field`], which
/// derives the wrapper vocabulary structurally from each wrapper's
/// `owned_fields` declaration. Keeping them out of this list is the
/// point — one source of truth per field, so adding a wrapper never
/// requires editing here. The drift-guard test
/// `core_op_params_disjoint_from_owned_fields` fails if a wrapper
/// field creeps back in.
pub const CORE_OP_PARAMS: &[&str] = &[
    // Batching (no wrapper owns these — consumed by the batch path).
    "batch",
    "batchtype",
    "max_batch_size",
    // Op weighting (activity-level dispatch weight, not a wrapper).
    "ratio",
    // Adapter selection.
    "adapter",
    // Daemon-op declaration. `daemon` marks an op for cycle-pool
    // dispatch onto a daemon fiber (with per-op-name cap);
    // `daemon_cancel_grace_ms` overrides the phase-exit drain budget.
    // (The loop / rate primitives `while` / `rate` ARE wrapper-owned
    // and come from the registry.)
    "daemon",
    "daemon_cancel_grace_ms",
];

/// Configuration for relevancy measurement on a single op template.
#[derive(Debug, Clone)]
pub struct RelevancyConfig {
    /// Column/field name to extract actual result indices from.
    pub actual_field: String,
    /// Polydat binding name that produces ground truth indices.
    pub expected_binding: String,
    /// Recall window — number of top results used in the @k
    /// metric computation. The first `k` of `actual` are
    /// compared against the first `k` of `expected`.
    pub k: usize,
    /// Optional retrieval window. When set, declares "we
    /// retrieved exactly `r` results, but score using only the
    /// first `k` of them" (the "k-recall@r" semantic). Runtime
    /// asserts `actual.len() == r`. When `None`, no separate
    /// retrieval window is enforced — actual is truncated to
    /// `k` for the comparison and any length is accepted (the
    /// pre-`r` behavior).
    pub r: Option<usize>,
    /// Optional wire giving the number of rows the cycle's predicate
    /// admits (SRD-115 §4.5). With it, an op that declares `r` must
    /// return `min(r, admitted)` rows instead of exactly `r`: under a
    /// predicate a target cannot return more rows than qualify.
    pub admitted_binding: Option<String>,
    /// Which functions to compute.
    pub functions: Vec<RelevancyFn>,
}

// =========================================================================
// ValidationMetrics
// =========================================================================

/// Running aggregate per relevancy metric. Holds both the all-time
/// running mean and a bounded sliding window so progress views can
/// show recent trend alongside the cumulative average.
pub struct RunningAgg {
    /// Sum of every score ever recorded (for all-time mean).
    pub total_sum: f64,
    /// Count of scores recorded (for all-time mean).
    pub total_count: u64,
    /// Recent scores, newest at the back. Capped at `window_size`.
    pub window: std::collections::VecDeque<f64>,
    /// Upper bound on `window` length.
    pub window_size: usize,
}

impl RunningAgg {
    pub fn new(window_size: usize) -> Self {
        Self {
            total_sum: 0.0,
            total_count: 0,
            window: std::collections::VecDeque::with_capacity(window_size),
            window_size,
        }
    }

    pub fn record(&mut self, score: f64) {
        self.total_sum += score;
        self.total_count += 1;
        if self.window.len() == self.window_size {
            self.window.pop_front();
        }
        self.window.push_back(score);
    }

    pub fn window_mean(&self) -> f64 {
        if self.window.is_empty() {
            0.0
        } else {
            self.window.iter().sum::<f64>() / self.window.len() as f64
        }
    }

    pub fn total_mean(&self) -> f64 {
        if self.total_count == 0 {
            0.0
        } else {
            self.total_sum / self.total_count as f64
        }
    }
}

/// Default size of the moving-average window. Chosen to match the
/// common recall@10 "last 10" semantic the user's workloads expect.
pub const DEFAULT_RECALL_WINDOW: usize = 10;

/// Live snapshot of a relevancy metric: window mean, all-time mean,
/// how many scores have been recorded, and the current window size.
#[derive(Debug, Clone)]
pub struct RelevancyLive {
    pub name: String,
    pub window_mean: f64,
    pub total_mean: f64,
    pub total_count: u64,
    pub window_len: usize,
}

/// Metrics for result validation, shared across fibers.
pub struct ValidationMetrics {
    pub validations_passed: AtomicU64,
    pub validations_failed: AtomicU64,
    /// Cycles whose `verify:` checks had no response to read, on an op
    /// that declares it can succeed with none (SRD-124 V3). Neither
    /// passed nor failed.
    pub validations_not_evaluated: AtomicU64,
    /// Scored cycles whose ground-truth row held no neighbor at all
    /// (every entry within `k` a sentinel). Such a row has no
    /// attainable recall, so it adds nothing to `recall_attainable`;
    /// this counts how many there were.
    pub relevancy_empty_rows: AtomicU64,
    /// Per-function lossless f64 statistics accumulators for relevancy scores.
    /// Exact precision — no quantization, no bucket rounding.
    pub relevancy_stats: HashMap<String, nmbrs_metrics::summaries::f64stats::F64Stats>,
    /// Live aggregates (moving-window + all-time) per relevancy metric.
    /// These read non-destructively, so progress views can sample them
    /// every frame without disturbing the exact-precision stats above.
    pub running_aggregates: HashMap<String, std::sync::Mutex<RunningAgg>>,
    /// The cells the same measurements are also recorded in, when the
    /// op places them by dimension (`cell:` on the op). `None` on a
    /// cell's own metrics and on an op that declares no placement.
    pub cells: Option<Arc<crate::op_cells::OpCells>>,
}

impl ValidationMetrics {
    /// Create metrics for the given relevancy functions.
    ///
    /// The metric family name is the bare function name
    /// (`recall`, `precision`, `f1`, …) — `k` and `r` are
    /// carried as labels rather than baked into the
    /// family identifier. This collapses every per-`k`
    /// variant into a single family that consumers can
    /// query with `recall{k="10",r="10"}` instead of the
    /// awkward `recall_at_10` synthesised name. `r`
    /// defaults to `k` when the relevancy config doesn't
    /// declare it (`r:` was unset → first-k semantics).
    pub fn new(labels: &Labels, functions: &[RelevancyFn], k: usize, r: Option<usize>) -> Self {
        let r_value = r.unwrap_or(k);
        let stats_labels = labels
            .with("k", k.to_string())
            .with("r", r_value.to_string());
        let mut stats = HashMap::new();
        let mut running = HashMap::new();
        for func in functions {
            let metric_name = func.metric_name().to_string();
            stats.insert(
                metric_name.clone(),
                nmbrs_metrics::summaries::f64stats::F64Stats::new(
                    stats_labels.with("name", &metric_name),
                ),
            );
            running.insert(
                metric_name.clone(),
                std::sync::Mutex::new(RunningAgg::new(DEFAULT_RECALL_WINDOW)),
            );
        }
        Self {
            validations_passed: AtomicU64::new(0),
            validations_failed: AtomicU64::new(0),
            validations_not_evaluated: AtomicU64::new(0),
            relevancy_empty_rows: AtomicU64::new(0),
            relevancy_stats: stats,
            running_aggregates: running,
            cells: None,
        }
    }

    /// Create metrics with no relevancy functions (assertions only).
    pub fn assertions_only() -> Self {
        Self {
            validations_passed: AtomicU64::new(0),
            validations_failed: AtomicU64::new(0),
            validations_not_evaluated: AtomicU64::new(0),
            relevancy_empty_rows: AtomicU64::new(0),
            relevancy_stats: HashMap::new(),
            running_aggregates: HashMap::new(),
            cells: None,
        }
    }

    /// Record a relevancy score for a named function. Updates both the
    /// lossless stats accumulator and the live running aggregate.
    pub fn record_relevancy(&self, metric_name: &str, score: f64) {
        if let Some(stats) = self.relevancy_stats.get(metric_name) {
            stats.record(score);
        }
        if let Some(agg) = self.running_aggregates.get(metric_name) {
            let mut a = agg.lock().unwrap_or_else(|e| e.into_inner());
            a.record(score);
        }
    }

    /// Snapshot all live relevancy aggregates without disturbing the
    /// accumulators. Safe to call every frame from the progress thread.
    pub fn live_snapshot(&self) -> Vec<RelevancyLive> {
        let mut out = Vec::with_capacity(self.running_aggregates.len());
        for (name, agg) in &self.running_aggregates {
            let a = agg.lock().unwrap_or_else(|e| e.into_inner());
            out.push(RelevancyLive {
                name: name.clone(),
                window_mean: a.window_mean(),
                total_mean: a.total_mean(),
                total_count: a.total_count,
                window_len: a.window.len(),
            });
        }
        out.sort_by(|x, y| x.name.cmp(&y.name));
        out
    }

    /// Get pass count.
    pub fn passed(&self) -> u64 {
        self.validations_passed.load(Ordering::Relaxed)
    }

    /// Get fail count.
    pub fn failed(&self) -> u64 {
        self.validations_failed.load(Ordering::Relaxed)
    }

    /// Cycles whose checks had no response to read, on an op that
    /// declares it can succeed with none (SRD-124 V3).
    pub fn not_evaluated(&self) -> u64 {
        self.validations_not_evaluated.load(Ordering::Relaxed)
    }

    /// Scored cycles whose ground-truth row held no neighbor.
    pub fn empty_rows(&self) -> u64 {
        self.relevancy_empty_rows.load(Ordering::Relaxed)
    }
}

// =========================================================================
// ValidatingDispenser
// =========================================================================

/// Op dispenser wrapper that validates results after execution.
///
/// Applied only to templates that declare `verify:` or `relevancy:`
/// blocks. Zero overhead for templates without validation.
pub struct ValidatingDispenser {
    inner: Arc<dyn OpDispenser>,
    /// The op's `verify:` checks (SRD-124).
    checks: Vec<VerifyClause>,
    /// Whether the op can succeed with no response
    /// ([`OpDispenser::succeeds_without_response`]): a cycle with none
    /// is then not evaluated rather than failed (SRD-124 V3).
    succeeds_without_response: bool,
    relevancy: Option<RelevancyConfig>,
    /// Pre-stripped wire name for the relevancy `expected`
    /// binding. The workload author writes either
    /// `expected: ground_truth` (bare) or `expected: "{ground_truth}"`
    /// (text-template legacy form, the braces are stripped at
    /// wrap-time). Cycle-time reads go through
    /// `ctx.wires.get(&expected_wire_name)` for a typed,
    /// snapshot-free value — same canonical-scope contract the
    /// MetricsDispenser uses. None when no `relevancy:` block.
    expected_wire_name: Option<String>,
    /// SRD-109 Part 3 — pre-parsed projection for `actual:` when
    /// it names a result-binding path entry on this op (the
    /// `results:` interface delivery). The validator evaluates it
    /// directly from the op result: the `result` wrapper sits
    /// OUTSIDE validation in the cascade, so its wire write lands
    /// after this layer reads.
    actual_projection: Option<ActualProjection>,
    /// The admission check (SRD-115 §4.8), when the op declares one.
    admission: Option<crate::admission::AdmissionConfig>,
    /// The projection for the admission check's own `actual:`, built
    /// as `actual_projection` is for relevancy's.
    admission_projection: Option<ActualProjection>,
    metrics: Arc<ValidationMetrics>,
    /// The op's own cells, when it declares `cell:`: each cycle's
    /// scores and outcome are recorded in the cycle's cell as well as
    /// in `metrics`.
    cells: Option<Arc<crate::op_cells::OpCells>>,
    /// If true, assertion failures become ExecutionError::Op.
    strict: bool,
}

/// Pre-parsed `actual:` projection: the result-binding path plus
/// the interface-declared type (when the wire fills an
/// `abstract: results:` contract).
struct ActualProjection {
    segs: Vec<crate::wrappers::result::PathSeg>,
    target: Option<polydat::ast::PortType>,
}

/// Result of [`ValidatingDispenser::wrap`]: the (possibly-wrapped)
/// dispenser plus the live [`ValidationMetrics`] handle when a
/// `relevancy:` block was declared (`None` otherwise).
type WrappedDispenser = (Arc<dyn OpDispenser>, Option<Arc<ValidationMetrics>>);

impl ValidatingDispenser {
    /// Wrap a dispenser with validation, registering the relevancy
    /// `expected` binding into the supplied scope fixture.
    ///
    /// Returns the inner dispenser unchanged if none of `verify:`,
    /// `relevancy:` and `admission:` is declared.
    pub fn wrap(
        inner: Arc<dyn OpDispenser>,
        template: &nmbrs_workload::model::ParsedOp,
        labels: &Labels,
        binding: &crate::bound_op::OpBinding,
        fx: &mut crate::fixture::ScopeFixture,
    ) -> Result<WrappedDispenser, String> {
        Self::wrap_in_cells(inner, template, labels, binding, fx, None)
    }

    /// As [`Self::wrap`], for an op that places its measurements in
    /// cells (`cell:` on the op): every score and outcome is recorded
    /// in the cycle's cell of `cells` as well as in the op's totals.
    pub fn wrap_in_cells(
        inner: Arc<dyn OpDispenser>,
        template: &nmbrs_workload::model::ParsedOp,
        labels: &Labels,
        binding: &crate::bound_op::OpBinding,
        fx: &mut crate::fixture::ScopeFixture,
        cells: Option<Arc<crate::op_cells::OpCells>>,
    ) -> Result<WrappedDispenser, String> {
        // `{name}` placeholders in the op's params are resolved here,
        // once, against the kernel the op is bound against (SRD-68,
        // SRD-121). Per-cycle binding names (e.g.
        // `relevancy.expected = "{ground_truth}"`) pass through
        // unchanged; the wrapper registers them on the fixture for
        // cycle-time pulls below.
        //
        // `relevancy.expected` is not a value. It names the wire the
        // ground truth is read from every cycle, in braces or bare, so
        // it is set aside while the values are resolved. Resolving it
        // would replace the name of an input wire (a capture, a source
        // field) with whatever that input held before any cycle ran.
        let template = &{
            let mut resolved = template.clone();
            let expected = resolved
                .params
                .get_mut("relevancy")
                .and_then(|r| r.as_object_mut())
                .and_then(|r| r.remove("expected"));
            crate::scope::resolve_placeholders_in_op_params(
                &mut resolved,
                binding.kernel().as_ref(),
            )?;
            if let (Some(expected), Some(relevancy)) = (
                expected,
                resolved
                    .params
                    .get_mut("relevancy")
                    .and_then(|r| r.as_object_mut()),
            ) {
                relevancy.insert("expected".to_string(), expected);
            }
            resolved
        };
        // SRD-124 V5: placeholders have resolved, so every bound is a
        // number or the op is refused here, before any cycle runs.
        let checks = match template.params.get("verify") {
            Some(block) => nmbrs_workload::op_verify::parse(&template.name, block)?,
            None => Vec::new(),
        };
        // Bare wire-name forms in `k:` / `r:` resolve against the same
        // kernel at wrap time, read as a `WireSource` through
        // `KernelWires` (SRD-68 Push 1). There is no per-cycle freshness
        // because k / r are phase-constants by contract.
        let binding_wires = crate::wires::KernelWires(binding.kernel().as_ref());
        let program = binding.program();
        let relevancy = parse_relevancy(template, &binding_wires)?;
        let admission = crate::admission::parse_admission(template)?;
        let strict = template.params.get("strict").map_or(Ok(false), |v| {
            nmbrs_workload::boolean::json_bool("strict", v)
        })?;

        if checks.is_empty() && relevancy.is_none() && admission.is_none() {
            return Ok((inner, None));
        }

        // Validate at wrap-time that the relevancy `expected`
        // binding exists on the op-template kernel — surfacing
        // missing-wire diagnostics before any cycle runs. The
        // returned PullHandle is unused (cycle-time reads go
        // through ctx.wires.get on the bare wire name), so we
        // only keep the name; same canonical-scope contract as
        // the post-SRD-68 MetricsDispenser.
        //
        // Tolerate either `expected: ground_truth` (bare, the
        // canonical post-refactor shape) or `expected: "{ground_truth}"`
        // (the legacy text-template form — braces strip).
        let expected_wire_name = match &relevancy {
            Some(cfg) => {
                let name = cfg
                    .expected_binding
                    .trim_matches(|c| c == '{' || c == '}')
                    .to_string();
                fx.register_pull(&name).map_err(|e| {
                    format!("op '{op}' relevancy.expected: {e}", op = template.name,)
                })?;
                Some(name)
            }
            None => None,
        };
        // The wires the admitted-row count and the admitted list are
        // read from each cycle: missing ones surface here, before any
        // cycle runs.
        if let Some(name) = relevancy.as_ref().and_then(|c| c.admitted_binding.as_ref()) {
            fx.register_pull(name)
                .map_err(|e| format!("op '{op}' relevancy.admitted: {e}", op = template.name))?;
        }
        if let Some(cfg) = &admission {
            let wire = &cfg.admitted_wire;
            crate::admission::require_admitted_rows(
                &template.name,
                wire,
                program
                    .output_port_type(wire)
                    .or_else(|| program.input_port_type(wire)),
            )?;
            fx.register_pull(&cfg.admitted_wire)
                .map_err(|e| format!("op '{op}' admission.admitted: {e}", op = template.name))?;
        }

        if let (Some(cells), Some(config)) = (&cells, &relevancy) {
            cells.set_relevancy(&config.functions, config.k, config.r);
        }
        let mut totals = match &relevancy {
            Some(config) => ValidationMetrics::new(labels, &config.functions, config.k, config.r),
            None => ValidationMetrics::assertions_only(),
        };
        totals.cells = cells.clone();
        let metrics = Arc::new(totals);

        // SRD-109 Part 3 — when `actual:` names a result-binding
        // path entry on this op, pre-parse the projection so the
        // per-cycle read evaluates it directly from the result
        // body (see the `actual_projection` field doc for why the
        // wire write can't be read from this layer).
        let actual_projection = match &relevancy {
            Some(cfg) => actual_projection_for(template, "relevancy", &cfg.actual_field)?,
            None => None,
        };
        let admission_projection = match &admission {
            Some(cfg) => actual_projection_for(template, "admission", &cfg.actual_field)?,
            None => None,
        };

        let wrapper = Arc::new(Self {
            succeeds_without_response: inner.succeeds_without_response(),
            inner,
            checks,
            relevancy,
            expected_wire_name,
            actual_projection,
            admission,
            admission_projection,
            metrics: metrics.clone(),
            cells,
            strict,
        });
        Ok((wrapper, Some(metrics)))
    }

    /// The values an evaluation's `actual:` names, in result order.
    ///
    /// Resolution order (SRD-109 Part 3 / SRD-70): a result-binding
    /// projection declared on this op, evaluated directly from the
    /// result body (the `result` wrapper's wire write lands outside
    /// this layer); then a live wire (captures and per-cycle bindings
    /// are fresh here); then the legacy result-column walk for
    /// workloads that predate the interface.
    /// The keys a response returned, for the admission check, read
    /// strictly (SRD-125 §5): from this op's result-binding projection,
    /// else a live wire, else the response's rows.
    fn admission_keys(
        &self,
        body: &dyn crate::adapter::ResultBody,
        ctx: &crate::fixture::ExecCtx<'_>,
        config: &crate::admission::AdmissionConfig,
    ) -> Result<Vec<i64>, String> {
        use crate::admission::{KeySource, returned_keys};
        let field = &config.actual_field;
        let json = body.to_json();
        let source =
            match (&self.admission_projection, ctx.wires.get(field)) {
                (Some(proj), _) => KeySource::Projected(
                    crate::wrappers::result::evaluate_path_value(&json, &proj.segs, proj.target),
                ),
                (None, Some(v)) if !matches!(v, polydat::ast::Value::None) => KeySource::Wire(v),
                (None, _) => KeySource::Rows(&json),
            };
        returned_keys(field, source)
    }

    fn actual_values(
        result: &OpResult,
        ctx: &crate::fixture::ExecCtx<'_>,
        field: &str,
        projection: Option<&ActualProjection>,
    ) -> Vec<i64> {
        if let Some(proj) = projection {
            let projected = result.body.as_ref().and_then(|b| {
                crate::wrappers::result::evaluate_path_value(&b.to_json(), &proj.segs, proj.target)
            });
            return projected
                .as_ref()
                .map(resolve_expected_from_value)
                .unwrap_or_default();
        }
        match ctx.wires.get(field) {
            Some(v) if !matches!(v, polydat::ast::Value::None) => resolve_expected_from_value(&v),
            _ => extract_actual_indices(result, field),
        }
    }
}

/// Pre-parse the projection for an evaluation's `actual:` when it
/// names a result-binding path entry on this op (SRD-109 Part 3), so
/// the per-cycle read evaluates it directly from the result body. See
/// [`ValidatingDispenser::actual_projection`] for why the wire write
/// cannot be read from this layer. `evaluation` names the block in
/// the error.
fn actual_projection_for(
    template: &nmbrs_workload::model::ParsedOp,
    evaluation: &str,
    actual_field: &str,
) -> Result<Option<ActualProjection>, String> {
    let mut raw: Option<String> = None;
    if let Some(spec) = template.result.as_ref() {
        spec.walk_fragments(|frag| {
            if let nmbrs_workload::model::ResultFragment::Named { name, source } = frag
                && name == actual_field
            {
                let s = source.trim();
                if s != "count" && s != "ok" && !s.contains('(') {
                    raw = Some(s.to_string());
                }
            }
        });
    }
    let Some(path) = raw else {
        return Ok(None);
    };
    let segs = crate::wrappers::result::parse_path_expr(&path).map_err(|e| {
        format!(
            "op '{op}' {evaluation}.actual '{actual_field}': result binding path: {e}",
            op = template.name,
        )
    })?;
    let target = template
        .abstract_interface
        .as_ref()
        .and_then(|i| i.results.get(actual_field))
        .copied();
    Ok(Some(ActualProjection { segs, target }))
}

impl WrappingDispenser for ValidatingDispenser {}

impl OpDispenser for ValidatingDispenser {
    /// Expose the wrapped dispenser so `describe()` can
    /// walk through this layer to reach the adapter
    /// (raw / prepared / batch). Without this override,
    /// the default trait method returns `None`, the
    /// describe walk stops here, and the error-context
    /// dump loses the CQL statement text.
    fn inner_dispenser(&self) -> Option<&dyn OpDispenser> {
        Some(self.inner.as_ref())
    }

    fn execute<'a>(
        &'a self,
        cycle: u64,
        ctx: &'a crate::fixture::ExecCtx<'a>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<OpResult, ExecutionError>> + Send + 'a>,
    > {
        Box::pin(async move {
            let result = self.inner.execute(cycle, ctx).await?;
            // A skipped op ran nothing to verify; the activity counts it
            // as a skip (SRD-124 §4).
            if result.skipped {
                return Ok(result);
            }

            // Phase 1: the `verify:` checks (SRD-124). Each failure is
            // described, so the strict-mode error says which check failed
            // and what was there.
            let mut failed_assertions: Vec<String> = Vec::new();
            let mut not_evaluated = false;
            if !self.checks.is_empty() {
                match &result.body {
                    Some(body) => {
                        for check in &self.checks {
                            if !crate::verify_checks::holds(check, body.as_ref()) {
                                failed_assertions.push(crate::verify_checks::describe_failure(
                                    check,
                                    body.as_ref(),
                                ));
                            }
                        }
                    }
                    None if self.succeeds_without_response => not_evaluated = true,
                    None => failed_assertions.push(crate::verify_checks::no_response(&self.checks)),
                }
            }

            // The cycle's cell, when the op places its measurements:
            // read once, after the op ran, for everything recorded below.
            let cell = match &self.cells {
                Some(cells) => Some(cells.resolve(ctx.wires, cycle)?),
                None => None,
            };

            // Phase 2: Relevancy metrics. With no response there is
            // nothing to score (SRD-125 §5a): no score is recorded, which
            // would read the absent result as a miss, and the cycle fails
            // or, on an op that declares an empty success, is not
            // evaluated.
            let relevancy = match (&self.relevancy, &result.body) {
                (Some(_), None) if self.succeeds_without_response => {
                    not_evaluated = true;
                    None
                }
                (Some(_), None) => {
                    failed_assertions.push(format!(
                        "relevancy: cycle {cycle}: the op returned no response, so it \
                         could not be scored"
                    ));
                    None
                }
                (config, _) => config.as_ref(),
            };
            if let Some(config) = relevancy {
                let actual_ordered = Self::actual_values(
                    &result,
                    ctx,
                    &config.actual_field,
                    self.actual_projection.as_ref(),
                );
                // Single read path: ground truth comes from
                // `ctx.wires.get(name)` — a live, snapshot-free read
                // through the per-fiber op-template kernel. The wire
                // name was validated at wrap-time. Same canonical-scope
                // contract MetricsDispenser uses.
                let name = self.expected_wire_name.as_deref().expect(
                    "ValidatingDispenser invariant violated: relevancy is \
                     configured but expected_wire_name was not stored. \
                     Construct via ValidatingDispenser::wrap.",
                );
                let raw_value = ctx.wires.get(name);
                let expected_raw = raw_value
                    .as_ref()
                    .map(resolve_expected_from_value)
                    .unwrap_or_default();

                // A typed row of indices that is empty is a query with
                // no neighbors to find: its predicate admits nothing
                // (SRD-115 §4.5). It is counted below, not refused.
                // Anything else that yields no indices (a missing
                // wire, text that does not parse) is a workload
                // defect and a hard error.
                let is_index_row = matches!(
                    raw_value,
                    Some(polydat::ast::Value::VecI32(_) | polydat::ast::Value::VecI64(_))
                );
                if expected_raw.is_empty() && !is_index_row {
                    let available: Vec<String> = ctx.wires.names().collect();
                    return Err(ExecutionError::Op(crate::adapter::AdapterError {
                        error_name: "relevancy_error".into(),
                        message: format!(
                            "relevancy: no ground truth for '{name}'. \
                             Available wires: {available:?}. \
                             Ensure the binding exists in the Polydat program.",
                        ),
                        retryable: false,
                    }));
                }
                if actual_ordered.is_empty() && result.body.is_some() {
                    // Log on first occurrence only
                    if self.metrics.passed() + self.metrics.failed() == 0 {
                        let indent = crate::scene_tree::running_phase_indent();
                        crate::observer::log(
                            crate::observer::LogLevel::Warn,
                            &format!(
                                "{indent}relevancy: no values extracted for field '{}' from result",
                                config.actual_field
                            ),
                        );
                        if let Some(body) = &result.body {
                            let preview =
                                serde_json::to_string(&body.to_json()).unwrap_or_default();
                            crate::observer::log(
                                crate::observer::LogLevel::Warn,
                                &format!(
                                    "{indent}  result preview: {}",
                                    &preview[..preview.len().min(300)]
                                ),
                            );
                        }
                    }
                }

                // k-recall@r contract: when the workload declares
                // `r:` in the relevancy block, it has asserted
                // that the database query was sized to retrieve
                // exactly that many results. Mismatch is a
                // correctness signal — the recall measurement is
                // only meaningful if the retrieval window matches
                // what the operator asked for. Fail the op rather
                // than silently producing a recall figure for an
                // off-by-one retrieval window.
                //
                // Under a predicate the window is capped by what
                // the predicate admits (SRD-115 §4.5): a target
                // cannot return more rows than qualify, so an op
                // that names its `admitted:` count must return
                // `min(r, admitted)` rows. Fewer than that is a
                // target dropping rows that qualify; more is a
                // target returning rows that do not.
                if let Some(r) = config.r {
                    let admitted = match &config.admitted_binding {
                        None => None,
                        Some(wire) => {
                            let count = ctx
                                .wires
                                .get(wire)
                                .and_then(value_to_u64_for_count)
                                .ok_or_else(|| {
                                    ExecutionError::Op(crate::adapter::AdapterError {
                                        error_name: "relevancy_error".into(),
                                        message: format!(
                                            "relevancy: `admitted: {wire}` did not yield a \
                                             row count at cycle {cycle}",
                                        ),
                                        retryable: false,
                                    })
                                })?;
                            Some(count)
                        }
                    };
                    let required = relevancy::required_rows(r, admitted);
                    if actual_ordered.len() != required {
                        let message = match admitted {
                            None => format!(
                                "relevancy: expected exactly r={r} results from \
                                 retrieval, got {} (k-recall@r contract). Either \
                                 size the query LIMIT to {r}, or remove the `r:` \
                                 declaration to fall back to first-k semantics.",
                                actual_ordered.len(),
                            ),
                            Some(n) => format!(
                                "relevancy: expected exactly {required} results from \
                                 retrieval, got {} (k-recall@r contract: r={r}, and \
                                 the predicate admits {n} rows, so min(r, admitted) = \
                                 {required}).",
                                actual_ordered.len(),
                            ),
                        };
                        return Err(ExecutionError::Op(crate::adapter::AdapterError {
                            error_name: "relevancy_error".into(),
                            message,
                            retryable: false,
                        }));
                    }
                }

                // k-recall@r semantics: the recall metric counts
                // how many of the *top-k* ground-truth items appear
                // anywhere in the *top-r* returned, divided by k.
                // Truncating `actual` to `k` (the pre-`r:` shape)
                // computes top-k ∩ top-k instead, which collapses
                // to ~K/R when the server post-filters and the
                // returned top-K rarely contains true neighbours —
                // that's the "stuck at 0.1" symptom for r=10×k.
                // When `r` is unset, fall back to k (the legacy
                // "first-k" behaviour).
                //
                // `expected` is scored as given. A row with fewer
                // than k neighbors arrives short when the workload
                // binds the dataset layer's live neighbors
                // (SRD-115 §4.5); its length is the live depth.
                let r_window = config.r.unwrap_or(config.k);
                let expected_sorted = relevancy::truncate_and_sort(&expected_raw, config.k);
                let actual_sorted = relevancy::truncate_and_sort(&actual_ordered, r_window);
                if expected_sorted.is_empty() {
                    self.metrics
                        .relevancy_empty_rows
                        .fetch_add(1, Ordering::Relaxed);
                    if let Some(cell) = &cell {
                        cell.validation()
                            .relevancy_empty_rows
                            .fetch_add(1, Ordering::Relaxed);
                    }
                }

                for func in &config.functions {
                    // No score: this function has nothing to measure
                    // on this row (attainable recall where no
                    // neighbor exists). The row is counted above.
                    let Some(score) =
                        func.compute(&expected_sorted, &actual_sorted, &actual_ordered, config.k)
                    else {
                        continue;
                    };
                    self.metrics.record_relevancy(func.metric_name(), score);
                    if let Some(cell) = &cell {
                        cell.validation()
                            .record_relevancy(func.metric_name(), score);
                    }
                    // Generic observability point: a relevancy
                    // score has been computed. The trace fires
                    // for ANY relevancy config (recall, precision,
                    // F1, MRR, AP) — no knowledge of the
                    // workload's domain. Labels carry whatever
                    // dimensions the surrounding scope tree
                    // pushed (phase, profile, optimize_for, k,
                    // r), so `--trace=` routing/filtering is
                    // entirely config-driven.
                    if crate::observer::trace_enabled() {
                        let intersect =
                            crate::relevancy::intersection_count(&expected_sorted, &actual_sorted);
                        let stats_labels = self
                            .metrics
                            .relevancy_stats
                            .get(func.metric_name())
                            .map(|s| s.labels().clone())
                            .unwrap_or_default();
                        crate::observer::trace(
                            &stats_labels,
                            &format!(
                                "event=relevancy.score cycle={cycle} \
                                 fn={func} k={k} r={r} \
                                 gt_card={gt} actual_card={ac} \
                                 intersect={inter} score={score:.6}",
                                func = func.metric_name(),
                                k = config.k,
                                r = config.r.unwrap_or(config.k),
                                gt = expected_sorted.len(),
                                ac = actual_sorted.len(),
                                inter = intersect,
                            ),
                        );
                    }
                }
            }

            // Phase 3: Admission. Every returned row must be one the
            // cycle's predicate admits (SRD-115 §4.8). A violation is
            // a failed validation like a failed assertion: counted,
            // and an op error under `strict`.
            // With no response there is no returned row to check
            // (SRD-125 §5): a failure, or not evaluated on an op that
            // declares an empty success, as for `verify:`.
            let admission = match (&self.admission, &result.body) {
                (Some(_), None) if self.succeeds_without_response => {
                    not_evaluated = true;
                    None
                }
                (Some(_), None) => {
                    failed_assertions.push(format!(
                        "admission: cycle {cycle}: the op returned no response, so no \
                         returned row could be checked"
                    ));
                    None
                }
                (Some(config), Some(body)) => {
                    match self.admission_keys(body.as_ref(), ctx, config) {
                        Ok(keys) => Some((config, keys)),
                        Err(why) => {
                            failed_assertions.push(format!("admission: cycle {cycle}: {why}"));
                            None
                        }
                    }
                }
                (None, _) => None,
            };
            if let Some((config, returned)) = admission {
                let wire = &config.admitted_wire;
                let admitted = ctx.wires.get(wire).ok_or_else(|| {
                    ExecutionError::Op(crate::adapter::AdapterError {
                        error_name: "admission_error".into(),
                        message: format!(
                            "admission: no admitted rows for '{wire}' at cycle {cycle}"
                        ),
                        retryable: false,
                    })
                })?;
                match crate::admission::first_not_admitted(&returned, &admitted) {
                    Ok(None) => {}
                    Ok(Some(key)) => failed_assertions.push(format!(
                        "admission: cycle {cycle} returned row {key}, which its predicate \
                         does not admit ({} rows returned)",
                        returned.len(),
                    )),
                    Err(why) => {
                        return Err(ExecutionError::Op(crate::adapter::AdapterError {
                            error_name: "admission_error".into(),
                            message: format!("admission: `admitted: {wire}` {why}"),
                            retryable: false,
                        }));
                    }
                }
            }
            let all_pass = failed_assertions.is_empty();

            if all_pass && not_evaluated {
                // SRD-124 V3: neither a pass nor a failure.
                self.metrics
                    .validations_not_evaluated
                    .fetch_add(1, Ordering::Relaxed);
                if let Some(cell) = &cell {
                    cell.validation()
                        .validations_not_evaluated
                        .fetch_add(1, Ordering::Relaxed);
                }
            } else if all_pass {
                self.metrics
                    .validations_passed
                    .fetch_add(1, Ordering::Relaxed);
                if let Some(cell) = &cell {
                    cell.validation()
                        .validations_passed
                        .fetch_add(1, Ordering::Relaxed);
                }
            } else {
                self.metrics
                    .validations_failed
                    .fetch_add(1, Ordering::Relaxed);
                if let Some(cell) = &cell {
                    cell.validation()
                        .validations_failed
                        .fetch_add(1, Ordering::Relaxed);
                }
                if self.strict {
                    return Err(ExecutionError::Op(crate::adapter::AdapterError {
                        error_name: "validation_failed".into(),
                        message: format!(
                            "result validation failed (strict mode): {}",
                            failed_assertions.join("; "),
                        ),
                        retryable: false,
                    }));
                }
            }

            Ok(result)
        })
    }
}

// =========================================================================
// YAML parsing
// =========================================================================

/// Allowed sub-keys under `relevancy:`. Anything outside this
/// vocabulary is a hard error — silent acceptance of typos
/// (e.g. `relevency:`) is exactly the failure mode SRD-15 §
/// "Strict mode" rules out.
const RELEVANCY_VOCAB: &[&str] = &["actual", "expected", "k", "r", "admitted", "functions"];

/// Parse `relevancy:` block from a ParsedOp's params.
///
/// **Strict.** Required fields (`actual`, `expected`) missing →
/// error. Unknown sub-keys → error. Non-numeric `k`/`r` → error.
/// Surviving `{name}` placeholders → error (they should already
/// have been resolved by the SRD-16 single read path before this
/// function runs).
///
/// Expected YAML structure:
/// ```yaml
/// relevancy:
///   actual: key
///   expected: "{ground_truth}"
///   k: 10                       # or "{k}" — resolved beforehand
///   r: 64                       # optional
///   admitted: admitted_count    # optional wire; requires r
///   functions: [recall, …]
/// ```
fn parse_relevancy(
    template: &nmbrs_workload::model::ParsedOp,
    wires: &dyn WireSource,
) -> Result<Option<RelevancyConfig>, String> {
    let Some(rel) = template.params.get("relevancy") else {
        return Ok(None);
    };
    let obj = rel.as_object().ok_or_else(|| {
        format!(
            "op '{}': relevancy: expected a mapping, got {kind}",
            template.name,
            kind = match rel {
                serde_json::Value::Null => "null",
                serde_json::Value::Bool(_) => "boolean",
                serde_json::Value::Number(_) => "number",
                serde_json::Value::String(_) => "string",
                serde_json::Value::Array(_) => "array",
                _ => "unknown",
            },
        )
    })?;

    // Closed-vocabulary check.
    for k in obj.keys() {
        if !RELEVANCY_VOCAB.contains(&k.as_str()) {
            return Err(format!(
                "op '{op}' relevancy: unknown key '{k}'. Allowed: [{vocab}]",
                op = template.name,
                vocab = RELEVANCY_VOCAB.join(", "),
            ));
        }
    }

    let actual_field = obj
        .get("actual")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            format!(
                "op '{}' relevancy: missing required field 'actual' (string column name)",
                template.name,
            )
        })?
        .to_string();
    let expected_binding = obj
        .get("expected")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            format!(
                "op '{}' relevancy: missing required field 'expected' (binding reference)",
                template.name,
            )
        })?
        .to_string();

    let k_label = format!("op '{}' relevancy.k", template.name);
    let k = parse_count_param(obj.get("k"), &k_label, wires)?.ok_or_else(|| {
        format!(
            "op '{}' relevancy: missing required field 'k' (integer)",
            template.name,
        )
    })? as usize;

    let r_label = format!("op '{}' relevancy.r", template.name);
    let r: Option<usize> = parse_count_param(obj.get("r"), &r_label, wires)?.map(|n| n as usize);

    if let Some(rv) = r
        && rv < k
    {
        return Err(format!(
            "op '{op}' relevancy: r={rv} is smaller than k={k}; \
                 the k-recall@r contract requires r >= k",
            op = template.name,
        ));
    }

    // `admitted:` names the wire that says how many rows the
    // cycle's predicate admits. It only ever relaxes the `r`
    // contract, so without `r:` it would be read and do nothing.
    let admitted_binding: Option<String> = match obj.get("admitted") {
        None => None,
        Some(v) => {
            let name = v
                .as_str()
                .map(|s| s.trim().trim_matches(|c| c == '{' || c == '}').trim())
                .filter(|s| is_bare_ident(s))
                .ok_or_else(|| {
                    format!(
                        "op '{op}' relevancy.admitted: expected the name of a wire \
                         holding the number of rows the predicate admits",
                        op = template.name,
                    )
                })?;
            if r.is_none() {
                return Err(format!(
                    "op '{op}' relevancy: `admitted: {name}` caps the retrieval window \
                     `r:`, and this op declares no `r:`. Declare `r:` or remove `admitted:`.",
                    op = template.name,
                ));
            }
            Some(name.to_string())
        }
    };

    let functions: Vec<RelevancyFn> = match obj.get("functions") {
        None => vec![RelevancyFn::Recall],
        Some(serde_json::Value::Array(arr)) => {
            let mut out: Vec<RelevancyFn> = Vec::new();
            for (i, v) in arr.iter().enumerate() {
                let name = v.as_str().ok_or_else(|| {
                    format!(
                        "op '{op}' relevancy.functions[{i}]: expected a string, got {kind}",
                        op = template.name,
                        kind = match v {
                            serde_json::Value::Null => "null",
                            serde_json::Value::Bool(_) => "boolean",
                            serde_json::Value::Number(_) => "number",
                            serde_json::Value::Array(_) => "array",
                            serde_json::Value::Object(_) => "object",
                            _ => "unknown",
                        },
                    )
                })?;
                let func = RelevancyFn::parse(name).ok_or_else(|| {
                    format!(
                        "op '{op}' relevancy.functions[{i}]: unknown function '{name}'",
                        op = template.name,
                    )
                })?;
                out.push(func);
            }
            if out.is_empty() {
                return Err(format!(
                    "op '{op}' relevancy.functions: empty list — declare at least one \
                     function or remove the field to default to [recall]",
                    op = template.name,
                ));
            }
            out
        }
        Some(_) => {
            return Err(format!(
                "op '{op}' relevancy.functions: expected an array of strings",
                op = template.name,
            ));
        }
    };

    Ok(Some(RelevancyConfig {
        actual_field,
        expected_binding,
        k,
        r,
        admitted_binding,
        functions,
    }))
}

/// Parse a YAML count parameter (`k:` or `r:`) — strict.
/// Accepts only a JSON integer or a literal numeric string.
/// `{name}` placeholders are *not* resolved here: the SRD-16
/// single read path means every placeholder must already have
/// been resolved by
/// [`crate::scope::resolve_placeholders_in_op_params`] (called
/// from `ValidatingDispenser::wrap` against the dispenser's own
/// canonical kernel — SRD-68 Push 5c-cleanup). Surviving `{…}`
/// shapes are a workload bug and surface as `Err`. The caller
/// decides whether the parameter is required or optional —
/// `None` here means "absent," not "unresolvable."
fn parse_count_param(
    val: Option<&serde_json::Value>,
    field_label: &str,
    wires: &dyn WireSource,
) -> Result<Option<u64>, String> {
    let Some(v) = val else {
        return Ok(None);
    };
    if let Some(n) = v.as_u64() {
        return Ok(Some(n));
    }
    let s = match v.as_str() {
        Some(s) => s,
        None => {
            return Err(format!(
                "{field_label}: expected an integer or numeric string, got {kind}",
                kind = match v {
                    serde_json::Value::Null => "null",
                    serde_json::Value::Bool(_) => "boolean",
                    serde_json::Value::Array(_) => "array",
                    serde_json::Value::Object(_) => "object",
                    _ => "unsupported value",
                },
            ));
        }
    };
    let trimmed = s.trim();
    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        return Err(format!(
            "{field_label}: '{trimmed}' was not resolved before parameter parsing — \
             this is a placeholder-resolution bug, not a config-time issue. The \
             single-read-path resolver should have substituted it from the kernel."
        ));
    }
    // Bare wire-name form. When `k:` or `r:` names a bare identifier
    // and the kernel the op is bound against knows it, read the value
    // at wrap time. Same one-shot evaluation as the `{k}`
    // text-template form, but without the placeholder wrapper. Numeric
    // strings ("100") fall through to the parse below: they are
    // literals, not wire references.
    if is_bare_ident(trimmed)
        && let Some(value) = wires.get(trimmed)
    {
        return value_to_u64_for_count(value)
            .ok_or_else(|| {
                format!(
                    "{field_label}: wire '{trimmed}' resolved but its value is not \
             coercible to a non-negative integer"
                )
            })
            .map(Some);
    }
    match trimmed.parse::<u64>() {
        Ok(n) => Ok(Some(n)),
        Err(_) => Err(format!(
            "{field_label}: '{trimmed}' is not a valid non-negative integer \
             (and not declared as a wire name on the op-template kernel)"
        )),
    }
}

/// Predicate for a bare Polydat identifier (single ident-shaped token).
/// Inlined locally to avoid pulling the `crate::wires::is_bare_ident`
/// pub-but-unexported helper into this file's surface.
fn is_bare_ident(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Coerce a kernel `Value` to a non-negative integer suitable for
/// `k:` / `r:` count fields. U64 / F64 (non-negative) accepted;
/// other variants signal a type mismatch the caller surfaces.
pub(crate) fn value_to_u64_for_count(value: polydat::ast::Value) -> Option<u64> {
    use polydat::ast::Value;
    match value {
        Value::U64(n) => Some(n),
        Value::I64(n) => u64::try_from(n).ok(),
        Value::Str(s) => crate::runner::parse_count(&s),
        Value::F64(f) if f.is_finite() && f >= 0.0 => Some(f as u64),
        Value::Bool(true) => Some(1),
        Value::Bool(false) => Some(0),
        _ => None,
    }
}

// =========================================================================
// Result extraction
// =========================================================================

/// Extract integer indices from a result body for relevancy comparison.
///
/// Tries adapter-native downcast first, then falls back to JSON extraction.
fn extract_actual_indices(result: &OpResult, field: &str) -> Vec<i64> {
    let Some(body) = &result.body else {
        return Vec::new();
    };
    extract_indices_from_json(&body.to_json(), field)
}

/// Extract integer values for a named field from JSON result structure.
fn extract_indices_from_json(json: &serde_json::Value, field: &str) -> Vec<i64> {
    match json {
        serde_json::Value::Array(rows) => rows
            .iter()
            .filter_map(|row| json_field_as_i64(row.get(field)?))
            .collect(),
        serde_json::Value::Object(obj) => {
            if let Some(rows) = obj.get("rows") {
                return extract_indices_from_json(rows, field);
            }
            obj.get(field)
                .and_then(json_field_as_i64)
                .into_iter()
                .collect()
        }
        _ => Vec::new(),
    }
}

/// Coerce a JSON value to i64: native integer, or parse from string.
fn json_field_as_i64(v: &serde_json::Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.parse().ok())
}

/// Extract integer ground-truth indices from a typed `Value`.
///
/// Single read path: at cycle time, [`ValidatingDispenser::execute`]
/// reads the value via `ctx.wires.get(name)` (a live read through
/// the per-fiber op-template kernel — same canonical-scope contract
/// MetricsDispenser uses), then hands it here for type-aware
/// extraction.
///
/// Fast path for the typed-array vector data path (SRD 53
/// §"Native vector PortType"): when the binding produces
/// `Value::VecI32` / `Value::VecF32` (the shape
/// `neighbor_indices_at` and friends emit), the slice is read
/// directly with no string round-trip. String fallback covers
/// legacy bindings that emit `Value::Str("[1, 5, 12, ...]")` or
/// `Value::Str("1,5,12,...")`.
fn resolve_expected_from_value(value: &polydat::ast::Value) -> Vec<i64> {
    match value {
        // Typed-slice fast paths — zero-copy read, no parse.
        polydat::ast::Value::VecI32(slice) => slice.as_slice().iter().map(|&x| x as i64).collect(),
        polydat::ast::Value::VecI64(slice) => slice.as_slice().to_vec(),
        polydat::ast::Value::VecF32(slice) => {
            // Vector ground-truth indices are integer-valued
            // by domain. Truncating fractional parts is the
            // correct semantic; anything else would mean the
            // dataset's index column is mis-typed at the source.
            slice.as_slice().iter().map(|&x| x as i64).collect()
        }
        polydat::ast::Value::VecF64(slice) => slice.as_slice().iter().map(|&x| x as i64).collect(),
        // SRD-70 projection landed as structural JSON (mixed or
        // string-typed columns): integer-valued leaves extract,
        // numeric strings parse, anything else drops.
        polydat::ast::Value::Json(j) => match &**j {
            serde_json::Value::Array(elems) => elems.iter().filter_map(json_field_as_i64).collect(),
            other => json_field_as_i64(other).into_iter().collect(),
        },
        polydat::ast::Value::Str(s) => parse_int_array(s),
        polydat::ast::Value::U64(v) => vec![*v as i64],
        _ => {
            // Display-string fallback for anything else.
            let s = value.to_display_string();
            parse_int_array(&s)
        }
    }
}

/// Parse a string containing integers into a `Vec<i64>`.
///
/// Handles formats: `[1, 5, 12]`, `1,5,12`, `1 5 12`.
fn parse_int_array(s: &str) -> Vec<i64> {
    let trimmed = s.trim().trim_start_matches('[').trim_end_matches(']');
    trimmed
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.trim().parse::<i64>().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_int_array_bracket_format() {
        assert_eq!(parse_int_array("[1, 5, 12, 23]"), vec![1, 5, 12, 23]);
    }

    /// SRD-32a unification drift-guard: `CORE_OP_PARAMS` is the
    /// NON-wrapper core vocabulary. Wrapper fields are accepted by the
    /// op closed-vocab guard via the registry's `owns_field`, so a
    /// wrapper field appearing in `CORE_OP_PARAMS` is duplication that
    /// reintroduces the very two-lists-to-maintain trap this unification
    /// removed. Fail loudly if one creeps back in.
    #[test]
    fn core_op_params_disjoint_from_owned_fields() {
        let registry = crate::wrapper_registry::WrapperRegistry::from_inventory();
        let owned = registry.all_owned_fields();
        let dupes: Vec<&str> = CORE_OP_PARAMS
            .iter()
            .copied()
            .filter(|p| owned.contains(p))
            .collect();
        assert!(
            dupes.is_empty(),
            "these CORE_OP_PARAMS are already wrapper-owned (remove them — \
             the guard accepts them via WrapperRegistry::owns_field): {dupes:?}",
        );
    }

    /// The type-safe replacement for the CLI-coincidence hole: a
    /// wrapper field that is NEITHER a CLI param NOR in CORE_OP_PARAMS
    /// must still be recognized, purely because a wrapper declares it.
    /// `readout` is exactly such a field (opt-in op status, never CLI-
    /// settable), so it is the live regression witness.
    #[test]
    fn wrapper_field_accepted_without_cli_or_core_membership() {
        let registry = crate::wrapper_registry::WrapperRegistry::from_inventory();
        assert!(
            registry.owns_field("readout"),
            "readout must be registry-owned"
        );
        assert!(
            registry.owns_field("errors"),
            "errors must be registry-owned (was riding the CLI hatch)"
        );
        assert!(
            registry.owns_field("tries"),
            "tries must be registry-owned (was riding the CLI hatch)"
        );
        assert!(
            !CORE_OP_PARAMS.contains(&"readout"),
            "readout should NOT be in CORE_OP_PARAMS — it's wrapper-owned"
        );
    }

    #[test]
    fn parse_int_array_comma_format() {
        assert_eq!(parse_int_array("1,5,12,23"), vec![1, 5, 12, 23]);
    }

    #[test]
    fn parse_int_array_space_format() {
        assert_eq!(parse_int_array("1 5 12 23"), vec![1, 5, 12, 23]);
    }

    #[test]
    fn parse_int_array_empty() {
        assert_eq!(parse_int_array("[]"), Vec::<i64>::new());
        assert_eq!(parse_int_array(""), Vec::<i64>::new());
    }

    #[test]
    fn extract_indices_from_json_array() {
        let json = serde_json::json!([
            {"key": 5, "distance": 0.1},
            {"key": 12, "distance": 0.2},
            {"key": 3, "distance": 0.3},
        ]);
        assert_eq!(extract_indices_from_json(&json, "key"), vec![5, 12, 3]);
    }

    #[test]
    fn extract_indices_from_json_rows_wrapper() {
        let json = serde_json::json!({
            "rows": [
                {"key": 5},
                {"key": 12},
            ]
        });
        assert_eq!(extract_indices_from_json(&json, "key"), vec![5, 12]);
    }

    #[test]
    fn validation_metrics_record_relevancy() {
        let labels = Labels::of("activity", "test");
        let metrics = ValidationMetrics::new(
            &labels,
            &[RelevancyFn::Recall, RelevancyFn::Precision],
            10,
            Some(20),
        );
        // Family names are bare function names; `k` and
        // `r` ride on the F64Stats's labels so consumers
        // can query e.g. `recall{k="10",r="20"}`.
        assert!(metrics.relevancy_stats.contains_key("recall"));
        assert!(metrics.relevancy_stats.contains_key("precision"));
        assert!(!metrics.relevancy_stats.contains_key("f1"));

        // The F64Stats labels carry k and r.
        let recall_labels = metrics.relevancy_stats["recall"].labels();
        assert_eq!(recall_labels.get("k"), Some("10"));
        assert_eq!(recall_labels.get("r"), Some("20"));

        metrics.record_relevancy("recall", 0.85);
        metrics.record_relevancy("recall", 0.90);
        let snap = metrics.relevancy_stats["recall"].snapshot();
        assert_eq!(snap.len(), 2);
    }

    #[test]
    fn validation_metrics_r_defaults_to_k() {
        let labels = Labels::of("activity", "test");
        // No `r:` in the relevancy config → the metric's
        // `r` label equals `k` (legacy first-k semantics).
        let metrics = ValidationMetrics::new(&labels, &[RelevancyFn::Recall], 100, None);
        let l = metrics.relevancy_stats["recall"].labels();
        assert_eq!(l.get("k"), Some("100"));
        assert_eq!(l.get("r"), Some("100"));
    }

    #[test]
    fn resolve_expected_string_array_form() {
        let v = polydat::ast::Value::Str("[1, 5, 12, 23]".into());
        assert_eq!(resolve_expected_from_value(&v), vec![1, 5, 12, 23]);
    }

    #[test]
    fn resolve_expected_string_csv_form() {
        let v = polydat::ast::Value::Str("1,5,12".into());
        assert_eq!(resolve_expected_from_value(&v), vec![1, 5, 12]);
    }

    #[test]
    fn resolve_expected_native_veci32_fast_path() {
        // The fast path the dataset accessors emit
        // (`neighbor_indices_at` etc. → Value::VecI32). No
        // string round-trip happens; the slice is read directly.
        use polydat::ast::{SliceArc, Value};
        let slice = SliceArc::<i32>::from_vec(vec![1, 5, 12, 23, 100]);
        let v = Value::VecI32(slice);
        assert_eq!(resolve_expected_from_value(&v), vec![1, 5, 12, 23, 100]);
    }

    #[test]
    fn resolve_expected_native_vecf32_fast_path() {
        // VecF32 ground truth (rare but legal — some datasets
        // store ranks as floats). Truncates to i64.
        use polydat::ast::{SliceArc, Value};
        let slice = SliceArc::<f32>::from_vec(vec![1.0, 2.0, 3.0]);
        let v = Value::VecF32(slice);
        assert_eq!(resolve_expected_from_value(&v), vec![1, 2, 3]);
    }

    #[test]
    fn parse_relevancy_from_params() {
        let mut template = nmbrs_workload::model::ParsedOp::simple("test", "SELECT key FROM t");
        template.params.insert(
            "relevancy".into(),
            serde_json::json!({
                "actual": "key",
                "expected": "{ground_truth}",
                "k": 10,
                "functions": ["recall", "precision", "f1"]
            }),
        );
        let config = parse_relevancy(&template, &crate::wires::NULL_WIRES)
            .unwrap()
            .unwrap();
        assert_eq!(config.actual_field, "key");
        assert_eq!(config.expected_binding, "{ground_truth}");
        assert_eq!(config.k, 10);
        assert!(config.r.is_none(), "r should default to None when absent");
        assert_eq!(config.functions.len(), 3);
        assert_eq!(config.functions[0], RelevancyFn::Recall);
        assert_eq!(config.functions[1], RelevancyFn::Precision);
        assert_eq!(config.functions[2], RelevancyFn::F1);
    }

    #[test]
    fn parse_relevancy_with_r_for_k_recall_at_r() {
        // 10-recall@100: retrieve 100, score against the first
        // 10. The `r` field is parsed alongside `k` from the
        // same numeric/`{name}` shapes.
        let mut template = nmbrs_workload::model::ParsedOp::simple("test", "SELECT key FROM t");
        template.params.insert(
            "relevancy".into(),
            serde_json::json!({
                "actual": "key",
                "expected": "{ground_truth}",
                "k": 10,
                "r": 100,
                "functions": ["recall"],
            }),
        );
        let config = parse_relevancy(&template, &crate::wires::NULL_WIRES)
            .unwrap()
            .unwrap();
        assert_eq!(config.k, 10);
        assert_eq!(config.r, Some(100));
    }

    #[test]
    fn parse_relevancy_r_accepts_string_form() {
        let mut template = nmbrs_workload::model::ParsedOp::simple("test", "SELECT key FROM t");
        template.params.insert(
            "relevancy".into(),
            serde_json::json!({
                "actual": "key",
                "expected": "{ground_truth}",
                "k": "10",
                "r": "100",
            }),
        );
        let config = parse_relevancy(&template, &crate::wires::NULL_WIRES)
            .unwrap()
            .unwrap();
        assert_eq!(config.k, 10);
        assert_eq!(config.r, Some(100));
    }

    #[test]
    fn parse_relevancy_missing() {
        let template = nmbrs_workload::model::ParsedOp::simple("test", "INSERT");
        assert!(
            parse_relevancy(&template, &crate::wires::NULL_WIRES)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn parse_relevancy_k_and_r_accept_bare_wire_names() {
        // `k: k` (bare wire-name) resolves against the kernel the op
        // is bound against, at wrap time. Same one-shot
        // evaluation as the `{k}` text-template form but without
        // the placeholder braces.
        let kernel = crate::scope_kernel::ScopeKernel::compile(
            "input cycle: u64\n\
             const k := 10\n\
             const limit := 100\n",
        )
        .expect("compile scope kernel wires");
        let wires: &dyn WireSource = &kernel;

        let mut template = nmbrs_workload::model::ParsedOp::simple("test", "SELECT key FROM t");
        template.params.insert(
            "relevancy".into(),
            serde_json::json!({
                "actual": "key",
                "expected": "{ground_truth}",
                "k": "k",            // bare wire-name
                "r": "limit",        // bare wire-name
                "functions": ["recall"],
            }),
        );
        let config = parse_relevancy(&template, wires).unwrap().unwrap();
        assert_eq!(config.k, 10, "bare `k:` resolved through wires");
        assert_eq!(config.r, Some(100), "bare `r:` resolved through wires");
    }

    #[test]
    fn parse_relevancy_bare_name_falls_through_to_int_parse_when_no_wire_has_it() {
        // A bare identifier in `k:` that names no wire of the op's
        // kernel errors clearly: it is not a wire reference and is not
        // a valid integer either.
        let mut template = nmbrs_workload::model::ParsedOp::simple("test", "SELECT key FROM t");
        template.params.insert(
            "relevancy".into(),
            serde_json::json!({
                "actual": "key",
                "expected": "{ground_truth}",
                "k": "k",
                "functions": ["recall"],
            }),
        );
        let err = parse_relevancy(&template, &crate::wires::NULL_WIRES).unwrap_err();
        assert!(
            err.contains("'k' is not a valid non-negative integer"),
            "diagnostic should describe the parse failure: {err}"
        );
    }
}
