# SRD-129 — A phase's goal

**Status:** IMPLEMENTED 2026-12-18.
**Owner:** the phase shell (`nmbrs_runtime::phase_outcome`, `stop_conditions`, `activity`, `executor`)
**Answers:** [issue #5](https://github.com/nosqlbench/nmbrs/issues/5)
**Amends:** [SRD-83](83_stop_conditions.md) Part 5 (the effects),
[SRD-76](76_phase_outcome_disposition.md) (what a phase outcome records)

---

## Why

Some phases run until a condition holds. A read phase cycles until its
throughput is steady and then hands over to the measured phase. Its
`cycles:` or time limit is a safety bound. For such a phase the stop
rule is the natural end, and running out the bound means the phase did
not get where it was going.

SRD-83 had two effects, and neither says this. `stop` records
`Interrupted + Succeeded`: the phase was cut short of its natural end.
`fail` records a failure. A phase that met its goal was stored as
`interrupted`, and one that missed it as `completed`.

nmbrs does not learn what "steady" means. The workload says which rule
is the phase's end, and the outcome records whether the phase ended by
it.

## What was reproduced

On nmbrs 0.13.1, the workload from the issue (one phase on the stdout
adapter, `cycles: 1000`, a `stop` rule at 200 cycles).

| Case | Log line | `phase_outcomes.status` | Summary |
|---|---|---|---|
| the rule fires | `✗ [settle] phase_failed` / `unknown error` | `interrupted` | `1 completed, 0 failed` |
| the bound runs out | `✓ [settle] 100%` | `completed` | `1 completed, 0 failed` |

Exit code 0 in both.

## Causes

**The end-of-phase line had its own outcome.** The activity renders the
line before the executor records the phase's outcome. It derived the
outcome from the stop flag alone: any stop was `Interrupted + Failed`.
A `stop` rule sets the flag and records no error, so the failure layout
had no error to print and fell back to `phase_failed` and
`unknown error`. The outcome the rule declared was already latched on
the activity (`Activity::stop_outcome`), and the line did not read it.

**No effect meant "this is the phase's end".** There was nothing to
declare, so nothing to record.

**The rule that ended a phase was not stored.** A `fail` trip left its
class on the first error. A `stop` trip left nothing: the reason went
to the log only.

## Design

### 1. `effect: complete` declares the phase's goal

```yaml
phases:
  settle:
    cycles: 6000          # the bound
    stop_when:
      - when: 'steady(rates, 6, 0.10)'
        effect: complete  # the phase's goal
```

`complete` is a third effect beside `stop` and `fail`. An effect is the
outcome the phase adopts when the rule holds (SRD-83 Part 5), and this
one is `Completed + Succeeded`: the phase ran to its natural end.

| `effect:` | Outcome | Meaning |
|---|---|---|
| `complete` | `Completed + Succeeded`, goal met | the rule is the phase's end |
| `stop` | `Interrupted + Succeeded` | the phase was cut short; its partial result stands |
| `fail` / `abort` | `Interrupted + Failed` | the result is not to be relied on |

A rule with `effect: complete` is a **goal rule**, and a phase with at
least one is a **goal phase**. A phase may declare several; the first
to hold ends it.

A goal belongs to a phase. `effect: complete` is refused at workload
load on a rule that is not evaluated at a phase (a top-level
`stop_when:` without `each: phase`) and on a rule whose `at:` names a
scenario or the workload.

### 2. The outcome records the goal and the rule

A phase outcome gains two facts (`PhaseOutcome::goal`,
`PhaseOutcome::ended_by`), stored as two columns of `phase_outcomes`.

- **`goal`** is `met`, `not_met`, or absent.
  - Absent for a phase that declares no goal rule.
  - `met` when a goal rule ended the phase.
  - `not_met` when a goal phase ran and ended any other way: its bound
    ran out, another rule stopped it, an error failed it.
- **`ended_by`** is the rule that ended the phase, for every effect:
  `stop_condition: <predicate>` for a declared rule, the reason class
  for a synthesized guard (`timeout`, `error_rate_exceeded`). Absent
  when no rule ended the phase.

The two axes are unchanged and are not overloaded. A goal phase whose
bound ran out is `Completed + Succeeded` with `goal: not_met`: it ran
its whole extent, and what it measured is what happened. `status`
stays `completed` for both, so a query that reads `status` alone reads
what it read before, and one that wants the goal reads `goal`.

A missed goal is not a failure. It does not stop the scenario and does
not change the exit code. A workload that wants a miss to fail gives
the phase its bound as `timeout:`, which fails the phase with reason
class `timeout` when it expires (SRD-83 Part 5).

### 3. Every reading says the same thing

| How the phase ended | Glyph | Line | `status` | `goal` |
|---|---|---|---|---|
| a goal rule held | `✓` | `goal met: <predicate>` | `completed` | `met` |
| a goal phase's bound ran out | `!` | `goal not met` | `completed` | `not_met` |
| a `stop` rule held | `…` | `stopped by: <predicate>` | `interrupted` | absent, or `not_met` |
| no goal, natural end | `✓` | the completion meter | `completed` | absent |

- The end-of-phase line takes its outcome from the latch the trip site
  writes, so it draws what the executor stores. A stop with no latched
  outcome (an error handler's stop, a walk stop, Ctrl-C) is still drawn
  as a failure.
- A goal met replaces the completion meter. `20%` of a bound says
  nothing about a phase that ended where it meant to.
- A goal rule that holds logs at INFO (`goal met in phase …`). A goal
  phase that ends without it logs one WARN naming the phase and its
  goal rules.
- The run summary appends the count of goal phases that missed, when
  there is one: `… (of 3 total), 1 goal not met`.
- `nmbrs replay --json` emits `goal` and `ended_by`.

The scenario tree (`nmbrs replay --format=tree`) draws a phase's
lifecycle, `[ok]` or `[!!]`, and not its outcome. A goal phase that
missed is `[ok]` there; the summary line above the tree names it.

## What nmbrs does not add

- No settle or steadiness feature. The rule is the workload's
  (SRD-128).
- No knob for what a missed goal does. `timeout:` already makes a
  bound fail.
- No goal for a scenario or a workload.

## Decided

1. The effect is named `complete`: it names the outcome, as `stop` and
   `fail` do.
2. A missed goal is recorded and shown, and is not a failure.
3. `status` keeps its five labels. The goal is its own column.
4. A stop with no latched outcome keeps the failure layout on the
   end-of-phase line.

## Tests and examples

- `phase_outcome.rs`: the goal's glyph and label, the stored row, a
  legacy record with no goal.
- `stop_conditions.rs`: `complete` maps to `Completed + Succeeded` and
  is a goal rule.
- `parse.rs`: `complete` is refused off a phase.
- `readouts/builtins/phase_outcome.rs`: the three lines.
- `crates/nmbrs/tests/stop_conditions.rs`: the stored `goal` and
  `ended_by` for a goal met, a goal missed and a `stop`.
- `controls/phase_goal.yaml`: a goal met, a goal missed, and a `stop`
  rule.
