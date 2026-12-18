// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! What a phase's supervisor evaluates while the phase runs (SRD-128):
//! the samples it appends to polydat streams, and the stop rules that
//! read them.
//!
//! A [`PhaseWatch`] holds the supervisor's own fork of the phase's
//! scope. The stop rules and the samplers are modules built under that
//! fork, so each reads the phase's scope by polydat's one rule for a
//! module under a scope (subcontext_construction.md §2.5): a `shared`
//! cell and a stream's kept list live, a const by value, a computed
//! binding through its cell. A computed binding's cell holds what the
//! scope last computed, and nothing else evaluates the supervisor's
//! fork, so the watch pulls the bindings its modules read before every
//! evaluation.
//!
//! A sampler appends through its own kernel. polydat resolves the
//! append to the nearest scope that declares the stream
//! (carried_folds.md §3.11.1) and publishes it at the kernel's commit,
//! so the stream may be the phase's own or any enclosing scope's.

use std::time::Duration;

use polydat::ast::{PortType, Value};
use polydat::dsl::stub::ExprStub;

use crate::phase_outcome::Outcome;
use crate::scope_kernel::{ScopeKernel, SourceMatter};
use crate::stop_conditions::{
    RuntimeState, StopConditionDecl, StopConditionSet, StopScope, extern_matter,
};

/// A sample a phase takes (SRD-128 §4), resolved from a workload's
/// `samples:` entry: its `every` parsed, its placeholders filled.
#[derive(Debug, Clone, PartialEq)]
pub struct SampleDecl {
    /// The stream the sample is appended to.
    pub into: String,
    /// What is appended.
    pub value: SampleExpr,
    /// The step between samples.
    pub every: Duration,
}

/// The value of a [`SampleDecl`].
#[derive(Debug, Clone, PartialEq)]
pub enum SampleExpr {
    /// One expression, for a stream of one value.
    One(String),
    /// One expression per member, for a stream of records.
    Members(Vec<(String, String)>),
}

/// One sampler: the module that computes a sample's value and appends
/// it.
struct Sampler {
    into: String,
    kernel: ScopeKernel,
    /// Each member of the stream with the output that computes it; one
    /// member named `""` for a stream of one value.
    outputs: Vec<(String, String)>,
    every: Duration,
    /// The phase's elapsed time at which the next sample is due.
    due: Duration,
    taken: u64,
    skipped: u64,
}

/// A sample that was not appended, for the supervisor to report.
#[derive(Debug, Clone, PartialEq)]
pub struct SkippedSample {
    /// The stream the sample was for.
    pub into: String,
    /// Why nothing was appended.
    pub why: String,
    /// Whether this is the first sample skipped for the stream, which
    /// is the one the supervisor warns about.
    pub first: bool,
}

/// How many samples one `samples:` entry took and skipped.
#[derive(Debug, Clone, PartialEq)]
pub struct SampleTally {
    /// The stream.
    pub into: String,
    /// Samples appended.
    pub taken: u64,
    /// Samples with no value to append.
    pub skipped: u64,
}

/// A phase's samplers and stop rules, and the scope they read.
pub struct PhaseWatch {
    /// The supervisor's fork of the phase's scope. `None` for a watch
    /// with nothing to evaluate.
    scope: Option<ScopeKernel>,
    conditions: StopConditionSet,
    samplers: Vec<Sampler>,
    /// The phase's computed bindings the modules read, which the watch
    /// pulls before each evaluation.
    refresh: Vec<String>,
}

impl PhaseWatch {
    /// A watch with no stop rule and no sample.
    pub fn idle() -> Self {
        Self {
            scope: None,
            conditions: StopConditionSet::empty(),
            samplers: Vec::new(),
            refresh: Vec::new(),
        }
    }

    /// Build the watch of a phase whose scope is `phase_kernel`. Every
    /// stop rule and every sample is built here, so one that cannot be
    /// built is an error before the phase runs an op (SRD-128 §3):
    /// a predicate or a value polydat refuses, an `into` that names no
    /// stream the phase can append to, and a value whose type is not
    /// the stream's.
    pub fn build(
        phase_kernel: &ScopeKernel,
        stop_when: &[StopConditionDecl],
        samples: &[SampleDecl],
        options: &polydat::dsl::CompileOptions,
    ) -> Result<Self, String> {
        if stop_when.is_empty() && samples.is_empty() {
            return Ok(Self::idle());
        }
        let scope = phase_kernel.fork();
        let conditions = StopConditionSet::build_for_phase(&scope, stop_when, options)?;
        let mut samplers = Vec::with_capacity(samples.len());
        for (idx, decl) in samples.iter().enumerate() {
            samplers.push(Sampler::build(&scope, idx, decl, options)?);
        }
        let mut refresh: Vec<String> = Vec::new();
        let reads = conditions.reads().into_iter().chain(
            samplers
                .iter()
                .flat_map(|s| s.kernel.program().input_names()),
        );
        for name in reads {
            let computed = scope.kernel().output_type(&name).is_some()
                && scope.program().find_input(&name).is_none();
            if computed && !refresh.contains(&name) {
                refresh.push(name);
            }
        }
        Ok(Self {
            scope: Some(scope),
            conditions,
            samplers,
            refresh,
        })
    }

    /// Whether the watch has neither a stop rule nor a sample.
    pub fn is_idle(&self) -> bool {
        self.conditions.is_empty() && self.samplers.is_empty()
    }

    /// Whether the watch has a stop rule.
    pub fn has_conditions(&self) -> bool {
        !self.conditions.is_empty()
    }

    /// Whether the watch takes a sample.
    pub fn has_samples(&self) -> bool {
        !self.samplers.is_empty()
    }

    /// Make the phase's computed bindings the modules read current.
    fn refresh(&mut self) {
        if let Some(scope) = self.scope.as_mut() {
            for name in &self.refresh {
                scope.pull(name);
            }
        }
    }

    /// Append every sample that is due at `elapsed`, the time since the
    /// phase started. A sampler that has fallen behind takes one sample
    /// and waits a whole step, so a stalled supervisor appends no run
    /// of samples of one instant. Returns the samples that had no value
    /// to append.
    pub fn take_due_samples(
        &mut self,
        state: &RuntimeState,
        elapsed: Duration,
    ) -> Vec<SkippedSample> {
        if !self.samplers.iter().any(|s| elapsed >= s.due) {
            return Vec::new();
        }
        self.refresh();
        let mut skipped = Vec::new();
        for sampler in &mut self.samplers {
            if elapsed < sampler.due {
                continue;
            }
            sampler.due = elapsed + sampler.every;
            match sampler.take(state) {
                Ok(()) => sampler.taken += 1,
                Err(why) => {
                    sampler.skipped += 1;
                    skipped.push(SkippedSample {
                        into: sampler.into.clone(),
                        why,
                        first: sampler.skipped == 1,
                    });
                }
            }
        }
        skipped
    }

    /// Evaluate the stop rules against `state`; the first that trips,
    /// with its effect, reason, target scope and whether it cancels
    /// in-flight ops.
    pub fn evaluate(&mut self, state: &RuntimeState) -> Option<(Outcome, String, StopScope, bool)> {
        if self.conditions.is_empty() {
            return None;
        }
        self.refresh();
        self.conditions.evaluate(state)
    }

    /// What each sampler took and skipped.
    pub fn tallies(&self) -> Vec<SampleTally> {
        self.samplers
            .iter()
            .map(|s| SampleTally {
                into: s.into.clone(),
                taken: s.taken,
                skipped: s.skipped,
            })
            .collect()
    }
}

impl Sampler {
    fn build(
        scope: &ScopeKernel,
        idx: usize,
        decl: &SampleDecl,
        options: &polydat::dsl::CompileOptions,
    ) -> Result<Self, String> {
        let what = format!("sample {idx} into `{}`", decl.into);
        if decl.every.is_zero() {
            return Err(format!("{what}: `every` is zero"));
        }
        let exprs: Vec<(String, String, &str)> = match &decl.value {
            SampleExpr::One(expr) => {
                vec![(String::new(), format!("__sample_{idx}"), expr.as_str())]
            }
            SampleExpr::Members(members) => members
                .iter()
                .map(|(member, expr)| {
                    (
                        member.clone(),
                        format!("__sample_{idx}_{member}"),
                        expr.as_str(),
                    )
                })
                .collect(),
        };
        let mut matter = extern_matter();
        for (_, output, expr) in &exprs {
            matter.bind(
                ExprStub::parse(output, expr)
                    .map_err(|e| format!("{what}: value `{expr}`: {e}"))?
                    .volatile(),
            );
        }
        let kernel = ScopeKernel::build_under(
            scope.kernel(),
            SourceMatter::statements(
                format!("__sample_{idx}"),
                matter.into_statements(),
                options.clone(),
            )
            .reads_only(),
        )
        .map_err(|e| format!("{what}: {e}"))?;

        let streams = kernel.kernel().streams();
        let Some(stream) = streams.iter().find(|s| s.name == decl.into) else {
            let known: Vec<&str> = streams.iter().map(|s| s.name.as_str()).collect();
            return Err(format!(
                "{what}: `{}` is no stream the phase can append to; a sample goes into a \
                 stream a scope around the phase declares \
                 (`shared {}: stream(f64, keep: 100) := []`), and the streams here are [{}]",
                decl.into,
                decl.into,
                known.join(", ")
            ));
        };
        if stream.product {
            return Err(format!(
                "{what}: `{}` is the product stream of a fold, which its fold writes; \
                 sample into the stream the fold reads",
                decl.into
            ));
        }
        let single = stream.members.len() == 1 && stream.members[0].0.is_empty();
        match (&decl.value, single) {
            (SampleExpr::One(_), false) => {
                return Err(format!(
                    "{what}: the stream is of records with members [{}], so `value` is a \
                     map of member to expression",
                    member_names(&stream.members)
                ));
            }
            (SampleExpr::Members(_), true) => {
                return Err(format!(
                    "{what}: the stream is of one value, so `value` is one expression"
                ));
            }
            _ => {}
        }
        for (member, _) in &stream.members {
            if !exprs.iter().any(|(m, _, _)| m == member) {
                return Err(format!(
                    "{what}: `value` gives no member `{member}`; the stream's members are [{}]",
                    member_names(&stream.members)
                ));
            }
        }
        let mut outputs = Vec::with_capacity(exprs.len());
        for (member, output, expr) in &exprs {
            let Some((_, wanted)) = stream.members.iter().find(|(m, _)| m == member) else {
                return Err(format!(
                    "{what}: the stream has no member `{member}`; its members are [{}]",
                    member_names(&stream.members)
                ));
            };
            let given: Option<PortType> = kernel.kernel().output_type(output);
            if given != Some(*wanted) {
                return Err(format!(
                    "{what}: the stream's {} of type {}, and `{expr}` is {}; convert the \
                     value in the expression",
                    if member.is_empty() {
                        "elements are".to_string()
                    } else {
                        format!("member `{member}` is")
                    },
                    wanted.to_keyword(),
                    given.map_or("of no type".to_string(), |t| t.to_keyword().to_string()),
                ));
            }
            outputs.push((member.clone(), output.clone()));
        }
        Ok(Self {
            into: decl.into.clone(),
            kernel,
            outputs,
            every: decl.every,
            due: decl.every,
            taken: 0,
            skipped: 0,
        })
    }

    /// Compute the sample and append it. `Err` says why nothing was
    /// appended: a value with no answer, a number that is not finite,
    /// or an append polydat refused.
    fn take(&mut self, state: &RuntimeState) -> Result<(), String> {
        state.inject_into(self.kernel.kernel_mut());
        let mut columns: Vec<(&str, Value)> = Vec::with_capacity(self.outputs.len());
        for (member, output) in &self.outputs {
            let value = self.kernel.pull(output);
            let of = if member.is_empty() {
                "the value".to_string()
            } else {
                format!("member `{member}`")
            };
            match &value {
                Value::None => return Err(format!("{of} has no answer")),
                Value::F64(f) if !f.is_finite() => return Err(format!("{of} is {f}")),
                _ => {}
            }
            columns.push((member.as_str(), value));
        }
        let kernel = self.kernel.kernel_mut();
        if columns.len() == 1 && columns[0].0.is_empty() {
            let (_, value) = columns.remove(0);
            kernel.append(&self.into, value)
        } else {
            kernel.append_columns(&self.into, &columns)
        }
        .map_err(|e| e.to_string())?;
        kernel.commit_write_throughs().map_err(|e| e.to_string())
    }
}

/// Refuse a stream the phase declares that nothing can feed (SRD-128
/// §6): an `extern` stream is an input of the kernel that declares it,
/// which only that kernel's host appends to. A phase's kernels are its
/// fibers', made per run, and nmbrs appends to no stream a fiber owns.
pub fn refuse_unfed_streams(phase_kernel: &ScopeKernel) -> Result<(), String> {
    match phase_kernel
        .kernel()
        .streams()
        .into_iter()
        .find(|s| !s.shared && !s.product)
    {
        None => Ok(()),
        Some(stream) => Err(format!(
            "stream `{name}` is declared `extern`, an input of the phase's own kernels, \
             and nothing appends to a stream a fiber owns; declare it \
             `shared {name}: stream(…) := []` in the phase's bindings or an enclosing \
             scope's, and append to it with the phase's `samples:`",
            name = stream.name
        )),
    }
}

fn member_names(members: &[(String, PortType)]) -> String {
    members
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Fill each `{name}` in `text` the phase's scope answers, nearest
/// scope first: `scope`, the phase's own, then `outer`, the names
/// around it (SRD-128 §2). A string's value is written as its text, so
/// an author quotes it (`"{table}"`), as in every other phase field. A
/// brace that holds anything but one name, and a name neither answers,
/// is left as written for polydat to read or refuse.
pub fn fill_placeholders(
    text: &str,
    scope: Option<&ScopeKernel>,
    outer: &dyn Fn(&str) -> Option<String>,
) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let name_len = after
            .char_indices()
            .find(|(_, c)| !(c.is_ascii_alphanumeric() || *c == '_'))
            .map_or(after.len(), |(i, _)| i);
        let name = &after[..name_len];
        let closed = after[name_len..].starts_with('}');
        let is_name = name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
        let value = if closed && is_name {
            scope
                .and_then(|s| s.pull_value(name))
                .filter(|v| !matches!(v, Value::None))
                .map(|v| v.to_display_string())
                .or_else(|| outer(name))
        } else {
            None
        };
        match value {
            Some(value) => {
                out.push_str(&value);
                rest = &after[name_len + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
#[path = "phase_watch_tests.rs"]
mod tests;
