// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! What a designation is checked against and turned into: the
//! families a phase is known to emit, the query a designation reads,
//! and the columns plain phases put in the table of phases.

use super::*;

/// Families a phase is known to emit: declared phase/op `metrics:`
/// keys, the poll wrapper's `metric_name`, the SRD-91 outcome
/// instruments (with their stat suffixes), and the validation
/// observer's `recall_*` families for ANN ops with ground truth.
pub(super) fn known_families(phase: &WorkloadPhase) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in phase.metrics.keys() {
        out.push(name.clone());
    }
    for op in &phase.ops {
        for name in op.metrics.keys() {
            out.push(name.clone());
        }
        // Op-level poll wrappers: `poll` is a RESERVED op key, so the
        // parser routes it into `op.params` (the runtime reads it from
        // there too — see scope.rs template_poll_until). Its
        // `metric_name` is a duration family the wrapper emits.
        for source in [&op.params, &op.op] {
            if let Some(m) = source
                .get("poll")
                .and_then(|v| v.as_object())
                .and_then(|p| p.get("metric_name"))
                .and_then(|v| v.as_str())
            {
                out.push(m.to_string());
            }
        }
    }
    if let Some(poll) = &phase.poll
        && let Some(m) = &poll.metric_name
    {
        out.push(m.clone());
    }
    const INSTRUMENTS: &[&str] = &[
        "result_success",
        "result_failure",
        "result_total",
        "attempt_total",
        "attempt_success",
        "attempt_failure",
        "result_bytes",
        "result_elements",
        "cycles_total",
        "cycles_servicetime",
    ];
    const SUFFIXES: &[&str] = &[
        "", "_p50", "_p75", "_p90", "_p95", "_p99", "_p999", "_mean", "_min", "_max", "_stddev",
        "_rate", "_count",
    ];
    for i in INSTRUMENTS {
        for sfx in SUFFIXES {
            out.push(format!("{i}{sfx}"));
        }
    }
    out
}

pub(super) fn family_known(phase: &WorkloadPhase, family: &str) -> bool {
    family.starts_with("recall_")
        || KeyMetric::is_host_family(family)
        || known_families(phase).iter().any(|f| f == family)
}

/// Human form of a designation's aggregate — the legend spelling
/// (`avg(load_weight)`, `rate(result_success)`, `span()`).
/// One synthesized column, as a `column` block (SRD-116 §2): its
/// expression, and its definition as the note under its heading, so
/// that the rendered table explains its own values.
pub(super) fn column_block(name: &str, query: &str, note: &str) -> String {
    format!("  column {name}:\n    query: {query}\n    note: {note}\n")
}

pub(super) fn agg_desc(km: &KeyMetric) -> String {
    if km.agg == KeyAgg::Span {
        return "span()".to_string();
    }
    let mut measure = km.family.clone();
    if !km.matchers.is_empty() {
        measure.push_str(&format!("{{{}}}", km.matchers));
    }
    if let Some(mode) = &km.samples {
        measure.push_str(&format!(", {mode}"));
    }
    format!("{}({measure})", format!("{:?}", km.agg).to_lowercase())
}

/// Human rendering of a comprehension — the `var in source` form an
/// operator wrote, reconstructed from the AST for figure explainers.
pub(super) fn describe_comprehension(
    c: &polydat::iteration::comprehension::Comprehension,
) -> String {
    use polydat::iteration::comprehension::Comprehension as C;
    match c {
        C::Clause { name, source } => format!("{name} in {}", describe_source(source)),
        C::Cartesian { children } => children
            .iter()
            .map(describe_comprehension)
            .collect::<Vec<_>>()
            .join(", "),
        C::Zip { children, .. } => format!(
            "zip({})",
            children
                .iter()
                .map(describe_comprehension)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        C::Union { children } => children
            .iter()
            .map(describe_comprehension)
            .collect::<Vec<_>>()
            .join(" | "),
        C::Filter { child, predicate } => {
            format!("{} if {predicate}", describe_comprehension(child))
        }
        C::Order {
            child,
            strategy,
            truncation,
            seed,
        } => {
            let mut text = format!("{} ordered {strategy:?}", describe_comprehension(child));
            if let Some(n) = truncation {
                text.push_str(&format!(" take {n}"));
            }
            if let Some(s) = seed {
                text.push_str(&format!(" seed {s}"));
            }
            text
        }
    }
}

pub(super) fn describe_source(s: &polydat::iteration::comprehension::Source) -> String {
    use polydat::iteration::comprehension::Source;
    use polydat::iteration::comprehension::source::LiteralValue;
    match s {
        Source::Literal { values } => values
            .iter()
            .map(|v| match v {
                LiteralValue::Int(i) => i.to_string(),
                LiteralValue::UInt(u) => u.to_string(),
                LiteralValue::Float(f) => f.to_string(),
                LiteralValue::String(st) => st.clone(),
                LiteralValue::Bool(b) => b.to_string(),
                LiteralValue::Json(j) => j.to_string(),
            })
            .collect::<Vec<_>>()
            .join(","),
        Source::IntRange { lo, hi, step } if *step == 1 => format!("{lo}..{hi}"),
        Source::IntRange { lo, hi, step } => format!("{lo}..{hi} step {step}"),
        Source::Generator { expr, .. } => expr.clone(),
        Source::WorkloadParamList { name, .. } => format!("{{{name}}}"),
        Source::ContinuousInterval { .. } => "<continuous interval>".to_string(),
        Source::Distribution { distribution, .. } => format!("{distribution:?}(…)"),
    }
}

/// The selector of one designation over the phases `phase_matcher`
/// picks (`phase="load"`, `phase=~"load|settle"`): the phases, the
/// designation's own matchers, and for a family of the session
/// sampler the mode its samples are counted by (SRD-118 §5.1).
pub(super) fn selector(metric: &KeyMetric, phase_matcher: &str) -> String {
    let mut parts = vec![phase_matcher.to_string()];
    if !metric.matchers.is_empty() {
        parts.push(metric.matchers.clone());
    }
    if let Some(mode) = metric.sample_mode() {
        parts.push(format!("phase_samples=\"{mode}\""));
    }
    format!("{{{}}}", parts.join(","))
}

/// The matcher that picks one phase.
pub(super) fn one_phase(phase: &str) -> String {
    format!("phase=\"{phase}\"")
}

/// The matcher that picks any of `phases`.
pub(super) fn any_phase(phases: &[&str]) -> String {
    format!(
        "phase=~\"{}\"",
        phases
            .iter()
            .map(|s| regex_escape(s))
            .collect::<Vec<_>>()
            .join("|")
    )
}

/// The metricsql expression for one designation, over the phases
/// `phase_matcher` picks and grouped by `by_labels`. This is the ONE
/// place the aggregate vocabulary maps to query text — every mapping
/// explicit, none implied (SRD-109 §Well-formedness).
pub(super) fn query_for(metric: &KeyMetric, phase_matcher: &str, by_labels: &str) -> String {
    use KeyAgg::*;
    // A host measure is a gauge stored with the least, the greatest
    // and the mean of its window's readings beside the last (SRD-42):
    // the session's once per long window, a phase's own once for the
    // phase. The least of a phase is the least of those, and likewise
    // the greatest and the mean; the last value alone would miss a
    // peak between two stored samples.
    let windowed = match metric.agg {
        Min => "_min",
        Max => "_max",
        Avg => "_mean",
        _ => "",
    };
    let f = &if KeyMetric::is_host_family(&metric.family) {
        format!("{}{windowed}", metric.family)
    } else {
        metric.family.clone()
    };
    let sel = selector(metric, phase_matcher);
    // Time-derived designations ride the `_interval_ns` / `_rate`
    // virtual stats (per-sample active-window bookkeeping) rather
    // than first/last timestamp arithmetic: a phase shorter than
    // the durable write cadence leaves ONE sample behind, where
    // `tlast - tfirst` degenerates to zero but the sample's own
    // interval is exact.
    let span =
        format!("max(sum_over_time(result_success_interval_ns{sel}[{WINDOW}])) by ({by_labels})");
    match metric.agg {
        Min => format!("min(min_over_time({f}{sel}[{WINDOW}])) by ({by_labels})"),
        Max => format!("max(max_over_time({f}{sel}[{WINDOW}])) by ({by_labels})"),
        Avg => format!("avg(avg_over_time({f}{sel}[{WINDOW}])) by ({by_labels})"),
        Last => format!("max(last_over_time({f}{sel}[{WINDOW}])) by ({by_labels})"),
        First => format!("min(first_over_time({f}{sel}[{WINDOW}])) by ({by_labels})"),
        Median => format!("avg(median_over_time({f}{sel}[{WINDOW}])) by ({by_labels})"),
        Stddev => format!("avg(stddev_over_time({f}{sel}[{WINDOW}])) by ({by_labels})"),
        Sum => format!("sum(sum_over_time({f}{sel}[{WINDOW}])) by ({by_labels})"),
        Count => format!("sum(count_over_time({f}{sel}[{WINDOW}])) by ({by_labels})"),
        Span => span,
        Rate => format!("avg(avg_over_time({f}_rate{sel}[{WINDOW}])) by ({by_labels})"),
        Delta => format!(
            "max(last_over_time({f}{sel}[{WINDOW}])) by ({by_labels}) - \
             min(first_over_time({f}{sel}[{WINDOW}])) by ({by_labels})"
        ),
    }
}

/// True when two designations measure the same thing the same way,
/// whatever their columns are called.
pub(super) fn same_measure(a: &KeyMetric, b: &KeyMetric) -> bool {
    a.agg == b.agg && a.family == b.family && a.matchers == b.matchers && a.samples == b.samples
}

/// One column of the spine that a phase designated: the designation
/// and the phases that made it.
pub(super) struct SpineColumn<'a> {
    pub(super) name: String,
    pub(super) metric: &'a KeyMetric,
    pub(super) phases: Vec<&'a str>,
}

/// The spine's designated columns, in the order the phases are given
/// and each phase's designations are written. Phases that designate
/// the same measure under the same column name share the column; a
/// name already taken by another measure, or by the contract, is
/// given its phase's name in front.
pub(super) fn spine_columns<'a>(
    workload: &'a Workload,
    spine_phases: &[&'a String],
) -> Vec<SpineColumn<'a>> {
    let contract: Vec<String> = spine_contract().into_iter().map(|km| km.column).collect();
    let mut columns: Vec<SpineColumn<'a>> = Vec::new();
    for phase_name in spine_phases {
        let Some(phase) = workload.phases.get(phase_name.as_str()) else {
            continue;
        };
        for km in &phase.key_metrics {
            if let Some(shared) = columns
                .iter_mut()
                .find(|c| c.name == km.column && same_measure(c.metric, km))
            {
                shared.phases.push(phase_name.as_str());
                continue;
            }
            let taken =
                contract.contains(&km.column) || columns.iter().any(|c| c.name == km.column);
            columns.push(SpineColumn {
                name: if taken {
                    format!("{phase_name}_{}", km.column)
                } else {
                    km.column.clone()
                },
                metric: km,
                phases: vec![phase_name.as_str()],
            });
        }
    }
    columns
}
