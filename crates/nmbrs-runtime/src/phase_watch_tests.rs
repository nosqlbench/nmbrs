// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Tests of a phase's watch (SRD-128): what its stop rules read, what
//! its samplers append, and what it refuses to build.

use std::time::Duration;

use super::*;

const MS: Duration = Duration::from_millis(1);

fn root() -> ScopeKernel {
    ScopeKernel::compile("shared rates: stream(f64, keep: 8) := []\nrx := 1\n").expect("root")
}

/// A phase scope under `parent`, as synthesis builds one: `inherited`
/// are the parent's names it re-declares.
fn phase(parent: &ScopeKernel, source: &str, inherited: &[&str]) -> ScopeKernel {
    ScopeKernel::synthesize_under(
        parent,
        SourceMatter::source("phase", source, Default::default())
            .inherited(inherited.iter().map(|s| s.to_string()).collect()),
    )
    .expect("phase")
}

fn rule(when: &str) -> StopConditionDecl {
    StopConditionDecl {
        when: when.to_string(),
        effect: Outcome::interrupted(),
        reason: None,
        target: StopScope::Phase,
        cancel_ops: false,
    }
}

fn sample(into: &str, value: &str, every_ms: u64) -> SampleDecl {
    SampleDecl {
        into: into.to_string(),
        value: SampleExpr::One(value.to_string()),
        every: Duration::from_millis(every_ms),
    }
}

fn state(cycles_total: u64) -> RuntimeState {
    RuntimeState {
        cycles_total,
        ..Default::default()
    }
}

fn build(
    phase: &ScopeKernel,
    rules: &[StopConditionDecl],
    samples: &[SampleDecl],
) -> Result<PhaseWatch, String> {
    PhaseWatch::build(phase, rules, samples, &Default::default())
}

fn refusal(result: Result<PhaseWatch, String>) -> String {
    match result {
        Ok(_) => panic!("the watch was built"),
        Err(e) => e,
    }
}

/// Issue #4, form 6: a phase binding computed from a stream is read by
/// a rule as the phase computes it now. Nothing else evaluates the
/// supervisor's scope, so before the watch refreshed it the rule read
/// no value and never tripped.
#[test]
fn a_rule_reads_a_phase_binding_as_current() {
    let root = root();
    let phase = phase(
        &root,
        "extern rates: vec_f64\nkept := vec_len(rates)\n",
        &["rates"],
    );
    let mut watch = build(
        &phase,
        &[rule("kept >= 2")],
        &[sample("rates", "to_f64(cycles_total)", 10)],
    )
    .expect("watch");

    assert!(watch.evaluate(&state(0)).is_none(), "no sample yet");
    assert!(watch.take_due_samples(&state(5), 10 * MS).is_empty());
    assert!(watch.evaluate(&state(5)).is_none(), "one sample kept");
    assert!(watch.take_due_samples(&state(9), 20 * MS).is_empty());
    let (outcome, reason, target, cancel_ops) = watch.evaluate(&state(9)).expect("two samples");
    assert_eq!(outcome, Outcome::interrupted());
    assert_eq!(reason, "stop_condition: kept >= 2");
    assert_eq!(target, StopScope::Phase);
    assert!(!cancel_ops);
}

/// A stream the phase declares, with a fold carried over it: both are
/// the phase's, and a rule reads the fold.
#[test]
fn a_phase_declares_its_own_stream_and_carried_fold() {
    let root = root();
    let phase = phase(
        &root,
        "shared own: stream(f64, keep: 4) := []\n\
         total := fold(for x in own, f64_add(_, _), 0.0)\n",
        &[],
    );
    let mut watch = build(
        &phase,
        &[rule("total > 10.0")],
        &[sample("own", "to_f64(cycles_total)", 10)],
    )
    .expect("watch");

    watch.take_due_samples(&state(4), 10 * MS);
    assert!(watch.evaluate(&state(4)).is_none(), "total is 4");
    watch.take_due_samples(&state(7), 20 * MS);
    assert!(watch.evaluate(&state(7)).is_some(), "total is 11");
    assert_eq!(
        watch.tallies(),
        vec![SampleTally {
            into: "own".into(),
            taken: 2,
            skipped: 0
        }]
    );
}

/// A sample is taken when its step has passed, and a sampler that has
/// fallen behind takes one sample and waits a whole step.
#[test]
fn a_sample_is_taken_once_per_step() {
    let root = root();
    let phase = phase(&root, "extern rates: vec_f64\n", &["rates"]);
    let mut watch = build(&phase, &[], &[sample("rates", "1.0", 10)]).expect("watch");
    let taken = |w: &PhaseWatch| w.tallies()[0].taken;

    watch.take_due_samples(&state(0), 9 * MS);
    assert_eq!(taken(&watch), 0, "the first sample is one step in");
    watch.take_due_samples(&state(0), 10 * MS);
    assert_eq!(taken(&watch), 1);
    watch.take_due_samples(&state(0), 15 * MS);
    assert_eq!(taken(&watch), 1, "the next step has not passed");
    watch.take_due_samples(&state(0), 95 * MS);
    assert_eq!(taken(&watch), 2, "one sample for a long gap");
    watch.take_due_samples(&state(0), 100 * MS);
    assert_eq!(taken(&watch), 2, "and a whole step after it");
    watch.take_due_samples(&state(0), 105 * MS);
    assert_eq!(taken(&watch), 3);
}

/// A value with no answer, or a number that is not finite, appends
/// nothing. It is reported, the first time marked as such, and counted.
#[test]
fn a_sample_with_no_value_is_skipped_and_counted() {
    let root = root();
    let phase = phase(&root, "extern rates: vec_f64\n", &["rates"]);
    let mut watch = build(
        &phase,
        &[rule("vec_len(rates) > 0")],
        &[sample("rates", "vec_last(rates)", 10)],
    )
    .expect("watch");

    let first = watch.take_due_samples(&state(0), 10 * MS);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].into, "rates");
    assert!(first[0].first);
    assert!(first[0].why.contains("no answer"), "{}", first[0].why);
    let second = watch.take_due_samples(&state(0), 20 * MS);
    assert!(!second[0].first);
    assert!(watch.evaluate(&state(0)).is_none(), "nothing was appended");
    assert_eq!(watch.tallies()[0].skipped, 2);
    assert_eq!(watch.tallies()[0].taken, 0);

    // A quotient the run decides: 0.0 / 0.0 when nothing has failed.
    let mut watch = build(
        &phase,
        &[],
        &[sample(
            "rates",
            "to_f64(result_failure) / to_f64(cycles_total)",
            10,
        )],
    )
    .expect("watch");
    let skipped = watch.take_due_samples(&state(0), 10 * MS);
    assert_eq!(skipped.len(), 1, "0.0 / 0.0 is no sample");
    assert_eq!(watch.tallies()[0].taken, 0);
}

/// A stream of records takes one expression per member, appended as
/// one write.
#[test]
fn a_record_stream_takes_a_value_per_member() {
    let root = ScopeKernel::compile(
        "type Sample := {at: u64, rate: f64}\n\
         shared samples: stream(Sample, keep: 4) := []\nrx := 1\n",
    )
    .expect("root");
    let phase = phase(&root, "y := 1\n", &[]);
    let members = |pairs: &[(&str, &str)]| SampleDecl {
        into: "samples".into(),
        value: SampleExpr::Members(
            pairs
                .iter()
                .map(|(m, e)| (m.to_string(), e.to_string()))
                .collect(),
        ),
        every: 10 * MS,
    };
    let mut watch = build(
        &phase,
        &[],
        &[members(&[
            ("at", "elapsed_ms"),
            ("rate", "to_f64(cycles_total)"),
        ])],
    )
    .expect("watch");
    assert!(watch.take_due_samples(&state(3), 10 * MS).is_empty());
    assert_eq!(watch.tallies()[0].taken, 1);

    let missing = refusal(build(&phase, &[], &[members(&[("at", "elapsed_ms")])]));
    assert!(missing.contains("gives no member `rate`"), "{missing}");
    let unknown = refusal(build(
        &phase,
        &[],
        &[members(&[
            ("at", "elapsed_ms"),
            ("rate", "1.0"),
            ("extra", "1.0"),
        ])],
    ));
    assert!(unknown.contains("has no member `extra`"), "{unknown}");
    let one = refusal(build(&phase, &[], &[sample("samples", "1.0", 10)]));
    assert!(one.contains("map of member to expression"), "{one}");
}

/// What cannot be built is refused when the watch is built, before the
/// phase runs an op.
#[test]
fn a_watch_that_cannot_be_built_is_refused() {
    let root = root();
    let phase = phase(
        &root,
        "extern rates: vec_f64\n\
         shared own: stream(f64, keep: 4) := []\n\
         pairs := fold(for x in own, f64_add(_, _), 0.0, split: n == 2, keep: 4)\n",
        &["rates"],
    );

    let no_stream = refusal(build(&phase, &[], &[sample("nosuch", "1.0", 10)]));
    assert!(
        no_stream.contains("`nosuch` is no stream the phase can append to"),
        "{no_stream}"
    );
    assert!(no_stream.contains("own"), "names the streams: {no_stream}");

    let wrong_type = refusal(build(&phase, &[], &[sample("rates", "cycles_total", 10)]));
    assert!(
        wrong_type.contains("of type f64") && wrong_type.contains("is u64"),
        "{wrong_type}"
    );

    let product = refusal(build(&phase, &[], &[sample("pairs", "1.0", 10)]));
    assert!(product.contains("product stream"), "{product}");

    let members = refusal(build(
        &phase,
        &[],
        &[SampleDecl {
            into: "rates".into(),
            value: SampleExpr::Members(vec![("a".into(), "1.0".into())]),
            every: 10 * MS,
        }],
    ));
    assert!(members.contains("`value` is one expression"), "{members}");

    let zero = refusal(build(&phase, &[], &[sample("rates", "1.0", 0)]));
    assert!(zero.contains("`every` is zero"), "{zero}");

    let bad_value = refusal(build(&phase, &[], &[sample("rates", "nosuch_fn(1)", 10)]));
    assert!(bad_value.contains("sample 0 into `rates`"), "{bad_value}");

    // One rule that does not build refuses the whole watch: the phase
    // does not run with the rules that did.
    let bad_rule = refusal(build(
        &phase,
        &[rule("cycles_total > 5"), rule("nosuch_name > 1")],
        &[],
    ));
    assert!(
        bad_rule.contains("stop condition 1 predicate `nosuch_name > 1`"),
        "{bad_rule}"
    );

    // A stream's intrinsics belong to the scope that declares it.
    let intrinsic = refusal(build(&phase, &[rule("stream_count(rates) > 1")], &[]));
    assert!(
        intrinsic.contains("is no stream of this scope"),
        "{intrinsic}"
    );
}

/// A watch with nothing to evaluate is idle and builds no scope.
#[test]
fn a_phase_with_no_rule_and_no_sample_has_an_idle_watch() {
    let root = root();
    let phase = phase(&root, "y := 1\n", &[]);
    let mut watch = build(&phase, &[], &[]).expect("watch");
    assert!(watch.is_idle());
    assert!(!watch.has_conditions() && !watch.has_samples());
    assert!(watch.take_due_samples(&state(0), 10 * MS).is_empty());
    assert!(watch.evaluate(&state(0)).is_none());
    assert!(watch.tallies().is_empty());
}

/// Issue #4, form 3: a stream declared `extern` in a phase is a fiber's
/// own input, which nothing appends to.
#[test]
fn an_extern_stream_of_the_phase_is_refused() {
    let root = root();
    let fed = phase(
        &root,
        "shared own: stream(f64, keep: 4) := []\n\
         pairs := fold(for x in own, f64_add(_, _), 0.0, split: n == 2, keep: 4)\n",
        &[],
    );
    refuse_unfed_streams(&fed).expect("a shared stream and its product are fed");

    let unfed = phase(&root, "extern local: stream(f64, keep: 4)\ny := 1\n", &[]);
    let refused = refuse_unfed_streams(&unfed).expect_err("an extern stream");
    assert!(
        refused.contains("stream `local` is declared `extern`"),
        "{refused}"
    );
    assert!(refused.contains("samples:"), "{refused}");
}

/// Issue #4, form 5: a placeholder is the phase scope's name first,
/// then the names around it.
#[test]
fn a_placeholder_is_the_nearest_scopes_name() {
    let root = root();
    let phase = phase(&root, "const dataset := \"alpha\"\nconst limit := 7\n", &[]);
    let outer = |name: &str| match name {
        "dataset" => Some("example".to_string()),
        "table" => Some("t1".to_string()),
        _ => None,
    };
    let fill = |text: &str| fill_placeholders(text, Some(&phase), &outer);

    assert_eq!(
        fill(r#""{dataset}" == "alpha" && n > {limit}"#),
        r#""alpha" == "alpha" && n > 7"#,
        "the phase's binding hides the outer name"
    );
    assert_eq!(fill(r#"x == "{table}""#), r#"x == "t1""#);
    // A brace that is not one name, and a name nothing answers, stay.
    let selector = r#"metricsql_scalar("rate(cycles_total{phase=\"settle\"}[2s])")"#;
    assert_eq!(fill(selector), selector);
    assert_eq!(fill("{nosuch} > 1"), "{nosuch} > 1");
    assert_eq!(fill("{} {1x} {a b} {"), "{} {1x} {a b} {");
    assert_eq!(
        fill_placeholders("{dataset}", None, &outer),
        "example",
        "with no scope, the outer name"
    );
}
