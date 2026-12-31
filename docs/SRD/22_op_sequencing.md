# 22: Op Sequencing

The op sequence maps cycle numbers to op templates. It defines
the stanza structure and controls the ratio of different
operations in the workload.

---

### Design Note: Dynamic and Non-Uniform Stanzas

The current model (fixed ratio LUT, uniform stanzas) is
deterministic, efficient, and understandable. However it does not
support:

- **Dynamic op injection**: adding ops to the stanza at runtime
  based on results or conditions (e.g., "if SELECT returns empty,
  inject an INSERT")
- **Non-uniform stanzas**: stanzas that vary in structure across
  iterations (e.g., "first 1000 stanzas do setup, then switch to
  steady-state mix")
- **Conditional branching**: choosing between op paths based on
  a GK-evaluated condition

These capabilities are needed for realistic service simulation
workloads. The design should generalize the stanza contract to
allow non-uniform execution while preserving the current model as
the default (simple, deterministic) case. See
`docs/memos/05_dynamic_stanza_execution.md` for the design.

---

## Stanza Model

A **stanza** is one complete pass through all active op templates.
The stanza length is the sum of all op ratios.

```yaml
ops:
  read:                    # ratio 4 (default or explicit)
    tags: { phase: main }
    prepared: "SELECT ..."
  write:                   # ratio 1
    tags: { phase: main }
    prepared: "INSERT ..."

# Stanza length = 4 + 1 = 5 cycles
# Each stanza: 4 reads + 1 write (interleaved by sequencer)
```

### Stanza Isolation

- Capture inputs reset at stanza boundaries
- Captures flow within a stanza (op A's output feeds op B)
- Captures do NOT leak across stanza boundaries
- Each fiber processes one stanza at a time

---

## Cycle-to-Template Mapping

`OpSequence` maps cycle numbers to template indices via a
precomputed lookup table (LUT). O(1) per cycle.

```rust
pub struct OpSequence {
    templates: Vec<ParsedOp>,
    lut: Vec<usize>,  // cycle % lut.len() → template index
}

impl OpSequence {
    pub fn get_with_index(&self, cycle: u64) -> (usize, &ParsedOp) {
        let idx = self.lut[(cycle % self.lut.len() as u64) as usize];
        (idx, &self.templates[idx])
    }

    pub fn stanza_length(&self) -> usize {
        self.lut.len()
    }
}
```

---

## Sequencer Types

### Bucket (default)

Interleaved distribution. With ratios 3:1 (read:write):

```
R R R W R R R W R R R W ...
```

Distributes ops as evenly as possible across the stanza.

### Interval

Similar to bucket but with fractional positioning. Produces
slightly different interleaving patterns for non-power-of-two
ratios.

### Concat

Sequential blocks. Same 3:1 ratio:

```
R R R W W R R R W W ...
```

All reads, then all writes, per stanza. Useful when operation
order within a stanza matters (e.g., setup then verify).

---

## Default Cycles

When `cycles` is not specified on CLI or in workload params:

1. Check workload params for `cycles` key
2. Default to one stanza length (sum of all op ratios)

One stanza ensures every op template executes at least once.

---

## Tag Filtering

Before sequencing, ops are filtered by tag expressions:

```
tags=phase:rampup         → only ops with phase=rampup
tags=phase:main,type:read → ops matching BOTH conditions
```

After filtering, only the matching ops form the op sequence.
This is how workloads define separate phases (schema, rampup,
search) in a single YAML file, selected at runtime.

Filtered ops retain their original ratios. A 4:1 read:write
workload filtered to `type:read` produces a sequence of all
reads with no writes.

---

## Phased Execution

A workload can define multiple **phases** — sequential execution
stages with independent cycle counts, concurrency, and op sets.
Phases share a single compiled Polydat program.

### YAML Structure

```yaml
params:
  dataset: example

bindings: |
  input cycle: u64
  train_count := vector_count("{dataset}")
  dim := vector_dim("{dataset}")

scenarios:
  default:
    - schema
    - rampup
    - search

phases:
  schema:
    cycles: 1
    concurrency: 1
    ops:
      create_table:
        raw: "CREATE TABLE IF NOT EXISTS ..."

  rampup:
    cycles: "{train_count}"
    concurrency: 100
    ops:
      insert:
        stmt: "INSERT INTO t (id, vec) VALUES ({{row}}, {base_vec})"

  search:
    cycles: 10000
    concurrency: 50
    rate: 5000
    ops:
      ann_query:
        stmt: "SELECT id FROM t ORDER BY vec ANN OF {query_vec} LIMIT 100"
```

### Scenarios

A scenario is a named ordered list of phase names:

```yaml
scenarios:
  default:    [schema, rampup, search]
  quick:      [schema, rampup_small]
```

CLI: `nmbrs run workload.yaml scenario=quick`. Default is
`default`. If no `scenarios:` section exists, all phases run
in YAML definition order.

### Phase Fields

| Field | Type                       | Default | Description |
|-------|----------------------------|---------|-------------|
| `cycles` | u64 or `"{polydat_const}"` | stanza length | Total stanzas to execute |
| `concurrency` | usize                      | 1 | Async fibers |
| `rate` | f64                        | unlimited | Ops/sec rate limit |
| `adapter` | string                     | inherited from CLI | Override adapter |
| `errors` | string                     | `".*:warn,counter"` | Error routing spec |
| `tags` | string                     | — | Tag filter to select from top-level ops |
| `ops` | map                        | — | Inline ops for this phase |

Phases can define ops **inline** or select from top-level ops
via **tag filter**. Inline ops take precedence.

### Polydat Program Sharing

All phases share one compiled Polydat program. Benefits:
- Dataset handles loaded once
- Constant folding computed once
- Output namespace unified across phases
- Polydat config expressions (`cycles: "{train_count}"`) resolve
  from the shared program's folded constants

### Execution Model

```
for phase_name in scenario:
    phase = phases[phase_name]
    ops = resolve_ops(phase)        // inline or tag-filtered
    config = ActivityConfig { cycles, concurrency, rate, ... }
    activity = Activity::new(config, ops)
    activity.run_with_driver(adapter, program.clone()).await
    // blocks until phase completes
```

Each phase runs to completion before the next starts. Each
phase gets its own fiber pool, cycle counter, and rate limiter.

### Stanza Isolation Across Phases

Capture inputs reset at stanza boundaries within a phase.
Between phases, all state resets — each phase starts with
fresh fiber builders from the shared program.

### Backward Compatibility

Workloads without `phases:` or `scenarios:` run as a single
implicit phase with all ops — identical to the non-phased model.

---

## Cursor-Driven Sequencing

When a phase declares `cursor` bindings in its Polydat graph, the
sequencing model shifts from counter-driven to cursor-driven:

- **Phase extent** is determined by cursor exhaustion, not `cycles:`
- **Cycle counter** is replaced by cursor ordinals (the driving
  cursor's; amendment 2026-12-15, C4)
- **LUT dispatch** is preserved when `ratio:` is present on ops
- **Stanza scheduling** becomes one of several strategies:
  - **LUT/Bucket**: classic weighted ratios (when `ratio:` present)
  - **Sequential**: declaration order (for capture dependency chains)
  - **Cursor-driven**: one cursor advance per dispatch

The executor infers the scheduler from the op configuration.
No user configuration needed.

### Cursors Provenance Tracing

At phase setup, the executor builds a `Cursors` instance by
tracing Polydat provenance from the op template's referenced fields
back to root cursor nodes. Each cursor target is a `DataSource`
reader paired with its Polydat input index. Only cursors whose
ordinals transitively feed the requested output fields are
advanced on each iteration. This means:

- A phase with two cursors (e.g., `base` and `queries`) where
  an op only uses `base`-derived fields will only advance the
  `base` cursor per cycle.
- Phase completion occurs when any targeted cursor is exhausted.

### Amendment 2026-12-15: how a cursor's ordinal reaches the program

**Status:** design, polydat 0.15+. Supersedes the implicit behavior
described below under "What it replaces".

**C1 — A cursor is read through its projections.** `cursor q = …`
declares the wires `q.ordinal` (`q__ordinal`), `q.partitions`, and,
for a cursor declared `over` a partition, `q.cursor` and its
members. The bare name `q` is not a value: polydat refuses it as an
unknown wire (SRD 10, amendment 2026-12-15). Every workload and
document reads `q.ordinal`.

**C2 — The ordinal comes from the cursor's source.** The source the
executor builds for a cursor (its `DataSourceFactory`: a range, or
an extending `until_*` kind, narrowed by the partition the cursor is
declared `over`, SRD 71) is the only authority for the cursor's
position. Each item the source yields carries the ordinal; the
runtime writes that ordinal into the cursor's own `q__ordinal`
input, on every kernel of the fiber that declares the cursor (the
phase's main kernel and each per-op kernel), before the item's
cycle is dispatched. A `range(start, end)` cursor's source walks
`[start, end)`, and an `over` partition narrows that range, offset
by `start`: the range is the cursor schema's `[start, end)` when
polydat's build knew both bounds, and the bounds pulled at phase setup
otherwise. Nothing else writes an ordinal input: the cycle
counter is never copied into one, and a cursor whose source did not
yield the item is not written.

**C3 — One source per targeted cursor.** A cursor is *targeted* when
its ordinal feeds a field any op template of the phase reads
(provenance, as above). The executor builds one source per targeted
cursor, each from its own schema — extent, `over` narrowing, policy
kind. Every dispatch advances every targeted cursor by one item; the
phase is complete when the first targeted cursor is exhausted. A
cursor declared but not targeted is not advanced and its ordinal is
not written: by definition no field an op reads depends on it.
*Fields an op reads* are the outputs of the program the op's kernel
is bound from (an op-template program keeps exactly the outputs its
op reads; an op bound against the phase program reads the phase's).

**C4 — The dispatch cycle is the driving cursor's ordinal.** The
*driving* cursor is the first targeted cursor in declaration order,
or, in a phase that declares cursors none of whose ordinals an op
reads, the first declared cursor: its extent still bounds the phase.
Its source's reservation (a stanza-stride run of ordinals, shared
across fibers) is the phase's cycle sequence: stanza and LUT
template mapping, `cycles_total`, checkpoint progress, and the
coordinate the kernels are positioned at all use the
driving cursor's ordinal, as they do today for the one cursor a
phase is built with. Under partition narrowing that ordinal is
absolute (`cursor=100..200` dispatches cycles 100–199). The other
targeted cursors advance alongside it, one item per dispatch, and
reach the program only through their own ordinal inputs (C2).

**C5 — Batched rows inject their own items.** A batched op (SRD
below, "Batching") takes several rows from the reserved run; each
row's values are resolved with that row's item injected (C2), not
with the batch's first cycle. Advancing the wires per row
(`WireSource::advance`) positions the coordinate *and* writes the
driving cursor's ordinal for the row; another targeted cursor's
ordinal for the row comes from its own source item (C3), reserved
for the op's whole run before it executes. A run another targeted
cursor cannot fill is truncated to the rows it can: that cursor is
exhausted, so the phase completes after it.

**What it replaces.** Through polydat 0.14 the runtime built a
source for the phase's first cursor only and put each item's
ordinal as the program's first coordinate. No ordinal input was
written: `q.ordinal` read `0`. Workloads read the cursor by its bare
name, which polydat 0.14 compiled to a separately *inferred*
coordinate input — the cycle — so they saw the driving cursor's
ordinal by accident, and a second cursor never had a source at all.

**Implementation.** C1–C5 land together: the executor builds one
source per targeted cursor (`cursor_sources`), the first driving the
phase's reservation; each fiber holds a reader of every other
targeted cursor's source, reserves the op's run from each before it
executes, and the fiber writes every cursor's ordinal by name into
each of its kernels that declares the cursor's ordinal input, per
dispatch and per batched row. A phase-poll rewind (SRD 75) rewinds
every targeted cursor's source.

### Batching

Op templates can accumulate multiple rows per execute call,
submitted as a single CQL BATCH (or equivalent for other
adapters). Two fill strategies are available, controlled by
op-template-level params:

| Param | Type | Effect |
|-------|------|--------|
| `batch` | integer | Fixed row count per batch |
| `max_batch_size` | byte string (e.g. `64KB`, `1MB`) | Fill to byte target; falls back to 1000-row cap |
| `batchtype` | `logged` \| `unlogged` \| `counter` | CQL batch type (defaults to `unlogged`) |

When both `batch` and `max_batch_size` are present, the byte
target drives fill and `batch` caps the row count.

Examples:

```yaml
ops:
  # Fixed row count — exactly 8 rows per batch.
  insert:
    batch: 8
    batchtype: unlogged
    prepared: "INSERT INTO t (id, vec) VALUES ({id}, {vec})"

  # Byte target — fill each batch to ~64KB regardless of row size.
  # Row count varies by vector dimension.
  insert_variable:
    max_batch_size: 64KB
    batchtype: unlogged
    prepared: "INSERT INTO t (id, vec) VALUES ({id}, {vec})"

  # Combined — byte target, but never more than 200 rows.
  insert_capped:
    batch: 200
    max_batch_size: 128KB
    prepared: "INSERT INTO t (id, vec) VALUES ({id}, {vec})"
```

#### Budget-fill mechanics

`max_batch_size` uses the first row's measured size as a
predictor for remaining rows. Because all rows in a batch come
from the same op template with sequential cursor offsets, row
sizes are consistent — no peek or double-buffering is needed.

```
1. Resolve row 0 at base cursor offset
2. Measure first_size = sum of Value wire sizes
3. rows_to_fill = max(1, target_bytes / first_size)
4. Cap: total = min(rows_to_fill, max_rows)
5. Resolve rows 1..total at consecutive offsets
```

The first row is always committed to the batch, even if it
alone exceeds `max_batch_size`. This guarantees forward
progress for oversized rows.

#### Implementation

Per-op-template artifacts are built once at activity setup and
cached (no per-cycle reconstruction):

- `BindPlan` — memoized name → Polydat output index map
- `BatchConfig` — parsed `batch` / `max_batch_size` / `max_rows`

Per-cycle resolution invokes `BindPlan::pull_to_budget(...)`
or `BindPlan::pull_range(...)` depending on the configured
strategy. Both methods pull typed `Value` tuples via indexed
GK access — no string rendering, no name lookups on the hot
path.

The adapter receives these tuples via
`ResolvedFields::batch_fields` — one `ResolvedFieldSet` per
row. `CqlBatchDispenser` iterates `batch_fields`, binds typed
values per row using prepared-statement metadata, and
executes the full batch in one driver call. Per-row latency
is amortized from batch latency for throughput reporting.
