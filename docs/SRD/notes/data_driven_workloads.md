# Design Sketch: Source-Driven Workloads

> **Superseded in part (2026-12-31).** This record treats the name `cycle` as an
> input the system supplies. That treatment no longer holds: no name is an input
> by default, a scope's input is declared or inferred from the names its polydat
> source reads, and `cycle` is handled as any other name is. The rule is in
> [SRD-10 §"Names a Scope Reads"](../10_polydat_language.md#names-a-scope-reads). The text below is
> kept as it was written and is not a guide to current behaviour on this point.

## The Core Shift

Today: a counter (`cycle`) drives the workload. The Polydat graph computes values *from* the counter. The op loop iterates the counter.

Proposed: **data sources** drive the workload. The Polydat graph declares sources. The op loop **pulls** from sources. When sources are exhausted, the phase is done. There is no counter to configure.

## Sources as First-Class Concepts

A **source** is a named, typed sequence of values with known or unknown extent:

```yaml
bindings: |
  # Declare a source — a live sequence with its own cursor
  source vectors = dataset_vectors("example:label_00")
  
  # Pull from the source — advances the cursor
  (id, vector) := vectors.next()
```

`dataset_vectors(...)` creates a source object:
- **Extent**: 82,993 items (known from the dataset)
- **Cursor**: internal position, starts at 0, advances on each `.next()`
- **Yields**: `(ordinal, vector_data)` per item
- **Exhaustion**: `.next()` returns None when cursor reaches extent

The phase runs until the source is exhausted. No `cycles:` needed.

### Chunk Consumption and Idiomatic Exhaustion

Sources support both single and chunk reads. The return types use idiomatic Rust to make exhaustion explicit:

```rust
/// A single item from a source.
trait DataSource: Send + Sync {
    /// Pull the next item. Returns `None` when exhausted.
    fn next(&mut self) -> Option<SourceItem>;

    /// Pull up to `limit` items. Returns a vec that may be shorter
    /// than `limit` if fewer items remain. Returns an empty vec
    /// ONLY when the source is truly exhausted — never a partial
    /// short-read that could be confused with EOD.
    fn next_chunk(&mut self, limit: usize) -> Vec<SourceItem>;

    /// Known extent, if finite. `None` for infinite sources.
    fn extent(&self) -> Option<u64>;

    /// Items consumed so far (for progress reporting).
    fn consumed(&self) -> u64;
}
```

`next()` returns `Option<SourceItem>` — `None` is unambiguous EOD. `next_chunk(10)` returns a `Vec` of 1–10 items, or empty only on true exhaustion. This is important for batch filling: the dispenser calls `next_chunk(budget_remaining)` and always gets a usable chunk or a definitive end signal.

## Sources in the Polydat Graph

Sources are Polydat nodes with **state**. Unlike pure functions (`hash(cycle)` is stateless), a source has a cursor that advances:

```
dataset_vectors("example:label_00")
  ├─ extent: 82993
  ├─ cursor: 0 → 1 → 2 → ... → 82992 → exhausted
  └─ yields: (u64, Vec<f32>) per pull
```

The Polydat graph exposes sources as **coordinate providers**. Today, `input cycle: u64` declares one coordinate. With sources:

```yaml
bindings: |
  # The source provides the coordinate, not a counter
  source base = dataset_source("example:label_00", "base")
  
  # These bindings pull from the source's current position
  id := format_u64(base.ordinal, 10)
  train_vector := base.vector
```

`base.ordinal` and `base.vector` are projections of the source's current yield. The source advances once per op dispatch. The graph evaluates with the source's current values.

## Op Construction Pulls from Sources

The executor doesn't iterate a counter. It pulls from sources:

```
loop {
    let item = source.next();    // advance the cursor
    if item.is_none() { break; } // source exhausted → phase done
    
    let fields = polydat.eval(item);  // Polydat graph evaluates with source values
    dispenser.execute(fields);    // adapter builds and sends the op
}
```

For **batching**, the dispenser pulls multiple items:

```
loop {
    let mut batch_items = Vec::new();
    let mut batch_bytes = 0;
    
    while batch_bytes < MAX_BATCH_BYTES {
        let Some(item) = source.next() else { break };
        let fields = polydat.eval(item);
        let stmt = render_statement(fields);
        batch_bytes += stmt.len();
        batch_items.push(stmt);
    }
    
    if batch_items.is_empty() { break; }
    adapter.execute_batch(batch_items);  // send whatever we collected
}
```

The batch fills **dynamically** — it doesn't know how many items fit until it tries. A batch of 128-dim vectors holds ~8 rows before hitting the 5KB limit. A batch of tiny key-value pairs holds 200. The dispenser doesn't need to be told the batch size — it fills to the budget.

## The Dispenser Sees the Source

Today: the dispenser receives `ResolvedFields` (pre-computed strings and values). It's a passive consumer.

Proposed: the dispenser has access to the **source** and can pull incrementally:

```rust
trait OpDispenser {
    fn execute(
        &self,
        source: &mut dyn DataSource,
        polydat: &mut GkEvaluator,
    ) -> Result<OpResult, ExecutionError>;
}
```

The CQL batch dispenser:

```rust
fn execute(&self, source: &mut dyn DataSource, polydat: &mut GkEvaluator) -> ... {
    let mut batch = session.batch(BatchType::UNLOGGED);
    let mut byte_budget = self.max_batch_bytes;  // e.g., 4096
    let mut rows = 0;
    
    while byte_budget > 0 {
        let Some(item) = source.next() else { break };
        let fields = polydat.eval(item);
        let stmt_text = fields.render_statement(&self.template);
        byte_budget -= stmt_text.len();
        batch.add_statement(session.statement(&stmt_text));
        rows += 1;
    }
    
    session.execute_batch(&batch).await?;
    self.rows_total.fetch_add(rows, Relaxed);
    Ok(OpResult::default())
}
```

The dispenser **drives the source**. It decides how many items to pull based on the transport constraint (byte budget, max statements, etc.). The batch sizes itself dynamically.

## Source Types

Sources aren't just datasets. Any iterable concept is a source:

```yaml
bindings: |
  # Dataset source — finite, known extent
  source base = dataset_source("example:label_00", "base")
  
  # Range source — finite, synthetic
  source users = range(0, 1000000)
  
  # Random source — infinite, for stress testing  
  source samples = random_range(0, 1000000)
  
  # Composite source — zips multiple sources
  source pairs = zip(users, products)
```

Each source type has:
- **Extent**: finite (82993, 1000000) or infinite (random)
- **Ordering**: sequential, shuffled, or random
- **Cursor**: tracks consumption position
- **Exhaustion**: finite sources end; infinite sources run until `duration:` or `limit:`

## Phase Completion

Without `cycles`, phase completion is determined by the source:

```yaml
phases:
  rampup:
    # No cycles: needed — the source defines the extent
    concurrency: 100
    bindings: |
      source base = dataset_source("{dataset}:{profile}", "base")
      id := format_u64(base.ordinal, 10)
      train_vector := base.vector
    ops:
      insert:
        batch: { max_bytes: 4096 }
        prepared: "INSERT INTO ... VALUES ('{id}', {train_vector})"
```

The phase runs until `base` is exhausted (82,993 items consumed). With `batch: { max_bytes: 4096 }`, each batch holds ~6-8 vectors. The runtime creates ~10K-14K batches. The user doesn't care about the batch count — they care that all vectors are loaded.

For stress tests with infinite sources:

```yaml
phases:
  stress:
    duration: 60s                     # run for 60 seconds
    # or: limit: 100000              # run 100K ops then stop
    concurrency: 50
    bindings: |
      source keys = random_range(0, 1000000)
      key := keys.value
    ops:
      read:
        prepared: "SELECT * FROM users WHERE id = {key}"
```

## Concurrency and Source Partitioning

With 100 concurrent fibers, each fiber needs its own cursor into the source. Two models:

**A. Shared source with atomic cursor** (current model, simple):
```
Source(extent=82993, cursor=AtomicU64)
  Fiber 0: pulls 0, then 100, then 200, ...
  Fiber 1: pulls 1, then 101, then 201, ...
```

**B. Partitioned source** (better cache locality):
```
Source(extent=82993)
  Fiber 0: source[0..830)
  Fiber 1: source[830..1660)
  ...
  Fiber 99: source[82170..82993)
```

>> To optimize source reader performance, there may need to be a intermediary init-time trait which means "source reader" which has all the basic details (type, default chunksize) memoized and inlined as much as possible. It can also hide any work-stealing or other cooperateive rebalancing effects.

### Source Readers: Init-Time Optimization Layer

The `DataSource` trait above is the consumption API. Behind it sits a **SourceReader** — an init-time constructed object that memoizes the source's type, default chunk size, backing data handle, and partition assignment:

```rust
/// Created once per fiber at phase init. Cheap to read from.
struct SourceReader {
    /// Backing data (mmap'd vectors, range state, etc.)
    backing: Arc<dyn SourceBacking>,
    /// This reader's partition range [start, end)
    partition: Range<u64>,
    /// Current cursor within the partition
    cursor: u64,
    /// Shared pool of partitions for work-stealing
    pool: Arc<WorkPool>,
    /// Memoized element type and default chunk size
    element_type: ElementType,
    default_chunk: usize,
}
```

At init time, the source is partitioned across fibers. Each fiber gets a `SourceReader` with its own range. The reader:
- Serves reads from its local partition (fast, contiguous)
- When its partition is exhausted, transparently steals a range from the `WorkPool`
- The `WorkPool` tracks unfinished partitions and subdivides them for stealing

>> partitioned sources are fine so long as we support transparent work stealing on exhaustion, and make any incremental processing which might have a short read from this verboten by the API.

### Work-Stealing Contract

The critical invariant: `next_chunk(n)` never returns a short chunk unless the source is **globally** exhausted. If a reader's local partition runs out mid-chunk:

1. Reader attempts to steal from `WorkPool`
2. If steal succeeds: reader gets a new partition range, continues filling the chunk
3. If steal fails (all partitions exhausted globally): returns whatever was collected — this IS the final chunk

A batch dispenser calling `next_chunk(n)` can trust that any non-empty return is a full allotment to process. An empty return means the phase is done. No ambiguity, no partial short-reads that could be mistaken for EOD.

## Batch Budget

The `batch:` directive on an op becomes a **budget**, not a count:

```yaml
ops:
  insert:
    # Budget-based batching: fill until the constraint is met
    batch:
      max_bytes: 4096               # CQL batch byte limit
      max_rows: 100                 # hard cap on statements per batch
      type: unlogged                # CQL batch type
    prepared: "INSERT INTO ... VALUES ('{id}', {train_vector})"
```

The dispenser fills incrementally:
1. Pull item from source
2. Evaluate Polydat graph → get resolved fields
3. Render statement text
4. Check byte budget: `accumulated_bytes + stmt.len() <= max_bytes`?
5. If yes: add to batch, continue
6. If no: dispatch current batch, start new one with this item
7. When source exhausted: dispatch remaining items as a final batch

This solves the "batch too large" problem automatically — the dispenser adapts to the data size without the user guessing at batch counts.

## The `source` Keyword in GK

```
source <name> = <constructor>(<args>)
```

This is a new Polydat keyword (alongside `inputs`, `init`, `shared`, `final`). It declares a stateful data source:

```yaml
bindings: |
  # Source declaration — creates a sequence with cursor
  source base = dataset_source("example:label_00", "base")
  
  # Source projections — read from current cursor position
  id := format_u64(base.ordinal, 10)
  vector := base.vector
  
  # Multiple sources can coexist
  source queries = dataset_source("example:label_00", "queries")
  query_vector := queries.vector
```

Source projections (`base.ordinal`, `base.vector`) are like struct field access. The Polydat compiler knows the source's schema (what fields it yields) from the constructor.

## Relationship to Coordinates

Today: `input cycle: u64` declares one coordinate. All nodes compute from it.

With sources: the source **replaces** the coordinate for its dependents. `base.ordinal` is the effective coordinate for `id` and `vector`. The Polydat graph wires source projections as inputs to downstream nodes.

Multiple sources in one graph means multiple independent coordinates. The executor advances each source independently, or zips them (for phases that consume from multiple facets in lockstep).

## What This Enables

1. **Self-sizing phases**: the phase knows how much data to process from the source's extent. No `cycles:` computation.

2. **Dynamic batch sizing**: the dispenser fills batches to a byte budget, adapting to data size automatically.

3. **Composable sources**: `zip(vectors, metadata)` combines two sources into one feed. `filter(queries, predicate)` filters a source.

4. **Progress from data**: the progress bar shows "82,993 / 82,993 vectors loaded" — meaningful to the user.

5. **Data-aware parallelism**: the runtime can partition sources across fibers for cache locality.

6. **Infinite workloads**: random/cycling sources for stress tests, bounded by `duration:` or `limit:`.

>> It is markedly different from the nosqlbench approach, where modeling dependent operations, for example, required a numerical alignment of a rigid set of operations and ordinal mappings. This way, data flow and provenance flow naturally through stanzas because the operations are instanced based on entity level scopes.

>> It also means, we now have a solution for making the sequence planner less rigid. There is no such requirement that we use a LUT, for example, which aligns via stride to the previous cycles concept. We will still want to iterate over cohesively defined stanzas, but now the unit of dispatch is a source allotment (or a single ordina-data tuple), and any LUT for execution would be at most an internal optimization. We need to redesign the "planner" layer of nmbrs to be flexible now and align with sources concepts squarely.

## Stanza Scheduling

The LUT-based sequencer becomes one of several **stanza schedulers** — an internal mechanism that determines which op template to dispatch next within a stanza. The scheduler is selected based on the phase configuration:

```yaml
# Classic weighted ratios — LUT scheduler (bucket/interval sequencer types)
ops:
  read:
    ratio: 5
    prepared: "SELECT ..."
  write:
    ratio: 1
    prepared: "INSERT ..."

# Source-driven single op — no scheduler needed, just iterate
ops:
  insert:
    batch: { max_bytes: 4096 }
    prepared: "INSERT ..."

# Source-driven multi-op stanza — round-robin or dependency-ordered
ops:
  insert_user:
    prepared: "INSERT INTO users ..."
  insert_order:
    prepared: "INSERT INTO orders ..."
    # depends on insert_user's captures
```

Stanza schedulers:
- **LUT/Bucket**: classic weighted ratio dispatch. Ops selected by cycle ordinal mod total weight. Used when `ratio:` appears on any op.
- **Sequential**: ops execute in declaration order within each stanza iteration. Used for dependency-chain stanzas.
- **Source-driven**: the source determines the dispatch cadence. Each pull from the source yields one stanza execution. No LUT indirection.

The scheduler is an internal optimization — the user doesn't configure it directly. The runtime infers it from the op configuration (ratios present → LUT; captures flowing → sequential; source-only → source-driven).

## Crate Sovereignty

All GK-involved API surface — the `source` keyword, `DataSource` trait, source projections, chunk consumption, and source-to-coordinate wiring — lives in the **polydat** (GK) crate. The Polydat crate defines:

- `DataSource` trait and `SourceItem` types
- `SourceReader` and `WorkPool` for partitioned consumption
- Source constructors (`dataset_source`, `range`, `random_range`)
- Source combinators (`zip`, `filter`, `sample`)
- Source projection nodes for the Polydat graph

The runtime crates (nmbrs-runtime, adapters) consume these types but don't define them. The Polydat crate maintains sovereignty over the data model — sources are a Polydat concept, not a runtime concept. The runtime asks the Polydat graph "what sources exist?" and "what is their extent?" — the Polydat crate answers authoritatively.

This means:
- `polydat` defines `DataSource`, `SourceReader`, source nodes
- `nmbrs-runtime` implements the fiber loop, work-stealing pool, and executor
- Adapters (nmbrs-adapter-cql, etc.) implement batch dispensers that consume from `DataSource`
- `nmbrs-workload` parses the `source` keyword in YAML and passes it to Polydat compilation

## Migration Path

1. **Phase 0** (now): Keep `cycles` working. Add `source` as a Polydat keyword. Implement `dataset_source()` constructor. Wire source extent into phase completion.

2. **Phase 1**: Implement budget-based batching in the CQL dispenser. The dispenser pulls from the source incrementally and fills to the byte budget.

3. **Phase 2**: Implement `over: auto` which inspects the Polydat graph for source declarations and derives the extent. `cycles` becomes a fallback/override.

4. **Phase 3**: Implement source partitioning for concurrent fibers. Add `zip`, `filter`, `sample` source combinators.

## Sketch of Runtime Flow

```
Phase setup:
  1. Compile Polydat graph → detect source declarations
  2. Instantiate sources (dataset handles, cursors, extents)
  3. Partition sources across fibers → create SourceReaders
  4. Determine phase extent from source(s) for progress reporting
  5. Select stanza scheduler (LUT if ratios, sequential if captures, source-driven otherwise)

Fiber loop (source-driven):
  loop {
      match reader.next() {
          Some(item) => {
              let fields = polydat.eval(item);
              let result = dispenser.execute(fields).await;
              record_metrics(result);
          }
          None => break,  // source exhausted (local + work-stealing)
      }
  }

Fiber loop (LUT-scheduled, mixed ops with ratios):
  loop {
      let template = scheduler.next_template();  // LUT/bucket/interval
      match reader.next() {
          Some(item) => {
              let fields = polydat.eval_for(template, item);
              let result = dispensers[template].execute(fields).await;
              record_metrics(result);
          }
          None => break,
      }
  }

Batch dispenser (budget-driven):
  fn execute(&self, reader, polydat) {
      let mut batch = new_batch();
      let mut bytes = 0;
      loop {
          match reader.next() {
              Some(item) => {
                  let fields = polydat.eval(item);
                  let stmt = render(fields);
                  if bytes + stmt.len() > self.max_bytes && !batch.is_empty() {
                      // Budget exceeded — dispatch what we have,
                      // push this item back or start new batch
                      break;
                  }
                  bytes += stmt.len();
                  batch.add(stmt);
              }
              None => break,  // source exhausted
          }
      }
      if !batch.is_empty() {
          session.execute_batch(batch).await;
          rows_total += batch.len();
      }
  }

Phase completion:
  All fibers see source exhausted → join → lifecycle flush
```

---

## Cursor Model (Refined)

The earlier sections describe sources as data providers with cursors.
This section refines the cursor semantics based on design discussion.

### Cursors Are Just Nodes

A cursor is a Polydat node that has positional state (an ordinal) and can
advance. There is no special cursor type or trait — any node can be
promoted to cursor behavior at runtime. The cursor holds a value;
advancing changes that value and invalidates its cached state.

### Advance Is Separate from Access

- **Advance**: sets the cursor to the next position, invalidates the
  cursor node's cached value (and transitively, the upstream cone of
  all downstream dependents via standard Polydat invalidation). Does NOT
  trigger recomputation.
- **Access**: pulling a value from any node triggers lazy evaluation
  through the invalidated cone — standard Polydat pull-through semantics.

Within a single dispatch, all projections from the same cursor see
the same position. No `.next` or `.current` syntax — access is always
"read the current cursor's data."

### The Ordinal Is Always an Explicit Wire

The cursor's ordinal feeds into accessor functions as an explicit
parameter — no hidden internal cursors:

```
cursor ──ordinal──► vector_at(ordinal, "example") ──► vector
                ├──► format_u64(ordinal, 10) ──► id
                └──► query_vector_at(ordinal, "example") ──► query
```

The cursor produces ordinals. Accessor functions consume them. Two
separate concerns, explicit wiring between them. Nodes that hide
their cursor position are opaque and can't be composed or zipped.

### Provenance-Driven Cursorss

**Not all cursors advance on every dispatch.** The runtime traces
backward from the fields the op template actually references, finds
the root cursor nodes in their provenance, and builds an **cursors**
that targets only those cursors.

```rust
// At phase setup (static analysis):
let cursors = polydat.cursors_for(&["id", "base_vector"]);
// traces: id → format_u64 → data.ordinal → data cursor
//         base_vector → vector_at → data.ordinal → data cursor
// cursors targets: {data cursor}
// query_vector is NOT referenced — its cursor doesn't advance

// At dispatch time:
loop {
    if !cursors.advance() { break; }  // only advances relevant cursors
    let fields = polydat.resolve(template);
    dispenser.execute(fields);
}
```

The cursors is computed once at phase setup from the Polydat provenance
graph. It's a projection: "which cursor nodes have downstream
dependents that are actually used in this scope?"

This means:
- A single Polydat definition can have cursors for base vectors AND queries
- The rampup phase's cursors targets only the base cursor
- The search phase's cursors targets only the query cursor
- Unused cursors don't advance, don't exhaust, don't cause errors

### Cardinality Is the Accessor's Concern

Cursors are cardinality-agnostic — they just hold an ordinal.
Accessor functions know their valid range:

- `vector_at(ordinal, spec)` — valid for `ordinal < vector_count(spec)`
- `query_vector_at(ordinal, spec)` — valid for `ordinal < query_count(spec)`

If the cursor advances beyond an accessor's cardinality:
- If the accessor is **not referenced** in the current scope → no problem,
  it's never evaluated
- If the accessor **is referenced** and the ordinal is out of range →
  the accessor handles it (wraps, returns None, or errors)

This is safe because the cursors only advances cursors that have
downstream dependents in the current scope. An out-of-range access
only happens if the user explicitly wires a cursor to an accessor
with a smaller cardinality — and that's their contract to manage.

### Phase Completion from Cursors Exhaustion

The phase runs until the cursors reports exhaustion — meaning at
least one of its targeted cursors has no more data. The cursors
returns `false` from `advance()` when this happens.

For batch dispensers, the cursors is passed as a handle:

```rust
fn execute_batch(polydat: &mut GkContext, cursors: &Cursors, budget: &BatchBudget) {
    let mut batch = new_batch();
    // The cursor already points at unseen data (advanced by executor)
    loop {
        let fields = polydat.resolve(template);  // lazy eval from current cursor
        batch.add(render(fields));
        if batch.bytes() > budget.max_bytes { break; }
        if !cursors.advance() { break; }  // advance — exhausted = done
    }
    execute(batch);
}
```

### Cursors API

```rust
impl GkContext {
    /// Build an cursors targeting only the cursor nodes in the
    /// provenance of the named output fields.
    fn cursors_for(&self, field_names: &[&str]) -> Cursors;
}

impl Cursors {
    /// Advance all targeted cursor nodes. Returns false if any
    /// targeted cursor is exhausted (no more data).
    fn advance(&mut self) -> bool;

    /// Known extent of the driving cursor (shortest among targeted
    /// cursors). Used for progress reporting.
    fn extent(&self) -> Option<u64>;

    /// Total advances performed so far.
    fn consumed(&self) -> u64;
}
```

### Cursor Keyword and Auto-Cursors

Three forms, same semantics — explicit, auto, and implicit:

```yaml
bindings: |
  # Explicit cursor: user names it, wires it manually
  cursor row = Cursor()
  train_vector := vector_at(row, "example:label_00")

  # Auto cursor via 'auto' keyword in the ordinal position
  train_vector := vector_at(auto, "example:label_00")
  # → creates cursor named 'train_vector_cursor' automatically

  # Implicit cursor: omit the ordinal arg entirely
  train_vector := vector_at("example:label_00")
  # → same as auto — creates 'train_vector_cursor'
```

Auto and implicit forms are sugar for the explicit form. The
compiler detects the missing cursor-eligible parameter and creates
one. The auto-cursor name is `{binding_name}_cursor`.

Function signatures declare which parameter is cursor-eligible:

```rust
ParamSpec {
    name: "ordinal",
    slot_type: SlotType::Wire,
    required: false,         // can be omitted
    cursor_eligible: true,   // omission creates auto-cursor
}
```

### Cardinality Discovery from Downstream Consumers

The cursor's extent is NOT declared on the cursor itself. It's
discovered by walking the cursor's downstream cone and asking each
consumer for its cardinality:

```
cursor row = Cursor()
vector := vector_at(row, "example:label_00")    → 82,993
meta := metadata_value_at(row, "example:label_00") → 82,993
```

At init time, Polydat walks downstream from `row`, finds `vector_at`
(cardinality 82,993) and `metadata_value_at` (cardinality 82,993).
They agree → cursor extent = 82,993.

If consumers disagree:

```
cursor row = Cursor()
vector := vector_at(row, "example:label_00")         → 82,993
query := query_vector_at(row, "example:label_00")    → 10,000
```

Compile error: *"cursor 'row' drives nodes with conflicting
cardinalities: vector_at expects 82993, query_vector_at expects
10000. Use separate cursors for different extents."*

This forces correct modeling — different cardinalities require
separate cursors, which the provenance-driven `Cursors` advances
independently per phase.

### One Polydat Definition, Multiple Phases

```yaml
bindings: |
  // Explicit cursors for different data extents
  cursor base_row = Cursor()
  cursor query_row = Cursor()

  // Base data (82,993 items)
  id := format_u64(base_row, 10)
  base_vector := vector_at(base_row, "example:label_00")

  // Query data (10,000 items)
  query_vector := query_vector_at(query_row, "example:label_00")
  ground_truth := neighbor_indices_at(query_row, "example:label_00")

phases:
  rampup:
    # Cursors traces {id, base_vector} → base_row cursor
    # Extent: 82,993 (from vector_at)
    ops:
      insert:
        prepared: "INSERT ... VALUES ('{id}', {base_vector})"

  search:
    # Cursors traces {query_vector, ground_truth} → query_row cursor
    # Extent: 10,000 (from query_vector_at)
    ops:
      select:
        prepared: "SELECT ... ORDER BY value ANN OF {query_vector} LIMIT {k}"
```

Same Polydat graph, different cursor sets per phase. The `Cursors`
object traces provenance from each phase's template fields to
discover which cursors to advance.

### Phase Limits

A `limit:` directive on a phase constrains how much of the
cursor's extent to consume, eliminating the need for separate
smoke/test phases:

```yaml
phases:
  fknn_rampup:
    limit: 100         # literal: first 100 items
    ...

  fknn_search:
    limit: "10%"       # percent of cursor extent
    ...
```

Supported forms:
- Integer: `100` — first N items
- Fraction: `0.1` — 10% of extent
- Percent: `"10%"` — same as 0.1
- Suffixed: `"2K"`, `"1M"` — parsed with K/M/B multipliers

The limit is applied at the cursor level — the source factory
creates readers with a reduced extent. The cursor node, accessor
functions, and Polydat graph are unaffected.

Smoke scenarios become simple limit overrides:

```yaml
scenarios:
  filtered_knn_smoke:
    - ...
      phases:
        - fknn_rampup:
            limit: 100
        - for_each: "k in {k_values}"
          phases:
            - fknn_search:
                limit: 10
```
