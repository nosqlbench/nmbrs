# SRD-130 — A phase's gate

**Status:** DRAFT 2026-12-28. Decisions 1 to 3 are agreed; the rest is
proposed. Not implemented.
**Owner:** the walker's phase arm (`nmbrs_runtime::executor`), the gate
kernel (`stop_conditions`), `phase_outcome`, the report renderer
(`nmbrs::summary`)
**Amends:** [SRD-31](31_op_pipeline.md) (`if:`),
[SRD-76](76_phase_outcome_disposition.md) (which phases have an
outcome, and what it records),
[SRD-101](101_conditional_pathing.md) (the gating family),
[SRD-46](46_reports.md) and
[SRD-113](113_structural_reporting.md) (which tables a report renders)
**Retires:** the `skipped_phases=` run parameter

---

## Why

Some phases belong to a run only when the target can answer them. A
wait for a store to finish compacting asks the service's control plane
on one kind of target, reads a system table on another and a log file
on a third, and on a fourth there is nothing to ask and no wait. The workload has to carry all of them. A run has to
hold only the ones that apply, show no trace of the others, and say
which ones it held and why.

## What exists

- **`if:` gates an op, once per cycle** (SRD-31). A phase whose every
  op is gated off still starts, acquires its adapters and runs its
  cycles as skips. It ends as a line reading `⊘ [name] gated off`.
- **`skipped_phases=elide|mark|prune`** is a run parameter that changes
  how such a phase is shown, for the whole run. `prune` keeps the phase
  from starting when every one of its ops declares `if:` and every gate
  is false on entry. It has no SRD and no guide, no workload in the
  tree sets it, and nothing says why a phase ran. Its pruning code
  carries a truthiness rule of its own, against SRD-31.
- **`continue_if:`** (SRD-101) is evaluated before a node is entered,
  and a false one ends the sweep the node is in. It does not pass over
  one node and go on.
- **A scenario is a fixed list of phases.** A workload offers a variant
  by declaring another scenario, so two independent optional steps need
  four scenarios.
- **An unfilled `abstract:` op is a load error** (SRD-108), so an
  implementation cannot leave a step out.
- **A report renders every table it declares.** A table whose phases
  did not run is a header with no rows, and the console prints a notice
  for it.

## Design

### 1. `if:` on a phase

```yaml
params:
  rest: none                 # none | api | estimates | log

phases:
  settle_by_api:             # a service whose control plane can be asked
    if: 'rest == "api"'
    adapter: http
    ops:
      ask: { ... }
  settle_by_estimates:       # a target that answers a system table
    if: 'rest == "estimates"'
    ops:
      read: { ... }
  settle_by_log:             # a target whose log this client can read
    if: 'rest == "log"'
    ops:
      read: { adapter: logfile, ... }

scenarios:
  aged:
    - settle_by_api
    - settle_by_estimates
    - settle_by_log
    - measure
```

`if:` on a phase is the phase's **gate**. It is the op's `if:` one
level up: the same two forms (a name, or an inline expression) and the
same truthiness, polydat's one rule.

- **The walker evaluates it each time it is about to enter the phase**:
  once for a phase named in a scenario, once per iteration for a phase
  under a `for:` or with its own `for_each:`.
- **It reads the scope the phase sits in**, by name: params, the
  bindings of the workload and of enclosing scenario nodes, iteration
  variables, and `shared` cells, so also a fact an earlier phase
  detected and wrote (SRD-66). It does not read the phase's own
  `bindings:`. Those belong to the scope the gate decides whether to
  enter (the rule SRD-101 §5 gives `continue_if`).
- **A gate that does not compile is a load error.** A gate that cannot
  be evaluated on entry fails its phase with the reason; it is not read
  as false.
- A gate has no effect on a phase's siblings. The walk goes on to the
  next node either way.

The gating family, with its new member:

| construct | level | evaluated | when false |
|---|---|---|---|
| `if:` on an op (SRD-31) | op | per cycle | the op is skipped; the phase runs on |
| **`if:` on a phase** (this SRD) | phase | on entry | the phase is not part of the run; the walk goes on |
| `continue_if:` (SRD-101) | scenario node | on entry, per iteration | the sweep ends |
| `stop_when:` (SRD-83) | phase, workload | per tick | (when true) the phase or run ends with the rule's effect |

### 2. A gate that is false: the phase is not part of the run

Nothing of the phase is done and nothing of it is recorded:

- no adapter is acquired, no activity is built, no cycle runs;
- no line in the readout, no row in the phase tree, no count in the
  run summary's totals;
- no `phase_outcomes` row, and no `phase_duration` or `phase_outcome`
  gauge;
- nothing for a checkpoint to resume.

One DEBUG log line records the decision and the values it was made on,
so a session log taken at that level can answer "why did this not
run". That is the whole trace.

SRD-76 says the two phase gauges are written "for every phase,
whatever its status". That becomes: for every phase that was entered.
A phase behind a false gate is not `Skipped`. `Skipped` stays what a
resume does to a phase that already completed.

### 3. A gate that is true: the phase runs, and says why

The reason is mechanical: the gate as written, then each name it read
with the value it had. A param's value is followed by where it was set.

```
[settle_by_api] on: rest == "api"   rest=api (command line)
```

- **The names and values are polydat's**: the compiled gate's inputs
  (`Kernel::input_names`) and their values (`Kernel::input_value`). The
  workload author writes no reason, so none can go stale.
- **A param's source** is one of: the command line, the workload's
  `params:`, an implementation's `params:` (SRD-108). The runner
  overlays these in that order, so it can tell which one supplied a
  value.
- **Where it is shown**: one INFO line in the session log and one line
  in the readout when the phase is entered; and the run summary lists
  the gated phases that ran.
- **Where it is kept**: `phase_outcomes.enabled_by`, absent for a phase
  with no gate. `nmbrs replay --json` emits it.

### 4. Before the run: what the plan shows

Pre-map and execution are one walker (SRD-18b), and what it builds for
a gate is the same at both depths:

- **A gate that folds to a constant** once the params are in (it reads
  only params and `const` bindings, which polydat reports through
  `get_constant`) is decided at pre-map. False: the phase has no node
  in the scene tree at any depth. True: the plan and `dryrun=phase`
  list it with its reason.
- **A gate that reads a value known only at run time** (a `shared`
  cell a probe phase writes) has a node from pre-map on, marked
  undecided and drawn by no display. Entry decides it: true makes it an
  ordinary phase with its reason, false leaves it hidden for good.

The structural walk is therefore identical at `depth=Phase` and
`depth=Cycle`, which is what SRD-18b's regression test holds.

### 5. Reports leave out tables whose phases did not run

A report table is left out, heading and all, when every phase its
queries select has no outcome in the session. This covers a phase
behind a false gate and a phase the chosen scenario does not name
alike. No notice is printed for it.

A query selects phases by:

1. its `phase` matcher (`{phase="measure"}`, `{phase=~"step_.*"}`), or
2. failing that, the phases whose `metrics:` declare the family it
   reads.

A query for which neither holds selects every phase, and its table is
never left out by this rule.

A table whose selected phases did run and which still has no rows is
rendered as today, with its notice. That is a mistake to show, not a
phase that did not run. A group left with no item is left out too.

### 6. `skipped_phases=` is retired

A workload that wants a phase out of a run says so with the phase's
gate. The run parameter, its three modes, its completion entry and its
own truthiness rule are removed. A phase whose every cycle was skipped
by op gates is shown as it is by default today (`⊘ [name] gated off`):
it ran, and that is what happened.

## What nmbrs does not add

- **No gate on a scenario or a scenario node.** A scenario is chosen by
  name. A group of phases that go together repeats the gate.
- **No authored reason.** The condition and its values are the reason.
- **No listing of gated-off phases** in the run output. The workload
  file is where a phase's gate is read.
- **No "target capability" registry.** Whether a target supports a step
  is a param the operator sets or a fact a probe phase detects
  (SRD-66). Both reach the gate as names in scope.
- **No optional `abstract:` slot.** An implementation that has no body
  for a step gates the step's phase.

## Decided

1. The gate is evaluated on entry, by the walker, and may read anything
   in the scope the phase sits in (agreed 2026-12-28).
2. The reason is the condition with the values it read and each param's
   source (agreed 2026-12-28).
3. A report leaves out every table none of whose phases ran, whatever
   kept them from running (agreed 2026-12-28).

Proposed, not yet agreed:

4. The key is `if:`, as on an op.
5. A false gate leaves one DEBUG log line and nothing else.
6. `skipped_phases=` is removed, not kept beside the gate.
7. A report query with no `phase` matcher and no declaring phase never
   causes its table to be left out.

## Tests and examples

- `parse.rs`: a phase `if:` in both forms; a gate that does not compile
  is a load error naming the phase.
- `executor.rs`: a constant-false gate leaves no scene node at
  `depth=Phase` and at `depth=Cycle`; a run-time gate is decided on
  entry; a gate under a `for:` is decided per iteration; a gate that
  cannot be evaluated fails its phase.
- `phase_outcome.rs`: `enabled_by` stored and replayed; no row for a
  false gate.
- `crates/nmbrs/tests/`: a run with one gate true and one false. The
  console, the session log at INFO, `phase_outcomes`, the phase gauges
  and the report name the first and hold nothing of the second.
- `summary.rs`: a table left out by a `phase` matcher and by a
  declaring phase; a table kept, with its notice, when its phase ran
  and it has no rows.
- `examples/workloads/controls/phase_gate.yaml`: two implementations of
  one step behind gates, on the stdout and logfile adapters, runnable
  bare.
