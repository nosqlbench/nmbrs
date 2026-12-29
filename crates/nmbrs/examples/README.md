# nmbrs Examples

## workloads/

Example workload YAML files, grouped by theme. All support
`#!/usr/bin/env nmbrs` shebangs — make them executable and run directly, or run
any by its catalog name (e.g. `nmbrs run workload=examples/optimizer/sweep`).

Each declares its own verification rules (`#@` comments or a `verify:` block);
`nmbrs check crates/nmbrs/examples/workloads/` runs and verifies them all, and
`nmbrs check crates/nmbrs/examples/workloads/<theme>/` checks one theme. Use the same command
on your own workloads — see
[docs/guide/checking_workloads.md](../docs/guide/checking_workloads.md).

The themes read top-to-bottom as a rough learning path. Files marked
*(fixture)* are exhaustive coverage matrices driven by a paired Rust test —
runnable, but the per-theme demos above them are the better starting point.

### getting_started/ — the on-ramp
- `basic_workload` — minimal multi-op workload with schema setup
- `inline_ops` — a stdout workload and the byte-identical `op=` one-liner it equals (ratio prefixes)
- `polydat_bindings` — native Polydat DAG binding syntax
- `op_inline_forms` — how `op=` is detected and de-sugared, with the YAML equivalent
- `feature_showcase` — a tour of phases, scenarios, params, conditions

### checking/ — what `nmbrs check` holds a workload's rules to

- `checker_refusals` — rules the checker refuses, shown with `#@ check <fixture>` cases: a misspelled directive, a `check` case that also says how to run, a `metric` rule that does not state its series

### iteration/ — comprehensions, control flow, conditionals
- `cartesian_space` — mixed-radix 3D coordinate decomposition
- `control_flow` — `do_while` / `do_until` at scenario level
- `sweep_identity` — each activation of a swept phase has its own identity: skipped or re-run one by one in a later run of the session
- `conditional_ops` — `if:` field for per-cycle op skipping
- `ordered_param_sources` — `order: extrema` over a product whose sources are workload params, by bare name and by placeholder
- `typed_param_sources` — a string param that reads like a number stays a string in a comprehension, through every way of reading it
- `filter_refusals` — what a `where:` filter refuses: a bare word, an unbound placeholder, a filter that keeps nothing
- `dryrun_iteration_phases` — `dryrun=phase` walks each activation of a `for_each` and an `optimize:` search
- `comprehension_coverage` — comprehension-surface matrix *(fixture)*

### cursors/ — cursor enumeration & partitioning
- `all_cursor/` — `enumerate` / `every_tenth` / `first_five`: the `all(<cursor>)` generator
- `timeboxed_partition_sweep` — partition-bound open-extent sweep
- `cursor_scopes` — a phase's cursor read by the phase's bindings and by an op with bindings of its own
- `cursor_partitions_coverage` — SRD-71 partition-shape matrix *(fixture)*

### scope/ — scenario tree, scope, params, shared state
- `scenario_includes` — `scenario: <name>` phase reuse
- `scenario_param_overrides/` — the `set:` / `bindings:` shadowing forms, and `value_types`: a `set:` value takes the type of the param it overrides (8 demos)
- `scenario_set_iter_var/` — `set:` shadows reading an outer `for_each` iter-var (6 demos)
- `shared_cells` — `shared X := <literal>` round-trip
- `shared_pick_through_for_each` — scope-chain detect-then-pick
- `relevancy_expected_from_shared` — ground truth read from a `shared` wire another phase's op wrote, as `expected: "{truth}"` and as `expected: truth`; `metric` rules hold each recall to one of two (SRD-121)
- `scope_coverage` — scope-model matrix *(fixture)*

### optimizer/ — SRD-86 optimization (see [docs/guide/optimizer.md](../docs/guide/optimizer.md))
- `sweep` — discrete axis, default `sweep` (identity) + best-selection
- `continuous` — continuous (float-range) axis sampled by `nelder_mead`
- `categorical` — categorical (named-label) axis
- `multiaxis` — multi-axis continuous search with `cmaes`
- `inline_objective` — objective written as an inline polydat expression
- `saturation` — run-produced objective (metric reader), settled across the run
- `metricsql` — run-produced objective via a MetricsQL reader, settled
- `control` — `servo:` a live control, retargeted by a daemon on one continuous phase
- `multiservo` — `servo: [concurrency, rate]`, two live controls over a 2-D grid
- `hybrid` — mixed coordinate + control axes in one node

### metrics/ — synthetic metrics, summaries, reports
- `synthetic_metrics` — formula-driven SRD-40b synthetic metrics; its `metric` rules check the measured values against the formulas (SRD-120)
- `phase_metric_beside_const` — a phase-level metric in a phase whose const reads a param; its `metric` rules check the recorded value
- `summary/` — `basics` / `aggregates` / `cli_override` / `gk_context` / `multi_phase` / `sidecar_demo`
- `report_text_file_demo` — `text` + `file` report item kinds
- `reports_coverage` — unified `report:` block matrix *(fixture)*

### expressions/ — polydat operators & stdlib
- `math_and_bitwise` — all infix operators, auto-widening
- `json_param` — JSON / map-literal workload params
- `op_text_braces` — escaped braces in op text beside bind points, and the brace groups that are refused
- `stdlib_coverage` — stdlib node-catalog matrix *(fixture)*

### controls/ — runtime control & lifecycle
- `dynamic_controls` — SRD-23 dynamic control demo
- `phase_poll_smoke` — SRD-75 phase-poll (needs a backend)
- `op_result_verification` — an op's `verify:` checks pass on a response and fail on none; a block that is not a list is refused
- `stop_conditions_coverage` — SRD-83 stop-condition matrix *(fixture)*
- `phase_errors` — where a phase's error spec comes from: a `{param}` in its `errors:`, the `errors` a scenario's `set:` gives the phases beneath it, the session's otherwise; a spec the router does not read fails the phase
- `phase_goal` — a phase that runs until its goal holds: a stop rule with `effect: complete` is the phase's natural end, its `cycles:` is a bound, and the outcome records the goal as met or not met
- `stop_rule_scope` — what a stop rule reads from its phase's scope: a workload binding no op mentions, a placeholder and a bare name bound by the iteration cell, a binding computed from a stream
- `stream_samples` — a phase that runs until its own rate is steady: `samples:` appends to a polydat stream on a step, and a stop rule from `steady.polydat` reads it; what cannot be built fails the phase

### logfile/ — following a log (SRD-117)
- `gate_and_settle` — `await:` a line, then `observe:` under `poll:` until a count is reached
- `guard` — `stop_when:` over a rule's match counter stops a phase on a logged fault
- `paced_by_events` — one cycle per logged event; `record:` a field of every match
- `rotated_set` — a rotated log read as one stream in name order; a mis-ordered set refused
- `timestamps` — line time and seen time, a `regex:` rule with typed fields, `if:` on a capture
- `per_node` — one tail per node from a `for:` loop
- `resume` — `start: checkpoint`: a second run reads only what the first did not

The first three write their own log with the stdout adapter. The other four
read the fixed logs in `logfile/fixtures/`.

### host/ — measuring the host (SRD-118)
- `phase_host_report` — host measures in each phase's row of the report: `key_metrics:` on the sampler's series, with matchers and sample modes
- `phase_totals_report` — what one phase cost the host: counters read before and after it, and a `report:` of the differences (Linux)
- `dir_growth` — the disk space a directory takes, measured before and after a load
- `sysmon_guard` — the session sampler turned on by the workload, and a phase guarded by a host measure

### cql/ — the `cql` adapter against a service

- `secure_connect_bundle.yaml` — a managed database reached through a
  secure connect bundle (SRD-123): a table made, written, read and
  dropped in a keyspace that exists. Its cases need no database; the
  run itself needs the bundle, a token file and a keyspace.

### modeling/ — realistic workload shapes
- `service_model` — multi-table service sim with ratios + `delay:` latency injection
- `capture_flow` — capture flow between ops

### visual/ — rendered terminal patterns
- `heatmap` · `lissajous_plot` · `maze` · `polar_rose` · `spirograph`
- `distribution/` — the same three distributions three ways: `histogram` (binned bars), `scatter` (value vs. index, stacked lanes), `overlaid` (one shared axis)

### signals/ — signal generation & analysis
- `fourier_analysis` — FFT of a fractal noise signal
- `lfsr` — Galois linear-feedback shift register with bitwise Polydat ops

### diagnostics/ — by-design edge/error demos
- `diag_unresolved` — unresolved-`{placeholder}` error repro
- `resume_test` — resumable-workload staircase fixture

## modules/

GK module files (`.polydat`) and workloads that exercise them.

- `hashed_id.polydat` — Example Polydat module (deterministic hashed ID)
- `euler_circuit.polydat` — Euler circuit Polydat module
- `module_test.yaml` — Adjacent `.polydat` file resolution
- `stdlib_test.yaml` — Embedded stdlib module resolution
