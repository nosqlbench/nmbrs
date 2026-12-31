# SRD-113 — Structural reporting: key-metric designations and execution-graph anchors

**Status:** design agreed 2026-08-08; implementation staged below
**Owner:** nmbrs-workload (designation + anchor model), nmbrs (synthesis + renderer)
**Cross-refs:** SRD-46 (reports; the synthesized surface), SRD-64/65 (report
CLI / plot axes), SRD-77 (structural labels — the row join), SRD-42/40a
(gauge last-write-wins, amended 2026-08-08 as this SRD's storage
prerequisite), SRD-91 (outcome instruments — the spine), SRD-101
(`continue_if` — anchor-adjacent sweep gating)

---

## Why

Hand-written report definitions for a structured workload reconstruct, by
hand and per report, facts the workload already states: which phases exist,
which loops produce per-iteration series, which labels join a metric to the
scope that emitted it. The reconstruction fails in characteristic ways —
label-join guesswork, silently implied aggregates (a bare `avg()` reading
one instance-latest sample and rendering as if it were a time-average),
phase blindness (a table filtered to one phase name renders empty for the
sibling flow), and coverage gaps that nobody notices because nothing checks
the report against the workload's shape.

The fix inverts the relationship: **the workload's own structure is the
report definition.** Phases designate their key metrics; the scenario
layout designates row anchors; a report is synthesized from those fixtures.
Explicit `report:` sections remain the escape hatch for hand-tuned figures
— and the synthesized form is expressed in exactly that grammar, so the
escape hatch is "dump and edit," not a parallel system.

## The model

1. **Every phase is meaningful.** Every execution node appears in the
   report at least through its SRD-91 outcome instruments. Zero
   designations is a valid designation.
2. **Rows are execution-graph nodes.** A table coalesces a subset of the
   execution graph onto each line. The scene/scope tree — scenario nodes,
   comprehension iterations, phase activations — is the row space; the
   SRD-77 structural labels carried by every metric instance are the join.
3. **Anchors choose the row altitude, and it can vary.** An anchor cue on
   a scenario-layout node declares "one table line per activation of this
   node." Different tables may anchor at different altitudes.
4. **Default closure: scenario-level nodes.** With no anchors declared,
   the synthesized report has one spine table whose rows are the
   scenario-level nodes active in the executed scenario — `teardown` and a
   tier loop are peers on it.
5. **Cardinality below an anchor is load-bearing.** The graph tells the
   renderer the cardinality of every sub-scope beneath an anchor. A
   designated family whose owning node activates N>1 times per row must
   have either a declared structural aggregate or a break-out — silence is
   an error, not a flatten.
6. **Break-outs are opt-in inset rows.** An anchor may request inset rows
   for each interior node activation (per-iteration, per-phase) beneath a
   row.
7. **Designation ⇒ row attachment.** Designating key metrics on a node
   attaches that node's measurables to the row of its nearest enclosing
   anchor (or the spine).

## Designations

Phase-level (op-template-level reserved for later):

```yaml
phases:
  load_increment_adaptive:
    key_metrics:
      rows:        last(result_success)
      failures:    last(result_failure)
      rows_per_s:  rate(result_success)
      insert_p99:  max(result_success_p99)
      weight:      avg(load_weight)
      weight_min:  min(load_weight)
      pressure:    avg(servo_pressure)
```

- Every entry is `column_name: agg(family)`. The aggregate is **mandatory**
  — `rows: result_success` is a parse error naming the family and listing
  the aggregate vocabulary.
- **Aggregate vocabulary (time dimension):** `min`, `max`, `avg`, `last`,
  `first`, `median`, `stddev`, `sum`, `count` — defined over the stored
  samples of one instance within the row scope's activation window, which
  under the SRD-42 amendment are last-write-wins point samples (the
  PromQL contract; `avg(load_weight)` is the average of last-written
  values, exactly what a PromQL user expects).
- **Derived measures (graph-aware):** `rate(F)` = mean delivery rate while
  active (per-window increase over the window's own `interval_ms`, averaged);
  `span()` = total active time (sum of sample intervals, max across the row's
  instances). Both ride the per-sample active-window bookkeeping
  (`F_rate` / `F_interval_ns` virtual stats), NOT first/last timestamp
  arithmetic — a phase shorter than the durable write cadence leaves one
  sample, whose interval is still exact. `delta(F)` = last − first. These
  are explicit declarations, so the no-implied rule holds.
- **Matchers and sample modes (amendment 2026-12-04, implemented).** The
  family may be followed by matchers in braces, which select among its
  series (`max(queue_depth{op="write"})`), and, for a family the session
  records, by a sample mode after a comma
  (`last(sysmon_ram_util, closing)`). A session's family has no `phase`
  label, so its designation is read over the phase by its samples' times.
  [SRD-118](118_host_measurement.md) §5.1 and §10.1 define the modes and
  the rules. A designation's matchers may not name `phase`. For such a
  family `min`, `max` and `avg` read each stored window's own least,
  greatest and mean (SRD-42, amended 2026-12-04); for a phase's own
  gauge they are over last-written values, as above.
- **A phase that runs once (amendment 2026-12-04, implemented).** Its
  designations are columns of the spine table, after the contract's. A
  column is filled in the rows of the phases that designate it. Before
  this amendment only the contract's columns were synthesized for such a
  phase and its designations were left out.
- **Structural aggregates** (across activations under one row, needed only
  when cardinality > 1): declared at the anchor, per column, from the same
  vocabulary minus order-dependent members (`last`/`first` are
  structural errors). Example: `rollup: {weight: avg, rows: sum}`.

## Anchors

```yaml
scenarios:
  stcs_adaptive:
    - ...
    - for: "part in profile_partitions('{dataset}', '{profile_pattern}')"
      anchor: tier            # one row per iteration; view named "tier"
      breakout: none          # none (default) | phases | all
      phases:
        - compaction_watch
        - scenario: tier_ingest_adaptive
        - recall_check
```

- `anchor: <view>` names the table the rows belong to. Multiple nodes may
  share a view name only if their coordinate label sets are identical
  (else: error).
- The synthesized table's row key is the anchor node's coordinate label
  (`part`, `recall_round`, …); its columns are the union of designations
  attached beneath it, prefixed on collision by phase name.
- The spine table is always synthesized; anchored sub-trees appear on the
  spine as a one-line reference to their view.

## Anchor views in explicit reports (amendment 2026-12-02, built 2026-12-30)

An anchor names a view, and a view has a coordinate label set.
Until now only the synthesized report used it. An explicit
`report:` item may now refer to a view by name, written
`@<view>`, wherever it names labels:

```yaml
scenarios:
  matrix:
    - for: 'ds in ["small", "large"], tier in ["1m", "10m"]'
      anchor: cell
      phases:
        - scenario: search_perf

report:
  defaults:
    group_by: "@cell"
```

- `@cell` stands for the coordinate labels of the view `cell`
  (`ds, tier` above), in clause order. A view no scenario node
  declares is an error when the workload is loaded, listing the
  views that exist; no session is made for it (SRD-45).
- In a table's `group_by:`, the labels become row keys, ahead of
  the keys the item already names (`group_by: @cell, conc`).
- In a plot's `series:`, they become series keys, ahead of the
  ones the plot names.
- In `split_by:` (new, tables and plots), the item is rendered
  once per distinct label tuple, each rendering titled with its
  tuple and restricted to it. Every rendering stays in the item's
  own file, as a section of its own; the files of each figure
  carry the tuple in their names (below). `split_by` takes plain
  labels as well as views.
- Wherever a view's labels are added to an item, they are also
  added to the `by (…)` list of every aggregation in that item's
  queries, and nothing else in the query changes. A table written
  for one run (`max(phase_duration{phase="load_train"})`) is
  thereby correct per cell without being rewritten. An aggregation
  written `without (…)` is left alone and must not list a view
  label; one that does is a report error. A binary operator's
  `on (…)` list is among what does not change: a query that joins
  `on` a list names the view's labels there itself.
- Nothing is grouped that did not ask. A report with no `@view`
  reference reads the whole execution, as before.
- The view's labels are present on a metric only for phases that
  ran beneath the anchor. An item that takes a view and reads a
  phase outside it (a `teardown` after the loop) has no value for
  those labels; its rows render under an empty key, and the
  report says so once per item, naming the phase.

This is the explicit-report counterpart of an anchored synthesized
table: the same label set, the same join, chosen by the author
item by item.

### Where it is written, and the cascade

| level | form |
|---|---|
| `report.defaults` (a mapping) | `group_by: "@cell"`, `series: "@cell"`, `split_by: "@cell"` |
| a group's `defaults` line | `defaults group_by=@cell series=@cell split_by=@cell` |
| a table | `group_by: @cell, conc` and `split_by: @cell` among its lines |
| a plot | `series: @cell, k` and `split_by: @cell` among its lines |

(`@` begins no plain YAML scalar, so a view in a mapping is quoted.)

These three do not cascade as a style does, where the innermost
value replaces the outer ones. They add up: the labels of the
workload's `defaults` come first, then the group's, then the
item's own, and a label named twice is kept where it first
appears. That is what lets one line at the report's root apply a
view to every table, each of which goes on naming its own keys.

- A default `group_by` reaches tables, a default `series` reaches
  plots, and a default `split_by` reaches both. None reaches a
  text block or a file scope.
- `group_by` and `series` in a `defaults` take views only. A plain
  label there is an error: an item's queries are written to group
  by the labels the item names, and a label added from outside
  would name one they do not carry.
- A view anywhere else that names labels (a table's `pivot:`) is
  an error naming the three places that take one.

### A split

- The tuples are the distinct values of the split labels over the
  series the item's own queries yield, with those labels added to
  every aggregation as above. They are rendered in natural order.
- A rendering is restricted to its tuple by a matcher for each
  label on every selector of every query of the item
  (`{ds="small", tier="1m"}`), beside the matchers the selector
  already has. Reference series (SRD-116 §12) are matched like
  any other: one declared with the view's labels appears in its
  cell, and one declared without them appears in none.
- Its heading is the item's label, then the tuple, each value
  with its label (`Sweep detail: ds=small, tier=1m`): a value
  alone, a number above all, does not say what it is a value of.
  A plot's title is the same text. A value computed in the label
  (SRD-116 §3) is computed for the tuple. In an item that takes a
  view in `group_by` or `series` and is not split, a value in the
  label is computed over the whole execution: the label heads
  every row.
- A label the item is split by is one value throughout a
  rendering and keys nothing, so it is left out of the labels the
  item's views key it by. A workload-wide `group_by: @cell` under a
  group's `split_by: @cell` therefore gives tables split by the
  cell, with no column that repeats its value.
- The renderings of one item share its figure number, which stays
  a property of the report and not of what a run recorded.
- Its files are named as the item's are (SRD-46 §"The files of a
  figure") with `__<label>_<value>` after the name or stem for
  each label of the tuple: `sweep__ds_small__tier_1m_plot.png`,
  and `sweep__ds_small__tier_1m.svg` for `as sweep.svg`. A
  character of a value that a file name does not take is written
  `_`.
- Series with no value for any split label (a phase outside the
  view) are one more rendering, under the item's label alone and
  in the item's own files, and the report says so as above. An
  item that reads nothing inside the view therefore renders as it
  would with no split. A series that has some of the split labels
  and lacks others is a tuple like any other, and its rendering
  shows `(none)` for the label it lacks.
- An item with no data renders once, unsplit, and reports no data
  as it does otherwise. A rendering with no data, beside others
  that have some, is named in a warning with its tuple, and the
  item stands: a tuple is found in any of the item's queries, and
  a paired plot may have nothing to pair in one of them.
- A split needs queries to find its tuples in: a table written in
  the older `metric=` form is refused under `split_by`, and under
  a view in `group_by`.

### With the session

The session stores the views its workload declared, under
`report_views`, and each item with the views the cascade gave it,
written as the lines above. A later `nmbrs report` with no
workload file resolves `@cell` from the session and renders the
same report.

`nmbrs report table --name` and `nmbrs report plot --name` render one
stored item directly. They apply an item's `group_by` or `series`
view. An item that is split is refused there with the command that
renders it (`nmbrs report <name>`): one item, several renderings is
the report's to lay out.

## The spine contract

The SRD-91 outcome instruments carry **contract-level default
designations** — declared here, in the instrument contract, so the spine
is not an implied aggregate: `count: last(result_success)`,
`failures: last(result_failure)`, `wall: span()`, `p99: max(result_success_p99)`.
A workload needs zero designations to get a complete, honest spine.

## Synthesis — the affine mechanism

When a report is requested for a workload with **no explicit `report:`
block**, the renderer synthesizes one: a report section in the SRD-46
grammar (groups, `table`/`plot` items, metricsql query bodies), generated
from the designations + anchors + spine contract, then fed through the
existing parse → evaluate → render pipeline. Consequences, by design:

- **Affinity.** Anything the synthesis produces is expressible by hand;
  anything hand-written uses the same machinery. `nmbrs report synth`
  (name TBD) dumps the synthesized section verbatim — the migration path
  to hand-tuning is copy, paste, edit.
- **Suppression.** A workload with an explicit `report:` block gets no
  synthesis (the dump verb still works). Mixing comes later, if ever.
- **One query language.** Synthesized bodies are ordinary metricsql over
  canonical family names and structural labels — `avg(avg_over_time(
  load_weight{phase="load_increment_adaptive"}[<span>])) by (part)` — the
  same expressions an operator would write, visible in the dump.

## Well-formedness — errors at report time

Report rendering (synthesized or explicit) validates against the workload
structure and **fails** on:

1. **Unqualified aggregate** — a designation without `agg(...)` (caught at
   workload parse), or an explicit-section query whose coalescing is not
   derivable from a declared aggregate.
2. **Unknown family** — a designation naming a family no op/phase emits.
3. **Silent flatten** — a designated family with cardinality > 1 under its
   row anchor and no declared structural aggregate or break-out.
4. **Order-dependent structural aggregate** — `last`/`first` across
   sibling activations.

Every error names the node, the family, and offers the vocabulary:
`min, max, avg, last, first, median, stddev, sum, count` (+ derived
`rate, span, delta`). No error is a warning; a report that renders is a
report whose aggregations were all chosen by a human.

## Staging

1. **Model** — parse + store `key_metrics` (phases) and `anchor`/
   `breakout` (scenario nodes); agg-qualification enforced at parse with
   the suggestion list. Unknown-family validation needs the op walk.
2. **Synthesis** — spine table + per-anchor tables from designations;
   dump verb; suppression rule.
3. **Error contract** — cardinality analysis from the scene tree;
   errors 2–4.
4. **Break-outs** — inset rows.
5. **Plots** — synthesized progression plots (paired `(progress, y)` form)
   for designations opting in (`plot: true` on a designation), after
   tables prove the model.

## Resolved prerequisites

- Gauge storage is last-write-wins (2026-08-08, SRD-42 amendment): the
  time-aggregate vocabulary operates on point samples with PromQL
  semantics, so designations need no storage coupling. Summarization is
  a query-point concern, period.

## Open questions

- Unit/scale hints on designations (`insert_p99: max(result_success_p99) as ms`)
  vs renderer auto-scaling — deferred; auto-scaling has been adequate.
- Column ordering control; per-view labels beyond the anchor coordinate.
- Whether `median`/`stddev` need sample-count floors to render honestly.
