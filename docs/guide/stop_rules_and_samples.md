# Stopping a phase on its own measurements

A phase can run until a rule over its own behaviour holds: its rate is
steady, its error share has stayed low for a while, a total has been
reached. The rule is written in polydat, in the workload. nmbrs takes
the samples the rule reads and evaluates the rule while the phase runs.
The authoritative spec is **SRD-128**, with **SRD-83** for stop rules
in general.

## A stream, its samples, and a rule

```yaml
phases:
  settle:
    cycles: 6000
    rate: 200
    bindings: |
      shared rates: stream(f64, keep: 20) := []
    samples:
      - into: rates
        value: 'to_f64(cycles_total) * 1000.0 / to_f64(elapsed_ms)'
        every: 50ms
    stop_when:
      - when: 'steady(rates, 6, 0.10)'
        effect: complete
```

- `shared rates: stream(f64, keep: 20) := []` declares a stream that
  keeps its last 20 elements.
- `samples:` appends one value to it every 50 ms.
- The stop rule reads `rates` as the list of kept elements, and calls
  `steady`, a module in `steady.polydat` beside the workload.

The phase ends when the rule holds. `effect: complete` says the rule is
the phase's goal, so `cycles: 6000` is a bound (see "A phase's goal"
below). The full workload is `controls/stream_samples.yaml` in the
examples.

## `samples:`

Each entry has three keys, all required.

| Key | Meaning |
|---|---|
| `into` | The stream the sample is appended to: one the phase's bindings declare, or an enclosing scope's. |
| `value` | A polydat expression, or a map of member to expression for a stream of records. |
| `every` | The step between samples: a duration (`2s`, `500ms`) or a `{name}` that resolves to one. |

A `value` reads what a stop rule reads:

- the phase's counters: `cycles_total`, `result_failure`, `elapsed_ms`,
  `attempt_total`, `attempt_success`, `attempt_failure`;
- any name in the phase's scope;
- the metric readers, for example
  `metricsql_scalar("rate(cycles_total{phase=\"settle\"}[2s])")`.

Its type must be the stream's element type. `cycles_total` is a `u64`,
so a sample of it into a stream of `f64` is written
`to_f64(cycles_total)`.

The phase's supervisor takes the samples, not its ops, so sampling does
not depend on the phase's rate and adds nothing to what the ops
measure. The first sample is taken one step after the phase starts. A
sample that is due is appended before the stop rules of the same turn
are evaluated.

A value with no answer, or a number that is not finite, appends
nothing. The phase warns the first time for each stream, and its log
gives each stream's appended and skipped counts when the phase ends.

## Where to declare the stream

The stream lives as long as the scope that declares it.

| Declared in | Lifetime | Who reads the samples |
|---|---|---|
| the phase's `bindings:` | One run of the phase. Every iteration cell starts with an empty stream. | The phase's stop rules and samples. Its ops do not. |
| the workload's `bindings:` | The session. A later phase reads what an earlier one appended. | Stop rules, samples and ops of every phase. |

A fold over a stream is carried across appends in the scope that
declares the stream. Declare the two together when a rule reads the
fold:

```yaml
    bindings: |
      shared counts: stream(f64, keep: 8) := []
      total := fold(for c in counts, f64_add(_, _), 0.0)
    stop_when:
      - when: 'total > 100.0'
        effect: stop
```

A stream is declared `shared`. A stream declared `extern` in a phase
is refused: nothing appends to it.

## What a stop rule reads

A stop rule reads the phase's scope, as a binding of the phase would.

- A name the phase binds, an iteration variable, a workload binding
  and a workload param are all read by their bare names.
- A `shared` cell and a stream are read live. A binding computed from
  them is current on every evaluation.
- `{name}` is replaced by the value's text before the rule is built,
  nearest scope first: the phase's own bindings, then the names around
  it, then the params. Quote a string: `"{table}" == "t1"`.
- A stream's own functions (`stream_count`, `stream_ended`) work only
  where the stream is declared. In a rule, use `vec_len(rates)`.

## A phase's goal

A rule's `effect:` says what its holding means for the phase.

| `effect:` | The phase ends | Stored `status` |
|---|---|---|
| `complete` | at its natural end: the rule is the phase's goal | `completed` |
| `stop` | cut short, with its partial result kept | `interrupted` |
| `fail` (the default), `abort` | as a failure | `failed` |

With a goal rule, the phase's `cycles:` or time limit is a bound. The
outcome records whether the phase ended by its goal, and the line that
ends the phase says so:

```text
✓ [settle] goal met: steady(rates, 6, 0.10)
! [settle] 100% goal not met
… [warm] 20% stopped by: cycles_total >= 200
```

- A goal that is not met is not a failure. The run goes on and exits
  zero. The phase logs a warning, and the run summary counts it:
  `phases:  3 completed, 0 failed, 0 not run (of 3 total), 1 goal not met`.
- To make a miss fail the phase, give the bound as `timeout:`. A phase
  that reaches its timeout fails.
- The `phase_outcomes` table of `metrics.db` has the two facts as
  columns: `goal` (`met`, `not_met`, or empty for a phase with no goal
  rule) and `ended_by` (the rule that ended the phase, for any effect).
  `nmbrs replay --json` gives both.
- `effect: complete` belongs to a phase. It is refused on a top-level
  `stop_when:` rule without `each: phase`, and on a rule with an `at:`
  that names a scenario or the workload.

The spec is **SRD-129**; the example is `controls/phase_goal.yaml`.

## Rules in a module file

A rule used by several phases or workloads goes in a polydat module
file beside the workload. `steady.polydat`:

```text
steady(rates: vec_f64, window: u64, margin: f64) -> (ok: bool) := {
    n  := min(window, vec_len(rates))
    ok := vec_len(rates) >= window && stability(vec_tail(rates, n), margin, 6).stable
}
```

A stop rule and a sample find it by name. A module defined in the
workload's own `bindings:` is not found from a phase; put it in a
file.

## When something is wrong

A stop rule or a sample that cannot be built fails its phase before the
phase runs an op, and says why:

```text
error: phase 'settle': stop condition 0 predicate `no_such_name > 1`: …
error: phase 'settle': sample 0 into `nowhere`: `nowhere` is no stream the phase can append to; …
error: phase 'settle': sample 0 into `rates`: the stream's elements are of type f64, and `cycles_total` is u64; convert the value in the expression
```

A workload-level `stop_when:` rule that cannot be built fails the run
before any phase starts.

`nmbrs check` does not build stop rules in its dry-run floor. A case
that runs the workload does.
