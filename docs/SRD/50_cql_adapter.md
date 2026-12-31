# 50: CQL Adapter

The CQL adapter (`adapter=cql`) provides native Cassandra protocol
access through one of two engines.

---

## Engines

| `cqldriver=` | Engine | Build |
|---|---|---|
| `scylla` | The pure-Rust scylla driver. The default build. | no C/C++ toolchain |
| `cassandra-cpp` | The Apache Cassandra C++ driver via FFI (the vendored `cassandra-cpp` fork). Wins by default when both are linked. | `cd crates/nmbrs-adapter-cql && bash build.sh`, statically linked from a Docker-built sysroot |

The engines share everything that is not transport: configuration,
op-mode dispatch, statement-text composition, the batch rules, the
fragment dialect and plan (`nmbrs-adapter-cql/src/common`). A workload
is engine-neutral.

---

## Connection

```yaml
params:
  hosts: "127.0.0.1"
  port: "9042"
  keyspace: baselines
  consistency: LOCAL_ONE
  username: cassandra
  password: cassandra
  request_timeout_ms: "12000"
```

The adapter creates one `cass::Session`, shared across all
fibers via `Arc`. The C++ driver handles connection pooling
internally.

---

## Statement Modes

Op field names select the execution mode:

| Field Name | Mode | Use Case |
|------------|------|----------|
| `raw:` | String interpolation, direct execute | DDL, ad-hoc |
| `simple:` | Parameterized (future) | Simple queries |
| `prepared:` | Prepare once, bind per cycle | DML, queries |
| `stmt:` | Alias for prepared | Default |

### Mode Dispatch

```rust
const STMT_FIELD_NAMES: &[&str] = &["raw", "simple", "prepared", "stmt"];

// In map_op():
// 1. Find which field name is present
// 2. If "raw" or "simple" → CqlRawDispenser
// 3. If "prepared"/"stmt" with bind points → CqlPreparedDispenser
// 4. If "prepared"/"stmt" without bind points → CqlRawDispenser (DDL)
```

This dispatch is entirely adapter-specific. The core workload
model carries the field names as-is — no `stmt_type` in
`ParsedOp`.

---

## Dispensers

### Raw

Executes the statement as text. Every placeholder is rendered to text
from the op's wires each cycle.

Used for: DDL (`CREATE TABLE`, `DROP INDEX`), simple queries.

### Prepared

The statement is prepared in `map_op`, when the dispenser is built, so
no cycle pays for preparation and a statement the target refuses fails
before the first cycle. Each `?` is bound by position from the wire of
its name, through a binder chosen from the type the target reports for
that parameter. The parameter types are also checked against the
wires' declared types at construction (polydat's binder verification);
a bind point may carry an assertion (`{name:*}`, `{name:<type>}`) that
overrides the target's type for that check.

### Statement text

Both engines compose a prepared statement's text the same way
(`common::statement_text`). For each `{name}` placeholder:

- **Structural.** The name holds one value for the whole phase
  activation (a workload param, an iteration variable, a constant):
  its value is written into the text. CQL takes no `?` for a keyspace,
  a table, an option value or a column list.
- **Per cycle.** Otherwise the placeholder becomes `?` and its name is
  remembered in marker order. A quoted placeholder (`'{id}'`) loses
  its quotes, since a marker stands for the whole literal.

A coordinate (a cursor's ordinal, a scope's input) is never structural,
whatever value the kernel holds for it when the statement is built.

### Batch

A `prepared:` op with `batch:` (a row count) or `max_batch_size:` (a
byte budget) binds one prepared statement once per row into CQL
batches. One invocation reads a stanza of rows by moving its own
kernel from row to row and pulling the op's bind points at each
(SRD-68). Moving to a row sets the kernel's coordinate, when it has
one, and writes the row's cursor ordinals into the kernel's own
ordinal inputs (SRD 22, C5).

That reads a different row each time only for values the op's kernel
computes from its own row position. A kernel has one when it has a
coordinate or holds a cursor's ordinal input itself: a phase scope
that declares `cursor row = …`, or a scope below it whose body reads
`row.ordinal`. An op with a scope of its own (`bindings:`, `result:`
or `evaluations:` on the op) receives its phase's per-cycle values
through cells, which moving the op's kernel does not recompute. A
batched op that binds such a value, or whose kernel has no row
position, is refused when it is built (`common::batch_rows`): its
per-cycle bindings belong at the phase, and the op takes none of its
own.

### Retries

A failed statement is retried by the runtime (the op's `tries`) only
when the engine reports the error as transient and the statement is
safe to repeat (not a conditional write). Transient means a request or
coordinator timeout, an overloaded node, or too few live replicas.
Each engine classifies from what its driver gives it: the scylla
engine from the driver's typed error, the cassandra-cpp engine from
the driver's error code name and message.

### Fragment bind points

A wire of type `fragment` at a bind point of a `prepared:` op stands
for part of the statement and is spliced, not bound (SRD-115 §4.3):

- `{record}` — a dataset's metadata record: one `?` per field, in
  layout order, each bound in the field's own type straight from the
  record. A field that holds a list, a set or a map is a `list<…>`,
  `set<…>` or `map<…, …>` column of single values; its elements are
  read from the decoded record, which only a layout with such a field
  pays for.
- `{predicate}` — a query's predicate: `field op ?` conditions. The
  forms a predicate set takes are a closed set, so the op is one
  prepared statement per form (two forms that write the same text
  share one), all prepared at construction and listed in the run's
  log with the number of queries taking each. Each cycle selects its
  statement by the predicate's form index.

The syntax comes from the dataset's structure through the adapter's
own transform (`common::fragment*`); no text crosses from the workload
or from polydat. Refused at construction, each naming the op and the
wire: a form CQL cannot say (`!=`, `OR`, a pattern match), every such
form in one error with its query count; a field with no CQL type (an
instant with nanoseconds, a collection whose element type the layout
does not state, a collection of collections); a record-borne parameter
whose type on the target differs from its field's; a type assertion
on a fragment; a fragment in a `raw:` or `simple:` statement; two
multi-form fragments in one statement; and a batch whose fragments
give it more than one statement.

A fragment is made from a forms constant in the scope of the op that
binds it. `cql_columns(forms)` and `cql_column_names(forms)` write a
record layout's column definitions and column list for the schema and
the insert.

---

## CqlResultBody

Native result type carrying typed row data:

```rust
pub struct CqlResultBody {
    pub rows: Vec<HashMap<String, serde_json::Value>>,
}
```

Rows extracted from `CassResult` via `LendingIterator`, with
column values converted to JSON types. Supports:
- `to_json()` → JSON array of row objects
- `as_any()` → downcast for native access
- `element_count()` → row count
- `get_column_i64_values(name)` → integer column extraction
- `get_column_string_values(name)` → string column extraction

---

## Vector Workload

The CQL adapter supports ANN vector search workloads with
recall measurement:

```yaml
params:
  dataset: example
  k: "100"
  concurrency: "100"

bindings: |
  input cycle: u64
  train_vector := vector_at(cycle, "{dataset}")
  query_vector := query_vector_at(cycle, "{dataset}")
  ground_truth := neighbor_indices_at(cycle, "{dataset}")

ops:
  # Schema: raw mode for DDL
  create_table:
    raw: "CREATE TABLE t (key text PRIMARY KEY, value vector<float, {dim}>)"

  # Rampup: prepared mode for inserts
  insert:
    prepared: "INSERT INTO t (key, value) VALUES ('{id}', {train_vector})"

  # Search: raw mode (string-interpolated query) with recall
  select_ann:
    prepared: "SELECT key FROM t ORDER BY value ANN OF {query_vector} LIMIT {k}"
    relevancy:
      actual: key
      expected: "{ground_truth}"
      k: 100
      functions: [recall, precision, f1]
```

Verified: recall@100 = 0.94 on the 25-dim public reference set (1.2M vectors,
Cassandra 5.0 SAI).

---

## Error Names

| Error Name | Scope | Description |
|-----------|-------|-------------|
| `cql_error` | Op | Query execution failure |
| `prepare_error` | Op | Statement preparation failure |
| `bind_error` | Op | Value binding failure |
| `missing_field` | Op | Required field not in ResolvedFields |
