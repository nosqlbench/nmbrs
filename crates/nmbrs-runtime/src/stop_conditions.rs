// Copyright (c) nosqlbench
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or
// implied. See the License for the specific language governing
// permissions and limitations under the License.

//! SRD-83 — stop conditions. **Steps 1–2: runtime-state wires + the
//! scoped predicate.**
//!
//! A stop-condition predicate (SRD-83 Part 2) reads a shell's live
//! state — how many ops ran, how many errored, how long it's been
//! going. Those values are exposed as **volatile externs**; the
//! executor injects a [`RuntimeState`] snapshot before each evaluation.
//!
//! The predicate is compiled (`compile_stop_condition`) as an SRD-84
//! **shape 2** [`ScopedPredicate`] bound to the shell's phase kernel — a
//! scope-bound, callable expression over the runtime-state externs —
//! *not* baked into the phase kernel's own matter. The firing events /
//! settle daemon (step 3) drive [`RuntimeState::trips`] per trigger.

use std::sync::Arc;

use crate::scope_kernel::ScopeKernel;
use polydat::ast::Value;
use polydat::dsl::stub::{ExprStub, GraphMatter};

use crate::phase_outcome::Outcome;

/// An SRD-84 **shape 2** expression bound to a scope: its matter built
/// under the scope (so it reads every name in scope), on the scope's
/// engine, with the one output it evaluates. Evaluated many times after
/// its inputs are written; each pull re-evaluates its volatile cone.
pub struct ScopedPredicate {
    kernel: ScopeKernel,
    output: String,
    /// The output's declared type, by which its truthiness is read.
    output_type: polydat::ast::PortType,
}

impl ScopedPredicate {
    /// Bind `matter`, which defines `output` and the externs it reads,
    /// under `parent`, compiled with `options`: the source directory
    /// and library paths its modules are found in, and the strict flag.
    pub fn bind(
        parent: &ScopeKernel,
        output: &str,
        matter: GraphMatter,
        options: polydat::dsl::CompileOptions,
    ) -> Result<Self, String> {
        let kernel = ScopeKernel::build_under(
            parent.kernel(),
            crate::scope_kernel::SourceMatter::statements(
                output,
                matter.into_statements(),
                options,
            )
            .reads_only(),
        )
        .map_err(|e| format!("scoped-expr subscope: {e}"))?;
        let output_type = kernel
            .output_type(output)
            .ok_or_else(|| format!("scoped-expr: no output `{output}`"))?;
        Ok(Self {
            kernel,
            output: output.to_string(),
            output_type,
        })
    }

    /// The names this expression reads from outside itself: the
    /// runtime-state wires it declares and the names of the scope it is
    /// bound under.
    pub fn reads(&self) -> Vec<String> {
        self.kernel.program().input_names()
    }

    /// The kernel whose inputs are written before an evaluation.
    pub fn dataflow(&mut self) -> &mut dyn polydat::Kernel {
        self.kernel.kernel_mut()
    }

    /// The expression's value now.
    pub fn eval(&mut self) -> Value {
        self.kernel.pull(&self.output)
    }

    /// The expression's truthiness, by polydat's one rule
    /// (`Value::is_truthy_as` the output's declared type): a comparison
    /// answers `Bool`, and a value with no answer (`None`) is false.
    pub fn is_true(&mut self) -> bool {
        self.eval().is_truthy_as(self.output_type)
    }
}

pub mod wire {
    //! Canonical runtime-state wire names a stop-condition predicate may
    //! read. A predicate references the ones it needs; the rest are absent
    //! from its kernel and skipped at injection.
    //!
    //! Predicate vocabulary. Every counter wire is named EXACTLY as
    //! its registered instrument (`ActivityMetrics::register_on`), so
    //! the guard language and the metric namespace are one vocabulary
    //! — what you see in metrics.db / the status line is what you can
    //! guard on. No derived pseudo-counters and no precomputed rates:
    //! a rate is written in the predicate from these base counters
    //! (e.g. `to_f64(result_failure) > to_f64(cycles_total) * 0.05`).
    //! Anything beyond this per-shell fast path (timers, windows,
    //! other phases) reads through the `metric(...)` /
    //! `metric_window(...)` reader nodes — predicates are full
    //! polydat.

    /// Cycles completed so far — the `cycles_total` instrument.
    pub const CYCLES_TOTAL: &str = "cycles_total";
    /// Terminal failed ops so far — the `result_failure` instrument.
    /// An op that exhausts its whole `tries` budget counts once here;
    /// transient failures that a retry absorbs never do.
    pub const RESULT_FAILURE: &str = "result_failure";
    /// Resolved attempts — the `attempt_total` instrument. Counted at
    /// RESOLUTION (same discipline as the result instruments), so
    /// `attempt_total == attempt_success + attempt_failure` at every
    /// read and it is the exact denominator for attempt rates.
    pub const ATTEMPT_TOTAL: &str = "attempt_total";
    /// Resolved successful attempts — the `attempt_success` instrument.
    pub const ATTEMPT_SUCCESS: &str = "attempt_success";
    /// Resolved failed attempts (terminal or not) — the
    /// `attempt_failure` instrument. `attempt_success +
    /// attempt_failure` is the resolved-attempt denominator;
    /// in-flight attempts are deliberately not represented (a rate
    /// over dispatch-time counts skews low by the in-flight window).
    pub const ATTEMPT_FAILURE: &str = "attempt_failure";
    /// Wall time since the shell started (`u64`, milliseconds).
    /// Shell state, not an instrument.
    pub const ELAPSED_MS: &str = "elapsed_ms";
    /// Scenario shells — child phases declared / failed / finished.
    /// Shell state, not instruments.
    pub const CHILDREN_TOTAL: &str = "children_total";
    pub const CHILDREN_FAILED: &str = "children_failed";
    pub const CHILDREN_DONE: &str = "children_done";
}

/// A snapshot of a shell's runtime state, injected into its
/// stop-condition predicate kernel before each evaluation. SRD-83
/// Part 2. Cheap to copy; the executor builds one from the live
/// activity counters (`cycles_completed` / `errors_total`) plus the
/// phase clock, and from child outcomes for a scenario shell.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RuntimeState {
    pub cycles_total: u64,
    pub result_failure: u64,
    pub elapsed_ms: u64,
    pub attempt_total: u64,
    pub attempt_success: u64,
    pub attempt_failure: u64,
    pub children_total: u64,
    pub children_failed: u64,
    pub children_done: u64,
}

impl RuntimeState {
    /// Terminal-failure fraction for the human trip message ONLY —
    /// derived here exactly as a predicate would derive it
    /// (`result_failure / cycles_total`). Predicates never read a
    /// precomputed rate: they write the division themselves from the
    /// instrument-named wires.
    fn result_failure_fraction(&self) -> f64 {
        if self.cycles_total == 0 {
            0.0
        } else {
            self.result_failure as f64 / self.cycles_total as f64
        }
    }

    /// Attempt-failure fraction for the trip message — failed over
    /// resolved attempts (`attempt_failure / (attempt_success +
    /// attempt_failure)`), the see-through-retries view.
    fn attempt_failure_fraction(&self) -> f64 {
        if self.attempt_total == 0 {
            0.0
        } else {
            self.attempt_failure as f64 / self.attempt_total as f64
        }
    }

    /// Human-readable snapshot of the live wires at evaluation time, for a
    /// tripped condition's message — so the failure reports the ACTUAL
    /// values (`op_count=523, errors=22, error_rate=4.21%`) that crossed the
    /// threshold, not just the predicate text. Adapts to the shell: a
    /// scenario/workload shell reports `children_*`; a phase shell reports
    /// the op / error counts.
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if self.children_total > 0 {
            parts.push(format!(
                "children_done={}/{}",
                self.children_done, self.children_total
            ));
            if self.children_failed > 0 {
                parts.push(format!("children_failed={}", self.children_failed));
            }
        } else {
            parts.push(format!("cycles_total={}", self.cycles_total));
            parts.push(format!("result_failure={}", self.result_failure));
            parts.push(format!(
                "result_failure/cycles_total={:.2}%",
                self.result_failure_fraction() * 100.0
            ));
            // Attempts earn a mention when they carry signal: retries
            // active (resolved attempts exceed cycles) or any attempt
            // failed (an attempt-wire guard may have tripped).
            if self.attempt_total > self.cycles_total || self.attempt_failure > 0 {
                parts.push(format!(
                    "attempt_failure={}/{}",
                    self.attempt_failure, self.attempt_total
                ));
                parts.push(format!(
                    "attempt_failure_fraction={:.2}%",
                    self.attempt_failure_fraction() * 100.0
                ));
            }
        }
        parts.push(format!("elapsed={:.1}s", self.elapsed_ms as f64 / 1000.0));
        parts.join(", ")
    }

    /// The `(wire, value)` pairs this snapshot supplies. The single
    /// source for the wire→`Value` mapping, so the injector and any
    /// extern-declaration list stay in agreement.
    fn wires(&self) -> [(&'static str, Value); 9] {
        [
            (wire::CYCLES_TOTAL, Value::U64(self.cycles_total)),
            (wire::RESULT_FAILURE, Value::U64(self.result_failure)),
            (wire::ELAPSED_MS, Value::U64(self.elapsed_ms)),
            (wire::ATTEMPT_TOTAL, Value::U64(self.attempt_total)),
            (wire::ATTEMPT_SUCCESS, Value::U64(self.attempt_success)),
            (wire::ATTEMPT_FAILURE, Value::U64(self.attempt_failure)),
            (wire::CHILDREN_TOTAL, Value::U64(self.children_total)),
            (wire::CHILDREN_FAILED, Value::U64(self.children_failed)),
            (wire::CHILDREN_DONE, Value::U64(self.children_done)),
        ]
    }

    /// Inject this snapshot into a predicate kernel: for each runtime-
    /// state wire the program declares as an input, write the current
    /// value. Wires the predicate doesn't reference are absent (no
    /// input of the name) and skipped; a refused write on a
    /// mis-declared extern is swallowed (the step-2 predicate compile
    /// declares the externs with matching types).
    pub fn inject_into(&self, ctx: &mut dyn polydat::Kernel) {
        for (name, value) in self.wires() {
            if ctx.input_port_type(name).is_some() {
                let _ = ctx.set_input(name, value);
            }
        }
    }

    /// Evaluate a stop-condition predicate against this snapshot:
    /// inject the runtime-state wires, then read the predicate's
    /// truthiness. `true` means the condition has tripped.
    pub fn trips(&self, condition: &mut ScopedPredicate) -> bool {
        self.inject_into(condition.dataflow());
        condition.is_true()
    }
}

/// Graph matter (SRD-84 shape 1) declaring the runtime-state wires as
/// typed externs, in a stable order with types matching
/// [`RuntimeState::wires`]. Built — not string-parsed — so a
/// stop-condition predicate compiled over it can reference any wire;
/// `inject_into` / `trips` then populate the ones it actually uses.
pub fn extern_matter() -> GraphMatter {
    let mut m = GraphMatter::new();
    m.extern_wire::<u64>(wire::CYCLES_TOTAL)
        .extern_wire::<u64>(wire::RESULT_FAILURE)
        .extern_wire::<u64>(wire::ELAPSED_MS)
        .extern_wire::<u64>(wire::ATTEMPT_TOTAL)
        .extern_wire::<u64>(wire::ATTEMPT_SUCCESS)
        .extern_wire::<u64>(wire::ATTEMPT_FAILURE)
        .extern_wire::<u64>(wire::CHILDREN_TOTAL)
        .extern_wire::<u64>(wire::CHILDREN_FAILED)
        .extern_wire::<u64>(wire::CHILDREN_DONE);
    m
}

/// Compile a stop-condition predicate (SRD-83 Part 2) as an SRD-84
/// **shape 2** [`ScopedPredicate`] bound to the shell's `phase_kernel`: a
/// `volatile` expression living in that kernel's lexical scope, over
/// the runtime-state externs, coerced to `u64` truthiness. The executor
/// (step 3) evaluates it per trigger via [`RuntimeState::trips`].
///
/// The predicate is *not* baked into the phase kernel's own matter — it
/// is a separate sub-context, so authored phase bindings and evaluated
/// stop predicates stay orthogonal concerns.
pub fn compile_stop_condition(
    phase_kernel: &ScopeKernel,
    idx: usize,
    when: &str,
    options: &polydat::dsl::CompileOptions,
) -> Result<ScopedPredicate, String> {
    let name = format!("__stop_cond_{idx}");
    // The predicate declares the runtime-state wires and nothing else.
    // Every other name it reads is the phase scope's, by polydat's rule
    // for a module built under a scope (subcontext_construction.md
    // §2.5): a `shared` cell and a stream's kept list are read live, a
    // const by value, a computed binding through its cell. A name the
    // scope does not have is refused, naming the nearest name. The
    // phase's scope is synthesized with the names its stop rules read
    // (`scope::build_scope`'s `watch_reads`), so a rule reads a name of
    // an enclosing scope whether or not an op mentions it (SRD-128 §1).
    let mut matter = extern_matter();
    matter.bind(
        ExprStub::parse(&name, when)
            .map_err(|e| format!("stop condition {idx} predicate `{when}`: {e}"))?
            .returning::<u64>()
            .volatile(),
    );
    ScopedPredicate::bind(phase_kernel, &name, matter, options.clone())
        .map_err(|e| format!("stop condition {idx} predicate `{when}`: {e}"))
}

/// SRD-101 — compile a `continue_if` predicate into a gate kernel with a single
/// output, `__continue_if := <when>`.
///
/// The iteration coordinates (`p`, `k`, …) are pre-declared as `extern`s **at
/// their runtime types** (from `coords`' [`Value::port_type`]) so the compiler
/// does not default them — an `Ext<Partition>` coordinate must be typed `ext`,
/// not `u64`, for `end_of(p)` to type-check. Every OTHER free identifier the
/// predicate reads — outer-scope consts like `effective_max_size` — is left to
/// the compiler's auto-extern; [`eval_continue_if`] then wires those in from the
/// parent scope's cascade at materialisation. `coords` is a representative
/// iteration's bindings (all iterations of a comprehension share coordinate
/// names + types).
pub fn compile_continue_if(
    when: &str,
    coords: &[(String, Value)],
    strict: bool,
) -> Result<Arc<ScopeKernel>, String> {
    let mut source = String::new();
    for (name, value) in coords {
        let Some(ty) = value.port_type() else {
            return Err(format!(
                "continue_if predicate `{when}`: coordinate `{name}` has no value"
            ));
        };
        source.push_str(&format!("extern {name}: {}\n", ty.to_keyword()));
    }
    source.push_str(&format!("__continue_if := {when}"));
    let options = polydat::dsl::CompileOptions::default()
        .keep_outputs(["__continue_if"])
        .strict(strict);
    crate::bindings::compile_scope_kernel(&source, &options)
        .map(Arc::new)
        .map_err(|e| format!("continue_if predicate `{when}`: {e}"))
}

/// SRD-101 — evaluate a compiled `continue_if` gate for ONE iteration.
///
/// Materialises the gate kernel as a proper sub-scope of the sweep's `parent`
/// — the SAME scope-walk that builds the body's per-iteration kernel
/// ([`ScopeKernel::bind_under`](crate::scope_kernel::ScopeKernel::bind_under)) — so the auto-externed outer consts are
/// WIRED IN from the parent's cascade and the iteration coordinates are SET
/// from `bindings`. The predicate therefore resolves every in-scope name
/// natively: the canonical-scope contract (one scope-walked kernel answers all
/// names) rather than a hand-declared-extern sub-context that can't see
/// inherited consts. Returns truthiness: `true` → keep sweeping (run this
/// iteration); `false` → the gate has gone false, halt the sweep.
pub fn eval_continue_if(
    gate_canonical: &Arc<ScopeKernel>,
    parent: &Arc<ScopeKernel>,
    bindings: &[(String, Value)],
) -> Result<bool, String> {
    let mut kernel = gate_canonical
        .bind_under(parent.kernel(), bindings)
        .map_err(|e| format!("continue_if: {e}"))?;
    // polydat's one truthiness rule: a gate with no answer (`None`) is
    // false, and halts the sweep.
    Ok(kernel.pull("__continue_if").is_truthy())
}

/// A declared stop condition resolved to its predicate text and its
/// SRD-83 Part 5 `effect` — the two-axis [`Outcome`] the shell adopts
/// when the predicate trips. Built from a `StopConditionSpec` at the
/// gather sites (executor / runner), so this module need not depend on
/// the workload model's spec shape.
/// SRD-83 follow-up — WHERE a tripped stop condition's effect lands
/// (its action scope), decoupled from WHERE it was detected. Resolved at
/// the gather sites from the spec's `at:` (default = the innermost, most
/// specific level of `per:`), and consumed at the trip site to pick the
/// cooperative stop handle. This is the runtime "sink level"; the
/// gather sites map the workload-model `ScopeLevel` onto it, so this
/// module stays free of the model's spec shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StopScope {
    /// Act on the declaring / phase scope (the historical default): halt
    /// just this phase's drain loop (the activity `stop_flag`).
    #[default]
    Phase,
    /// Halt the enclosing scenario sweep. (In C this reuses the workload
    /// `walk_stop` latch — a scenario-only handle is a later refinement.)
    Scenario,
    /// Halt the enclosing workload shell (its `walk_stop`), leaving the
    /// process/session running.
    Workload,
}

#[derive(Debug, Clone)]
pub struct StopConditionDecl {
    /// The polydat predicate over runtime-state wires.
    pub when: String,
    /// The Outcome the shell adopts when `when` trips.
    pub effect: Outcome,
    /// Reason class recorded when the condition trips. `None` →
    /// the default `stop_condition: {when}`. Synthesized guards
    /// set an explicit class (e.g. `error_rate_exceeded`) so trip
    /// reporting keeps its established vocabulary.
    pub reason: Option<String>,
    /// SRD-83 follow-up — the action scope the effect lands on. Detection
    /// stays at the gather scope; this is where the *action* is routed.
    /// Defaults to `Phase` (act in place = historical behaviour).
    pub target: StopScope,
    /// SRD-83 follow-up — `action: abort`. When set, the halt escalates to
    /// CANCELLING in-flight ops (arms the session cancel-ops countdown at
    /// the trip site), not just cooperatively draining them. `false` for
    /// the cooperative `stop`/`fail` actions.
    pub cancel_ops: bool,
}

impl StopConditionDecl {
    /// SRD-82 §"AggregateGuard retired as a default" — the visible
    /// synthesized guard an opted-in `error_rate_max` becomes. ONE
    /// canonical construction: the expression string exists here
    /// and nowhere else, and the caller logs it at synthesis so
    /// the operator sees the condition before it can trip.
    ///
    /// `error_rate` is a PROPORTION in \[0,1\] (terminal errors over
    /// ops), so a bound of 1.0 simply never fires — a Control-class
    /// phase that deliberately dwells at a saturating setting uses
    /// `error_rate_max: 1.0` to opt out with no special-casing. The
    /// 50-op floor keeps a single early error from aborting a phase
    /// before the rate is meaningful.
    pub fn error_rate_guard(max: f64) -> Self {
        Self {
            when: format!(
                "cycles_total >= 50 && \
                 to_f64(result_failure) > (to_f64(cycles_total) * {max})"
            ),
            effect: Outcome::failed(),
            reason: Some("error_rate_exceeded".to_string()),
            target: StopScope::Phase,
            cancel_ops: false,
        }
    }

    /// SRD-83 governance `timeout:` (GAP-12) — the visible synthesized
    /// guard a phase `timeout:` becomes. ONE canonical construction,
    /// mirroring [`Self::error_rate_guard`]: the expression string
    /// exists here and nowhere else, and the caller logs it at
    /// synthesis. Expiry is the protocol OUT-OF-RANGE disposition —
    /// Interrupted+Failed with reason class `timeout` — distinguishing
    /// "disqualified at this tier" from every other failure class. A
    /// clean time-boxed BUDGET is not this: that's a bounded cursor or
    /// a `stop_when … effect: stop`.
    pub fn timeout_guard(timeout_ms: u64) -> Self {
        Self {
            when: format!("elapsed_ms > {timeout_ms}"),
            effect: Outcome::failed(),
            reason: Some("timeout".to_string()),
            target: StopScope::Phase,
            cancel_ops: false,
        }
    }

    /// SRD-129 — true for a goal rule: one whose effect is
    /// `Completed + Succeeded` (`effect: complete`). When it holds the
    /// phase has reached its natural end, where every other effect
    /// cuts the phase short of it.
    pub fn is_goal(&self) -> bool {
        self.effect.disposition == crate::phase_outcome::Disposition::Completed
            && !self.effect.is_failure()
    }

    /// Map an SRD-83 `effect:` string to its [`Outcome`]. `"complete"`
    /// is the phase's goal (`Completed + Succeeded`, SRD-129); `"stop"`
    /// is a clean halt (`Interrupted + Succeeded`, keep the partial result);
    /// `"fail"` and `"abort"` are failure halts (`Interrupted + Failed`).
    /// `None` — and any unrecognized value — resolves to `default`, which the
    /// caller sets per shell level (phase trips default to `fail`, workload
    /// trips default to a graceful `stop`). `abort` differs from `fail` only
    /// in its aggression — same failing `Outcome`, but it also cancels
    /// in-flight ops (see [`action_cancels_ops`](Self::action_cancels_ops)); the split is carried
    /// separately so this stays a pure verb→outcome map. Action-string
    /// validation proper belongs to workload load (dryrun).
    pub fn effect_from_str(effect: Option<&str>, default: Outcome) -> Outcome {
        match effect {
            Some("complete") => Outcome::completed(),
            Some("stop") => Outcome::interrupted(),
            Some("fail") | Some("abort") => Outcome::failed(),
            _ => default,
        }
    }

    /// SRD-83 follow-up — does this `action:` verb escalate to cancelling
    /// in-flight ops? Only `abort` does; `stop`/`fail` (and the default)
    /// drain cooperatively. One canonical predicate so every gather site
    /// classifies the verb identically.
    pub fn action_cancels_ops(action: Option<&str>) -> bool {
        matches!(action, Some("abort"))
    }
}

/// SRD-129 — whether a phase that ran ended by its goal.
///
/// `declared` is the phase's stop rules and `latched` the outcome a
/// rule's trip latched on the activity (`Activity::stop_outcome`),
/// `None` when no rule ended the phase. A phase with no goal rule has
/// no goal. A goal phase met it when the latched outcome is a goal
/// rule's (`Completed + Succeeded`; no other rule latches that), and
/// missed it however else it ended.
pub fn goal_of(
    declared: &[StopConditionDecl],
    latched: Option<&Outcome>,
) -> Option<crate::phase_outcome::Goal> {
    use crate::phase_outcome::{Disposition, Goal};
    if !declared.iter().any(StopConditionDecl::is_goal) {
        return None;
    }
    match latched {
        Some(o) if o.disposition == Disposition::Completed && !o.is_failure() => Some(Goal::Met),
        _ => Some(Goal::NotMet),
    }
}

/// A shell's compiled stop conditions (SRD-83 steps 3–5): the default
/// `error_rate > error_rate_max` condition (when a max is set) plus each
/// phase-declared predicate, every one a scope-bound [`ScopedPredicate`].
/// Built once when the shell's kernel exists; evaluated per firing event
/// against a [`RuntimeState`] snapshot. This is the polydat-predicate
/// successor to the interim `AggregateGuard`.
pub struct StopConditionSet {
    conditions: Vec<StopCondition>,
}

struct StopCondition {
    expr: ScopedPredicate,
    /// SRD-83 Part 5 — the two-axis Outcome the shell adopts when this
    /// condition trips. `fail` → Interrupted+Failed; `stop` →
    /// Interrupted+Succeeded.
    effect: Outcome,
    /// The error/reason class recorded when this condition trips.
    reason: String,
    /// SRD-83 follow-up — the action scope the effect is routed to.
    target: StopScope,
    /// SRD-83 follow-up — `action: abort` escalates to cancelling in-flight
    /// ops at the trip site (not just cooperative drain).
    cancel_ops: bool,
}

impl StopConditionSet {
    /// Build the set for a shell whose kernel is `phase_kernel`: one
    /// uniform loop over the declared conditions — synthesized guards
    /// (e.g. [`StopConditionDecl::error_rate_guard`]) arrive in the
    /// SAME list as author-declared predicates, inserted at config
    /// assembly where they are logged (SRD-82 §"AggregateGuard
    /// retired as a default": no hidden conditions). A predicate that
    /// fails to compile is a hard error (surfaced at build time, not
    /// swallowed per "never ignore silently").
    pub fn build_for_phase(
        phase_kernel: &ScopeKernel,
        declared: &[StopConditionDecl],
        options: &polydat::dsl::CompileOptions,
    ) -> Result<Self, String> {
        let mut conditions = Vec::new();
        for (idx, decl) in declared.iter().enumerate() {
            let expr = compile_stop_condition(phase_kernel, idx, &decl.when, options)?;
            conditions.push(StopCondition {
                expr,
                effect: decl.effect.clone(), // Outcome no longer Copy (SRD-92 reason field)
                reason: decl
                    .reason
                    .clone()
                    .unwrap_or_else(|| format!("stop_condition: {}", decl.when)),
                target: decl.target,
                cancel_ops: decl.cancel_ops,
            });
        }
        Ok(Self { conditions })
    }

    /// The set of a shell that declares no conditions.
    pub fn empty() -> Self {
        Self {
            conditions: Vec::new(),
        }
    }

    /// The names the conditions read from outside themselves, each
    /// once: the runtime-state wires and the names of the scope the set
    /// was built under.
    pub fn reads(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for cond in &self.conditions {
            for name in cond.expr.reads() {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        names
    }

    /// True when no condition is installed (skip evaluation entirely).
    pub fn is_empty(&self) -> bool {
        self.conditions.is_empty()
    }

    /// Evaluate every condition against `state`; return the error class
    /// of the first that trips, or `None`. (First-match: any trip stops
    /// the shell, so the order only affects which reason is recorded.)
    pub fn evaluate(&mut self, state: &RuntimeState) -> Option<(Outcome, String, StopScope, bool)> {
        for cond in &mut self.conditions {
            if state.trips(&mut cond.expr) {
                return Some((
                    cond.effect.clone(),
                    cond.reason.clone(),
                    cond.target,
                    cond.cancel_ops,
                ));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The windowed-backstop shape: a stop predicate reading root
    /// `shared` wires (a daemon computes trailing-window state into the
    /// cells; the loader guards on them). The phase's scope carries the
    /// names its stop rules read (SRD-128 §1), as externs the binder
    /// attaches to the root's cells, and the predicate reads them
    /// through the phase LIVE. (Regression 2026-08-06: the predicate
    /// did not build, the error was logged and swallowed, and every
    /// adaptive run ran with no stop conditions armed.)
    #[test]
    fn stop_condition_reads_root_shared_wire() {
        // Root scope: f64 cells, as the incremental compaction sweep declares
        // (`shared recent_result_failures: f64 := 0.0`) — the cell's
        // own type matters, a u64 guess would corrupt the compare.
        let mut root = ScopeKernel::compile(
            "shared recent_result_failures: f64 := 0.0
             shared recent_result_total: f64 := 0.0
             rx := 1",
        )
        .expect("root kernel");
        // The phase scope as synthesis builds it for a phase whose stop
        // rules read the two cells and whose ops read neither.
        let phase = ScopeKernel::synthesize_under(
            &root,
            crate::scope_kernel::SourceMatter::source(
                "phase_test",
                "extern recent_result_failures: f64\nextern recent_result_total: f64\nx := 5\n",
                Default::default(),
            )
            .inherited(vec![
                "recent_result_failures".to_string(),
                "recent_result_total".to_string(),
            ]),
        )
        .expect("phase kernel");

        // Canonical-only predicates keep compiling.
        compile_stop_condition(&phase, 0, "result_failure >= 100", &Default::default())
            .expect("canonical-only predicate must compile");

        // The field predicate (5bd8b53's windowed backstop, verbatim
        // shape): canonical wires AND root shared cells in one text.
        let mut cond = compile_stop_condition(
            &phase, 0,
            "((result_failure >= 100) & (to_f64(result_failure) > (to_f64(cycles_total) * 0.025))) \
             | ((recent_result_failures >= 100.0) & (recent_result_failures > (recent_result_total + 1.0) * 0.025))",
            &Default::default())
            .expect("shared-wire predicate must compile");

        // LIVE-READ proof: cells at 0 → no trip...
        let state = RuntimeState {
            cycles_total: 1000,
            result_failure: 5,
            ..Default::default()
        };
        assert!(!state.trips(&mut cond), "cells at 0 must not trip");
        // ...a daemon-style write through the ROOT cell trips it
        // WITHOUT rebinding. A detached extern (default 0) would stay
        // false forever — the silent-disarm failure this test pins.
        root.set_input("recent_result_failures", polydat::ast::Value::F64(150.0))
            .expect("write the shared cell");
        assert!(
            state.trips(&mut cond),
            "predicate must read the LIVE shared cell (150 >= 100, ratio floor 0)"
        );
        // And back down: no latch.
        root.set_input("recent_result_failures", polydat::ast::Value::F64(0.0))
            .expect("write the shared cell");
        assert!(!state.trips(&mut cond), "cell reset must un-trip");

        // A misspelled name is neither a runtime wire nor a name of the
        // phase's scope: polydat refuses it, never a silently-0 extern.
        assert!(
            compile_stop_condition(
                &phase,
                0,
                "recent_result_failurez >= 1",
                &Default::default()
            )
            .is_err(),
            "unknown names must stay compile errors"
        );
    }

    #[test]
    fn failure_fraction_is_safe_at_zero_cycles() {
        assert_eq!(RuntimeState::default().result_failure_fraction(), 0.0);
        let s = RuntimeState {
            cycles_total: 100,
            result_failure: 10,
            ..Default::default()
        };
        assert_eq!(s.result_failure_fraction(), 0.1);
        let s = RuntimeState {
            cycles_total: 50,
            result_failure: 50,
            ..Default::default()
        };
        assert_eq!(s.result_failure_fraction(), 1.0);
    }

    #[test]
    fn error_rate_is_faithful_and_in_range_for_terminal_failures() {
        // `error_count` is the count of ops that TERMINALLY failed (≤
        // `op_count`), so the faithful `error_count / op_count` is in [0,1]
        // by construction — even a fully-failing phase reads exactly 1.0,
        // never above. The default `error_rate_max: 1.0` guard
        // (`op_count >= 50 && error_rate > 1.0`) therefore never trips, as
        // documented ("allow 100% — never trip") — without clamping.
        let all_fail = RuntimeState {
            cycles_total: 100,
            result_failure: 100,
            ..Default::default()
        };
        assert_eq!(all_fail.result_failure_fraction(), 1.0);
        let phase_kernel = ScopeKernel::compile("input cycle: u64\nx := 5").expect("phase kernel");
        let mut cond = compile_stop_condition(
            &phase_kernel,
            0,
            "cycles_total >= 50 && to_f64(result_failure) > (to_f64(cycles_total) * 1.0)",
            &Default::default(),
        )
        .expect("compile scoped stop condition");
        assert!(
            !all_fail.trips(&mut cond),
            "error_rate_max:1.0 must never trip"
        );
        // A 0.5 guard still trips at >50% terminal failures.
        let mut half = compile_stop_condition(
            &phase_kernel,
            0,
            "cycles_total >= 50 && to_f64(result_failure) > (to_f64(cycles_total) * 0.5)",
            &Default::default(),
        )
        .unwrap();
        assert!(
            RuntimeState {
                cycles_total: 100,
                result_failure: 60,
                ..Default::default()
            }
            .trips(&mut half)
        );
    }

    #[test]
    fn injects_referenced_wires_by_name_and_re_evaluates() {
        // A predicate that reads two runtime-state wires; the injector
        // must reach exactly those, by name. `volatile` forces a fresh
        // evaluation on each pull (as a stop-condition predicate does
        // per trigger).
        let src = "\
            extern cycles_total: u64 = 0\n\
            extern result_failure: u64 = 0\n\
            volatile sum := cycles_total + result_failure";
        let mut k = crate::interpreter_kernel(src).expect("compile predicate kernel");

        RuntimeState {
            cycles_total: 10,
            result_failure: 5,
            ..Default::default()
        }
        .inject_into(&mut k);
        assert_eq!(*k.pull_ref("sum"), Value::U64(15));

        RuntimeState {
            cycles_total: 40,
            result_failure: 2,
            ..Default::default()
        }
        .inject_into(&mut k);
        assert_eq!(*k.pull_ref("sum"), Value::U64(42));
    }

    #[test]
    fn compiles_and_trips_a_scoped_stop_condition() {
        // SRD-83 Part 2 re-pointed onto SRD-84 shape 2: the predicate is
        // a `ScopedPredicate` bound to the phase kernel, evaluated per trigger
        // against an injected runtime-state snapshot — never baked into
        // the phase matter.
        let phase_kernel = ScopeKernel::compile("input cycle: u64\nx := 5").expect("phase kernel");
        let mut cond = compile_stop_condition(
            &phase_kernel,
            0,
            "cycles_total > 50 && to_f64(result_failure) > (to_f64(cycles_total) * 0.1)",
            &Default::default(),
        )
        .expect("compile scoped stop condition");
        // op_count under threshold → does not trip (error_rate is 0.5
        // here, but the `&&` short of op_count > 50 fails).
        assert!(
            !RuntimeState {
                cycles_total: 40,
                result_failure: 20,
                ..Default::default()
            }
            .trips(&mut cond)
        );
        // op_count 100 (> 50) and error_rate 0.2 (> 0.1) → trips.
        assert!(
            RuntimeState {
                cycles_total: 100,
                result_failure: 20,
                ..Default::default()
            }
            .trips(&mut cond)
        );
        // op_count over but error_rate 0.01 under → does not trip.
        assert!(
            !RuntimeState {
                cycles_total: 100,
                result_failure: 1,
                ..Default::default()
            }
            .trips(&mut cond)
        );
    }

    #[test]
    fn stop_condition_set_installs_default_error_rate_and_declared_predicates() {
        let phase_kernel = ScopeKernel::compile("input cycle: u64\nx := 5").expect("phase kernel");
        // The synthesized error-rate guard (0.1) rides the SAME list
        // as the declared op-count predicate — one uniform path
        // (SRD-82: no hidden conditions).
        let mut set = StopConditionSet::build_for_phase(
            &phase_kernel,
            &[
                StopConditionDecl::error_rate_guard(0.1),
                StopConditionDecl {
                    when: "cycles_total > 1000".to_string(),
                    effect: Outcome::failed(),
                    reason: None,
                    target: StopScope::Phase,
                    cancel_ops: false,
                },
            ],
            &Default::default(),
        )
        .expect("build set");
        // The compiled set is independent of the parent kernel — drop it
        // and evaluation still works (each predicate is its own
        // sub-context). This is what lets the activity bind against a
        // throwaway root until the phase kernel is plumbed.
        drop(phase_kernel);
        assert!(!set.is_empty());
        // Below the 50-op floor: even 100% errors does not trip yet.
        assert!(
            set.evaluate(&RuntimeState {
                cycles_total: 10,
                result_failure: 10,
                ..Default::default()
            })
            .is_none()
        );
        // 5% errors, 100 ops → neither trips.
        assert!(
            set.evaluate(&RuntimeState {
                cycles_total: 100,
                result_failure: 5,
                ..Default::default()
            })
            .is_none()
        );
        // 20% errors → the default error-rate condition trips.
        assert_eq!(
            set.evaluate(&RuntimeState {
                cycles_total: 100,
                result_failure: 20,
                ..Default::default()
            }),
            Some((
                Outcome::failed(),
                "error_rate_exceeded".to_string(),
                StopScope::Phase,
                false
            ))
        );
        // Low errors but op_count over 1000 → the declared predicate trips.
        assert_eq!(
            set.evaluate(&RuntimeState {
                cycles_total: 2000,
                result_failure: 1,
                ..Default::default()
            }),
            Some((
                Outcome::failed(),
                "stop_condition: cycles_total > 1000".to_string(),
                StopScope::Phase,
                false
            ))
        );
    }

    /// SRD-129 — `effect: complete` is the phase's goal: the outcome is
    /// `Completed + Succeeded`, and the rule is a goal rule. No other
    /// effect is one.
    #[test]
    fn complete_is_the_goal_effect() {
        let decl = |effect: &str| StopConditionDecl {
            when: "cycles_total > 5".into(),
            effect: StopConditionDecl::effect_from_str(Some(effect), Outcome::failed()),
            reason: None,
            target: StopScope::Phase,
            cancel_ops: false,
        };
        assert_eq!(decl("complete").effect, Outcome::completed());
        assert!(decl("complete").is_goal());
        for other in ["stop", "fail", "abort"] {
            assert!(!decl(other).is_goal(), "`{other}` is not a goal");
        }
        assert!(!StopConditionDecl::timeout_guard(10).is_goal());
        assert!(!StopConditionDecl::error_rate_guard(0.5).is_goal());

        // A phase with no goal rule has no goal, however it ended.
        let plain = [decl("stop")];
        assert_eq!(goal_of(&plain, None), None);
        assert_eq!(goal_of(&plain, Some(&Outcome::interrupted())), None);
        // A goal phase met it only when its goal rule ended it.
        let goal_phase = [decl("stop"), decl("complete")];
        use crate::phase_outcome::Goal;
        assert_eq!(
            goal_of(&goal_phase, Some(&Outcome::completed())),
            Some(Goal::Met)
        );
        assert_eq!(goal_of(&goal_phase, None), Some(Goal::NotMet));
        assert_eq!(
            goal_of(&goal_phase, Some(&Outcome::interrupted())),
            Some(Goal::NotMet)
        );
        assert_eq!(
            goal_of(&goal_phase, Some(&Outcome::failed())),
            Some(Goal::NotMet)
        );
    }

    /// SRD-83 follow-up — `action: abort` classifies as a FAILED outcome
    /// (same validity as `fail`) but carries the `cancel_ops` escalation
    /// bit; `stop`/`fail`/default do not. The verb→outcome map and the
    /// cancel-ops classifier are the two halves the gather sites compose.
    #[test]
    fn abort_action_is_failed_and_cancels_ops() {
        // Verb → outcome: abort shares fail's failing outcome.
        assert_eq!(
            StopConditionDecl::effect_from_str(Some("abort"), Outcome::interrupted()),
            Outcome::failed()
        );
        assert_eq!(
            StopConditionDecl::effect_from_str(Some("fail"), Outcome::interrupted()),
            Outcome::failed()
        );
        // Cancel-ops classifier: only abort escalates.
        assert!(StopConditionDecl::action_cancels_ops(Some("abort")));
        assert!(!StopConditionDecl::action_cancels_ops(Some("fail")));
        assert!(!StopConditionDecl::action_cancels_ops(Some("stop")));
        assert!(!StopConditionDecl::action_cancels_ops(None));

        // A compiled abort decl surfaces cancel_ops=true through evaluate.
        let root = ScopeKernel::compile("input cycle: u64").expect("root kernel");
        let mut set = StopConditionSet::build_for_phase(
            &root,
            &[StopConditionDecl {
                when: "result_failure > 0".to_string(),
                effect: Outcome::failed(),
                reason: Some("terminal_failure".to_string()),
                target: StopScope::Workload,
                cancel_ops: true,
            }],
            &Default::default(),
        )
        .expect("build set");
        assert_eq!(
            set.evaluate(&RuntimeState {
                result_failure: 1,
                ..Default::default()
            }),
            Some((
                Outcome::failed(),
                "terminal_failure".to_string(),
                StopScope::Workload,
                true
            ))
        );
    }
}
