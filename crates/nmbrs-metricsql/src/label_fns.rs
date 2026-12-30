// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The label-manipulation functions the evaluator runs (SRD-49 §1.2).
//!
//! | Function | What it does to every series of `q` |
//! |---|---|
//! | `label_set(q, "label", "value", …)` | sets each `label` to `value` |
//! | `label_del(q, "label", …)` | removes each `label` |
//! | `label_keep(q, "label", …)` | removes every label not listed |
//! | `label_copy(q, "src", "dst", …)` | sets `dst` to the value of `src` |
//! | `label_move(q, "src", "dst", …)` | the same, and removes `src` |
//! | `label_value(q, "label")` | makes the label's number the value |
//!
//! These are what a report needs to read a label as a figure and to
//! tell two sources of one figure apart. `label_value` over `topk`
//! is "the step at which throughput peaked":
//!
//! ```text
//! max(label_value(topk(1, qps) by (state), "in_flight")) by (state)
//! ```
//!
//! and `label_set` gives a measured value the label that a reference
//! value beside it already carries:
//!
//! ```text
//! label_set(max(load_seconds), "source", "measured") or published_load_seconds
//! ```
//!
//! `alias(q, "name")` runs too: the parser writes it as
//! `label_set(q, "__name__", "name")`.
//!
//! The functions that rewrite a label's text by a pattern
//! (`label_replace`, `label_join`, `label_transform`, `label_map`,
//! and the rest of the upstream list) are not here: they parse, and
//! the evaluator says they are not yet implemented.
//! `grammar::LABEL_FUNCTIONS_EVALUATED` is the list tooling reads,
//! and a test there holds it to this dispatch.

use crate::ast::{Expr, FuncExpr};
use crate::eval::{EvalContext, EvalError, Series, evaluate, label_sets_equal};

/// One evaluated label function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LabelFn {
    Set,
    Del,
    Keep,
    Copy,
    Move,
    Value,
}

impl LabelFn {
    /// The function a name calls, or `None` for any other name.
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "label_set" => Some(Self::Set),
            "label_del" => Some(Self::Del),
            "label_keep" => Some(Self::Keep),
            "label_copy" => Some(Self::Copy),
            "label_move" => Some(Self::Move),
            "label_value" => Some(Self::Value),
            _ => None,
        }
    }
}

/// Evaluate `f`, a call of the label function `op`.
///
/// The first argument is the query; every argument after it is a
/// string literal. A rewrite that leaves two series with one label
/// set is an error: the result would hold two values for one series,
/// and which of them a reader got would be an accident.
pub(crate) fn evaluate_label_fn(
    ctx: &EvalContext<'_>,
    f: &FuncExpr,
    op: LabelFn,
) -> Result<Vec<Series>, EvalError> {
    let name = f.name.to_ascii_lowercase();
    let Some((query, rest)) = f.args.split_first() else {
        return Err(EvalError::BadValue(format!(
            "{name}() takes a query, then label names"
        )));
    };
    let words = string_args(&name, rest)?;
    match op {
        LabelFn::Value if words.len() != 1 => {
            return Err(EvalError::BadValue(format!(
                "{name}(q, \"label\") takes one label, got {}",
                words.len()
            )));
        }
        LabelFn::Set | LabelFn::Copy | LabelFn::Move
            if words.is_empty() || !words.len().is_multiple_of(2) =>
        {
            return Err(EvalError::BadValue(format!(
                "{name}() takes its labels in pairs after the query, got {} argument(s)",
                words.len()
            )));
        }
        LabelFn::Del | LabelFn::Keep if words.is_empty() => {
            return Err(EvalError::BadValue(format!(
                "{name}() takes at least one label after the query"
            )));
        }
        _ => {}
    }

    let mut series = evaluate(ctx, query)?;
    if op == LabelFn::Value {
        let label = words[0];
        series.retain_mut(|s| match numeric_label(s, label) {
            Some(number) => {
                for sample in &mut s.samples {
                    sample.value = number;
                }
                true
            }
            // Upstream: no data for a label that is not a number.
            None => false,
        });
        return Ok(series);
    }

    for s in &mut series {
        match op {
            LabelFn::Set => {
                for pair in words.chunks(2) {
                    set_label(s, pair[0], pair[1]);
                }
            }
            LabelFn::Del => s.labels.retain(|(k, _)| !words.contains(&k.as_str())),
            LabelFn::Keep => s.labels.retain(|(k, _)| words.contains(&k.as_str())),
            LabelFn::Copy | LabelFn::Move => {
                for pair in words.chunks(2) {
                    // A source that is absent or empty leaves the
                    // destination as it was.
                    let Some(value) = label_of(s, pair[0]).filter(|v| !v.is_empty()) else {
                        continue;
                    };
                    let value = value.to_string();
                    if op == LabelFn::Move {
                        s.labels.retain(|(k, _)| k != pair[0]);
                    }
                    set_label(s, pair[1], &value);
                }
            }
            LabelFn::Value => unreachable!("handled above"),
        }
        s.labels.sort_by(|a, b| a.0.cmp(&b.0));
    }
    refuse_duplicates(&name, &series)?;
    Ok(series)
}

/// The string literals in `args`, or an error naming the first
/// argument that is not one.
fn string_args<'a>(name: &str, args: &'a [Expr]) -> Result<Vec<&'a str>, EvalError> {
    args.iter()
        .enumerate()
        .map(|(i, arg)| match arg {
            Expr::String(s) => Ok(s.value.as_str()),
            _ => Err(EvalError::BadValue(format!(
                "{name}(): argument {} is a quoted string, as every argument after the query is",
                i + 2
            ))),
        })
        .collect()
}

fn label_of<'a>(series: &'a Series, label: &str) -> Option<&'a str> {
    series
        .labels
        .iter()
        .find(|(k, _)| k == label)
        .map(|(_, v)| v.as_str())
}

/// The label's value as a finite number.
fn numeric_label(series: &Series, label: &str) -> Option<f64> {
    label_of(series, label)?
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())
}

/// Set `label` to `value`. An empty value is no label, as it is
/// everywhere in the data model.
fn set_label(series: &mut Series, label: &str, value: &str) {
    series.labels.retain(|(k, _)| k != label);
    if !value.is_empty() {
        series.labels.push((label.to_string(), value.to_string()));
    }
}

fn refuse_duplicates(name: &str, series: &[Series]) -> Result<(), EvalError> {
    for (i, s) in series.iter().enumerate() {
        if series[..i]
            .iter()
            .any(|earlier| label_sets_equal(&earlier.labels, &s.labels))
        {
            let labels: Vec<String> = s
                .labels
                .iter()
                .map(|(k, v)| format!("{k}=\"{v}\""))
                .collect();
            return Err(EvalError::BadValue(format!(
                "{name}() leaves two series with the same labels {{{}}}; aggregate them first, \
                 or keep a label that tells them apart",
                labels.join(", ")
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::eval::{
        DataSourceError, EvalContext, EvalError, Matcher, MatcherOp, MetricAccess, Sample, Series,
        Vector, evaluate,
    };
    use crate::parse;

    /// Steps of a ladder: one series per state and requests in
    /// flight, valued with its throughput.
    struct Steps;

    impl MetricAccess for Steps {
        fn select_range(
            &self,
            matchers: &[Matcher],
            _start: i64,
            _end: i64,
        ) -> Result<Vector, DataSourceError> {
            let rows: &[(&str, &str, f64)] = &[
                ("live", "1", 40.0),
                ("live", "16", 700.0),
                ("live", "256", 1100.0),
                ("compacted", "1", 90.0),
                ("compacted", "64", 2500.0),
                ("compacted", "256", 2400.0),
                ("unknown", "many", 5.0),
            ];
            let series = rows
                .iter()
                .map(|(state, in_flight, qps)| Series {
                    labels: vec![
                        ("__name__".to_string(), "qps".to_string()),
                        ("in_flight".to_string(), in_flight.to_string()),
                        ("state".to_string(), state.to_string()),
                    ],
                    samples: vec![Sample {
                        timestamp_ms: 100,
                        value: *qps,
                    }],
                })
                .filter(|s| {
                    matchers.iter().all(|m| {
                        let have = s
                            .labels
                            .iter()
                            .find(|(k, _)| k == &m.label)
                            .map(|(_, v)| v.as_str())
                            .unwrap_or("");
                        match m.op {
                            MatcherOp::Eq => have == m.value,
                            MatcherOp::Ne => have != m.value,
                            _ => true,
                        }
                    })
                })
                .collect();
            Ok(Vector::new(series))
        }
    }

    fn eval(query: &str) -> Result<Vec<Series>, EvalError> {
        let ctx = EvalContext {
            data: &Steps,
            start_ms: 100,
            end_ms: 100,
            step_ms: 1,
            lookback_ms: None,
            query_start_ms: None,
            query_end_ms: None,
        };
        evaluate(&ctx, &parse(query).expect("parse"))
    }

    /// `(state, value)` of each series, by state.
    fn by_state(series: &[Series]) -> Vec<(String, f64)> {
        let mut out: Vec<(String, f64)> = series
            .iter()
            .map(|s| {
                let state = s
                    .labels
                    .iter()
                    .find(|(k, _)| k == "state")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default();
                (state, s.samples[0].value)
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    fn labels(series: &Series) -> Vec<(&str, &str)> {
        series
            .labels
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect()
    }

    /// The report's use: which step a peak was at.
    #[test]
    fn label_value_over_topk_is_where_the_peak_was() {
        let got = eval(
            "max(label_value(topk(1, qps{state!=\"unknown\"}) by (state), \"in_flight\")) by (state)",
        )
        .unwrap();
        assert_eq!(
            by_state(&got),
            [("compacted".to_string(), 64.0), ("live".to_string(), 256.0)]
        );
    }

    #[test]
    fn label_value_keeps_the_labels_and_drops_a_series_whose_label_is_no_number() {
        let got = eval("label_value(qps{state=\"unknown\"}, \"in_flight\")").unwrap();
        assert!(got.is_empty(), "`many` is not a number: {got:?}");
        let got = eval("label_value(qps{state=\"live\",in_flight=\"16\"}, \"in_flight\")").unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].samples[0].value, 16.0);
        assert!(labels(&got[0]).contains(&("in_flight", "16")));
        let absent = eval("label_value(qps{state=\"live\"}, \"nowhere\")").unwrap();
        assert!(absent.is_empty());
    }

    #[test]
    fn label_set_adds_replaces_and_removes() {
        let got =
            eval("label_set(max(qps) by (state), \"source\", \"measured\", \"state\", \"all\")");
        // Three states set to one value are three series with one
        // label set.
        let err = got.expect_err("the states collapse");
        assert!(format!("{err}").contains("two series with the same labels"));

        let got = eval("label_set(max(qps{state=\"live\"}) by (state), \"source\", \"measured\")")
            .unwrap();
        assert_eq!(labels(&got[0]), [("source", "measured"), ("state", "live")]);
        // An empty value is no label.
        let got = eval("label_set(max(qps{state=\"live\"}) by (state), \"state\", \"\")").unwrap();
        assert!(got[0].labels.is_empty());
    }

    #[test]
    fn label_del_and_label_keep_are_each_others_complement() {
        let del = eval("label_del(qps{state=\"live\"}, \"__name__\", \"state\")").unwrap();
        let keep = eval("label_keep(qps{state=\"live\"}, \"in_flight\")").unwrap();
        assert_eq!(del.len(), 3);
        for (d, k) in del.iter().zip(&keep) {
            assert_eq!(d.labels, k.labels);
            assert_eq!(d.labels.len(), 1);
            assert_eq!(d.labels[0].0, "in_flight");
        }
        let err = eval("label_keep(qps{state=\"live\"}, \"state\")").expect_err("three become one");
        assert!(format!("{err}").contains("label_keep() leaves two series"));
    }

    #[test]
    fn label_copy_keeps_the_source_and_label_move_does_not() {
        let copy =
            eval("label_copy(qps{state=\"live\",in_flight=\"1\"}, \"state\", \"was\")").unwrap();
        assert!(labels(&copy[0]).contains(&("state", "live")));
        assert!(labels(&copy[0]).contains(&("was", "live")));
        let moved =
            eval("label_move(qps{state=\"live\",in_flight=\"1\"}, \"state\", \"was\")").unwrap();
        assert!(labels(&moved[0]).contains(&("was", "live")));
        assert!(!moved[0].labels.iter().any(|(k, _)| k == "state"));
        // A source that is not there leaves the destination alone.
        let same = eval("label_copy(qps{state=\"live\",in_flight=\"1\"}, \"nowhere\", \"state\")")
            .unwrap();
        assert!(labels(&same[0]).contains(&("state", "live")));
    }

    #[test]
    fn a_malformed_call_says_what_it_takes() {
        for (query, want) in [
            ("label_set(qps, \"a\")", "in pairs"),
            ("label_copy(qps)", "in pairs"),
            ("label_del(qps)", "at least one label"),
            ("label_value(qps, \"a\", \"b\")", "takes one label"),
            ("label_set(qps, \"a\", 1)", "argument 3 is a quoted string"),
        ] {
            let err = eval(query).expect_err(query);
            assert!(
                matches!(err, EvalError::BadValue(_)) && format!("{err}").contains(want),
                "{query}: {err}"
            );
        }
    }

    /// A pattern rewrite parses and is said to be not yet implemented.
    #[test]
    fn the_pattern_functions_are_not_evaluated() {
        let err = eval("label_replace(qps, \"a\", \"$1\", \"state\", \"(.*)\")").expect_err("nyi");
        assert!(matches!(err, EvalError::NotYetImplemented(_)));
    }
}
