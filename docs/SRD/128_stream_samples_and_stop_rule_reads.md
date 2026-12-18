# SRD-128 — Samples into a stream, and what a stop rule reads

**Status:** IMPLEMENTED 2026-12-18.
**Owner:** the phase shell (`nmbrs_runtime::phase_watch`, `stop_conditions`, `activity`)
**Answers:** [issue #4](https://github.com/nosqlbench/nmbrs/issues/4)
**Amends:** [SRD-83](83_stop_conditions.md) Part 2 (what a predicate
reads), Part 4 (a timer's tick gains a second use) and Part 7 (the
configuration surface)

---

## Why

A phase should be able to run until its own throughput is steady. The
rule that says "steady" belongs to the workload, written in polydat as
a module over a stream of rate samples
(polydat `examples/streams_windowed_rule.polydat`). nmbrs has the
host's part to do, and did neither half of it:

- nothing in nmbrs appended to a polydat stream, so a stream a workload
  declared stayed empty;
- a stop rule read only some of the names its phase's scope holds, and
  when it could not be built the phase ran with no stop rules at all.

nmbrs gains no settle detector and no stability node. It gains the cut
(one sample appended per step) and a stop rule that reads its scope the
way every other part of a phase does.

## What was reproduced

On nmbrs 0.12.0 with polydat 0.20.0, one phase on the stdout adapter.

| # | Form | Result before |
|---|---|---|
| 1a | stop rule `stream_count(rates) >= 0` over a root `shared` stream | Predicate refused. Logged at ERROR in `session.log` only; stderr silent, the phase ran all 400 cycles, exit 0. |
| 1b | stop rule `vec_len(rates) >= 6` over the same stream | Did not reproduce: it built and read the live kept list. |
| 2 | stop rule over a root binding no op of the phase reads | Predicate refused; the phase ran with no stop rule, exit 0. |
| 3 | phase binding over `extern local: stream(...)` | Fiber panic while binding. |
| 4 | `shared` stream with a non-empty start | Refused at build by polydat's rule. Correct, and unchanged. |
| 5 | `"{dataset}"` in a stop rule, with `const dataset := src` in the phase | The rule read the param's default while the op's `{dataset}` read the cell's value. |
| 6 | stop rule over a root binding computed from the stream | Built, and never tripped: the rule read no value. |
| 7 | a module defined in the root bindings, called below the root | "unknown function". |
| 8 | a root carried fold read by a phase | The phase fails at configuration. |

Forms 6 to 8 were found while probing and are not in the issue.

## Causes

**A second name resolver.** `compile_stop_condition` scanned the
predicate's text for names, looked each up among the cells in scope,
and declared an extern for the ones it found. A name of an enclosing
scope that was not a cell, and that no op of the phase read, was
declared by nobody (2). The workload root also dropped a binding with
no reader among the ops, so the phase had nothing to bring in.

**Nothing evaluated the supervisor's scope.** A module built under a
scope reads a computed binding of that scope through its cell, and the
cell holds what the scope's own host last pulled
(polydat subcontext_construction.md §2.5). The fibers pull their own
kernels. Nothing pulled the scope the stop rules were built under, so
a computed binding had no value there (6).

**A failed build was dropped.** `activity.rs` and `runner.rs` caught
the build error, logged it, and installed an empty set. One predicate
that did not build removed every rule of the phase, the synthesized
`error_rate_max` and `timeout` guards among them.

**Placeholders were substituted as text, params first.** A name the
phase binds was never consulted, and a param of the same name won.
Op fields resolve `{name}` through the kernel, so one placeholder
meant two things in one phase (5).

**A stream was treated as a scope value.** A fiber's bind writes every
scope value the program takes. A stream's slots take no such write,
and the refusal was a panic (3).

## Design

### 1. A stop rule reads its phase's scope

A phase's supervisor holds a watch (`phase_watch::PhaseWatch`): its own
fork of the phase's scope, with the stop rules and the samplers built
under it as modules. Each module declares the runtime-state wires
(`cycles_total`, `elapsed_ms`, …) and nothing else. Every other name is
the phase scope's, by polydat's rule for a module under a scope:

- a `shared` cell and a stream's kept list are read live;
- a const is read by value;
- a computed binding is read through its cell, and the watch pulls the
  computed bindings its modules read before every evaluation, so they
  are current (6);
- a name the scope does not have is refused, naming the nearest name.

The names a phase's stop rules and sample values read are reads of the
phase. Its scope is synthesized with them (`scope::build_scope_with_reads`),
and the workload root keeps a binding only they read, so a rule reads a
name of an enclosing scope whether or not an op mentions it (2). The
name scan and cell lookup in `compile_stop_condition` are deleted.

A stream's intrinsics (`stream_count`, `stream_ended`) belong to the
scope that declares the stream. A rule reads `vec_len` of the kept
list, or a binding of the declaring scope (1a).

**What is current.** A phase's scope carries a workload binding as a
copy it computes itself, so a binding derived from a stream's kept list
(`kept := vec_len(rates)`) is current in a rule wherever it is
declared. A carried fold is state of the scope that declares its
stream and is not copied: declare a stream and its folds together, in
the phase's bindings, when a rule reads the fold (8).

### 2. `{name}` in a stop rule is the scope's name

A placeholder in a predicate or a sample resolves nearest scope first:
the phase's own bindings, then the names around the phase (iteration
variables, enclosing bindings), then the workload's params
(`phase_watch::fill_placeholders`). A phase binding hides a param of
the same name, as it does for an op field. The value is written as its
text, so a string is quoted by the author (`"{table}"`), as in every
other phase field. A brace that holds anything but one name (a
MetricsQL selector) and a name nothing answers are left for polydat.

### 3. A stop rule that does not build fails its phase

- The executor builds the watch before the phase starts. A predicate
  or a sample that does not build fails the phase as a configuration
  error, and no op runs. The message names the phase, the rule's index
  and text, and polydat's error.
- A workload-level rule that does not build fails the run before any
  phase starts.
- `StopConditionSet::empty()` is the set of a shell that declares no
  rules. It is no longer a fallback.

A dry run at phase depth (`dryrun=phase`, the floor of `nmbrs check`)
does not build a phase's scope, so it does not build its stop rules.
`dryrun=dispenser` and a run do. A `check` case that runs the workload
holds the rule.

### 4. `samples:` — the host appends to a stream on a step

```yaml
phases:
  settle:
    bindings: |
      shared rates: stream(f64, keep: 150) := []
    samples:
      - into: rates
        value: 'metricsql_scalar("rate(cycles_total{phase=\"settle\",table=\"{table}\"}[2s])")'
        every: 2s
    stop_when:
      - when: 'settled(rates, 2.0, {round}, 0.10)'
        effect: stop
```

- **`into`** is a stream in the phase's scope cascade. The append
  resolves to the nearest scope that declares the name
  (polydat carried_folds.md §3.11.1). A name that is no stream, and the
  product stream of a fold, are refused when the watch is built.
- **`value`** is a polydat expression in a stop rule's vocabulary: the
  runtime-state wires, every name in scope, the metric readers. Its
  type must be the stream's element type; a different type is refused,
  naming both. For a stream of records, `value` is a map of member to
  expression, and the members are appended as one write.
- **`every`** is a duration, or a `{name}` that resolves to one. The
  first sample is taken one step after the phase starts.

**Who appends.** The phase's supervisor, on the turn it evaluates the
stop rules. Samples that are due are appended first, so a rule sees
the sample of its own turn. No fiber appends and no op is involved, so
sampling costs nothing on the measured path and does not depend on the
phase's rate. A supervisor that falls behind takes one sample and
waits a whole step: it appends no run of samples of one instant.

**A value with no answer.** A `value` that is `None`, or a number that
is not finite, appends nothing. The phase warns at the first for each
stream and logs each stream's appended and skipped counts when it
ends.

**Lifetime.** The stream lives as long as the scope that declares it.

- Declared in a phase's bindings, it is that phase run's: every
  iteration cell starts with an empty one. The samples and the stop
  rules share it. An op of the phase does not see the samples: a
  fiber's kernel is another instance of the phase's program, with a
  stream of its own (polydat carried_folds.md §3.11.2).
- Declared at the workload root, it is the session's: a later phase
  reads what an earlier one appended, and an op of any phase reads the
  samples live.

### 5. Modules come from polydat's module chain

A rule reused across phases and workloads is a polydat module, found
where polydat looks for one: the program's own definitions, then
`<name>.polydat` in the source directory, then the library
directories, then the standard library (polydat module_system.md §2).
So `settled.polydat` beside the workload is callable from a stop rule
and a sample of it. They are compiled with the options of the phase's
bindings: the workload's directory, the library paths, the strict
flag.

A module defined in the workload's root bindings is not visible below
the root (7). nmbrs does not copy module text between scopes; see
"Upstream".

### 6. A stream nothing can feed is a configuration error

- A stream declared `extern` in a phase's bindings is an input of a
  fiber's own kernel, and nmbrs appends only to streams of a scope.
  The phase is refused before it starts, naming the stream and
  pointing at `shared` and `samples:` (3).
- The executor binds a fiber's main kernel once before the phase
  starts (`OpBuilder::check_fiber_bind`). What that bind refuses is a
  configuration error of the phase, and no fiber panics on it.

## What nmbrs does not add

- No settle, stability or steadiness feature. The rule is the
  workload's.
- No end of stream and no segment close from a workload. A scope's
  drop ends its streams.
- No sampling from ops or fibers.

## Upstream

Not yet a request; it needs AGENTS.md's four parts first.

- **Formal modules under a scope.** A scope module built under a
  parent does not resolve a module the parent's program defines (7),
  where a `for` body does (module_system.md §7). To establish: whether
  `build_under` is meant to carry the parent's module cache.

## Decided

1. The key is `samples:`, a list of `into` / `value` / `every`.
2. A sample with no answer is skipped, warned once, and counted.
3. A stop rule that does not build fails its phase. A workload with a
   bad rule now stops where it ran unguarded.
4. `{name}` resolves by scope. A workload that relied on a param
   winning over a phase binding of the same name changes meaning.

## Tests and examples

- `phase_watch_tests.rs`: what a rule reads, what a sampler appends
  and skips, the step, a record stream, every refusal, placeholders.
- `stop_conditions.rs`: a rule reads a root `shared` cell through the
  phase live.
- `controls/stream_samples.yaml` with `controls/steady.polydat`: a
  phase that stops when its rate is steady, a root stream read across
  phases, a carried fold, and the four refusals.
- `controls/stop_rule_scope.yaml`: a root binding no op mentions, a
  placeholder and a bare name bound by the cell, a binding computed
  from a stream.
