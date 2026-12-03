# SRD-108 — Blueprint/Implementation Op Composition

Status: IMPLEMENTED. Coverage: `crates/nmbrs-workload/src/implements.rs`
unit tests (binder rules), `crates/nmbrs/tests/tag_composition.rs` (Part
A e2e), `crates/nmbrs/tests/implements_binding.rs` (Part B e2e — both
invocation forms, unbound-slot load error, target mismatch). Two
composition forms for binding a **blueprint** — a
protocol-agnostic workload carrying phases with concurrency,
extents, stop conditions, metrics, provenance classes, and op
*placeholders* — to physical op implementations, without the
blueprint knowing the protocol. "Blueprint" is the term of art
throughout: the fully specified, driver-independent form of a
testing method, awaiting realization by an implementation.

## The invariant that shapes everything

Binding is a **load-time** operation. Both forms below resolve
fully during workload parse, and the interface's type proof lands
during pre-map **synthesis** — the same place every wire is
type-checked today (op-template kernel compilation, auto-extern,
port types). The execution tree the walker receives is exactly as
resolved and type-safe as it is now; nothing about polydat kernel
composition changes, and no check moves into a runtime critical
section.

## Part A — tag-contract composition (ad-hoc form)

SRD-20 documents that a phase declares "inline ops or a tag
filter to select from blocks"; the selector half was never
implemented (a selector-only phase panicked at dispatch with
"must have at least one op"). This SRD completes it:

- A phase with **no inline ops** and a `tags:` selector resolves
  its ops at parse time (Stage 6.5, after the op pool is
  assembled and auto-tagged) by applying the existing
  `TagFilter` grammar to the merged document's top-level and
  block ops. Selected ops are cloned onto the phase, gaining the
  `phase` auto-tag their inline siblings get.
- A selector that matches **nothing** is a load error naming the
  phase and the filter — never a runtime panic. (The dispatch
  panic becomes a structured error regardless, as a backstop.)
- A phase with BOTH inline ops and a selector is rejected at
  load — a phase has exactly one source of ops
  (never-ignore-silently).

Composition then rides `extends:` unchanged: the blueprint
declares selector-only phases (`tags: "role:load"`); an
implementation workload extends it and contributes blocks of
protocol ops tagged to match. The contract is implicit — tag
strings and wire names — which is exactly what makes this the
ad-hoc form: quick to wire, weakly checked (unmatched selector =
load error; a missing yielded wire surfaces at synthesis as an
ordinary unresolved-wire error).

## Part B — typed interface binding (`abstract:` / `implements:`)

### Vocabulary

The blueprint declares op **slots** — ops whose body is an
interface instead of adapter fields:

```yaml
phases:
  probe:
    cycles: "{query_count}"
    concurrency: "{query_concurrency}"
    ops:
      search:
        abstract:
          needs:              # wires the blueprint scope GUARANTEES
            query_vector: vec_f32
            suite_k: u64
          yields:             # wires the implementation MUST deliver
            key: str          # relevancy scoring reads `key`
```

An implementation workload names its blueprint and provides
concrete bodies keyed by `<phase>.<op>` slot coordinates, using
the ordinary phase/op shape (inside `phases:` only op-level
content is legal — phase scaffolding belongs to the blueprint;
the implementation's own `scenarios:` and `report:` are covered
below):

```yaml
implements: vector_suite_blueprint

phases:
  probe:
    ops:
      search:
        prepared: |
          SELECT key FROM {keyspace}.{table}
          ORDER BY value ANN OF {query_vector} LIMIT {suite_k}
        captures: "[@key]"
```

### Binding semantics (parse time)

- Invocation forms, both supported:
  - `workload=<impl>` — the impl's `implements:` pulls the
    blueprint (resolved local-first, then bundled catalog,
    exactly like `extends:` targets) and binds into it.
  - `workload=<blueprint> impl=<impl>` — the blueprint is the
    entry point; `impl=` names the implementation. When both
    forms are in play the impl's declared `implements:` must
    resolve to the same blueprint — a mismatch is a load error
    naming both.
- The bound op = the blueprint slot's op with the
  implementation's contribution folded in:
  - implementation **op fields** (the adapter request shape,
    `adapter:`, `captures:`) fill the slot;
  - **bindings** concatenate blueprint-first (dataset access and
    other protocol-agnostic generation stays blueprint-side);
  - any key BOTH sides declare is a load error (the blueprint
    scaffolding is authoritative; an implementation may not
    silently override `metrics:`, `evaluations:`, `condition:`,
    tags, or any other blueprint surface);
  - **params are the exception** — they follow the param
    layering rule, not the collision rule. Params are the
    system's override surface (doc → block → op cascade at
    parse, CLI last), so an implementation-side `params:` key
    the blueprint already declares RE-DEFAULTS its value: the
    same specialization the CLI performs per invocation, made
    durable in a document. This is what lets a turnkey variant
    (an extends-child of an implementation) pin dataset and
    tier-governance params for single-`workload=` invocation.
    Declaration ownership stays with the blueprint — the key is
    not re-declared, consumed-param provenance (SRD-107) and CLI
    override order are unchanged. New keys add protocol knobs,
    declared implementation-side, as before.
- Coverage is total, both directions, at load:
  - a remaining unbound `abstract` op → error naming the slot
    ("abstract op 'probe.search' unbound — pass impl= or run an
    implementing workload");
  - an implementation entry naming no blueprint slot → error;
  - an implementation phase/op carrying scaffolding fields →
    error.
- Both documents may use `extends:` chains; each side resolves
  its own chain first, then binding runs on the merged results.

### Implementation-side scenarios and reports (amendment 2026-12-02, implemented)

An implementation is also where a protocol-specific *use* of a
blueprint is written down: a matrix of datasets and sizes run
against one target, with a report shaped for it. Before this
amendment the binder took only `phases:` and `params:` from the
implementation and dropped its `scenarios:` and `report:` blocks
without a word, so such a workload needed a second blueprint file
that existed only to carry them. Both blocks are now part of the
binding.

**Scenarios: add, and include.** An implementation may declare
`scenarios:`. Each is added to the bound workload beside the
blueprint's:

```yaml
implements: vector_suite_blueprint

scenarios:
  matrix:
    - for: 'ds in ["small", "large"], tier in ["1m", "10m"]'
      anchor: cell
      phases:
        - scenario: search_perf        # a blueprint scenario
```

- An implementation scenario may include any scenario of the
  bound workload by name (`scenario: <name>`), the blueprint's or
  its own, and may name blueprint phases directly. It uses the
  ordinary scenario grammar: comprehensions, `set:`, `where:`,
  `anchor:`.
- A scenario name the blueprint already declares is a load error
  naming the scenario and both files. An implementation adds
  scenarios; it does not redefine the blueprint's. (Replacing a
  scenario is what `extends:` is for, on the blueprint's side of
  the chain.)
- The phases stay the blueprint's. An implementation scenario
  that names a phase the bound workload does not have is the same
  load error as in any workload.
- `scenario=<name>` selects among the union. The default scenario
  stays the blueprint's. An implementation's scenario is run by
  naming it (`scenario=matrix`). Declaring `default` collides
  under the rule above like any other name; there is no exception
  for it and no key that re-points the default.

**Reports: merge by group name.** An implementation may declare
`report:`. It merges into the blueprint's by the rule SRD-72
already gives `extends:`:

- a group the blueprint does not have is added, after the
  blueprint's groups;
- a group of the same name replaces the blueprint's group whole;
- `defaults` merges per key, the implementation's value winning;
- the reserved `document` key (SRD-116) merges per key the same
  way;
- a group declared with the value `none` removes the inherited
  group. An empty string is not a removal: it stays the
  empty-group warning of SRD-46.

The `none` form applies to `extends:` too, and SRD-72's `report`
row is amended to say so. It is the one documented way to drop an
inherited group in either composition.

**The bound workload is the workload.** Every command that takes
`workload=` and reads the model resolves `implements:` first and
works on the bound result: `run`, `report`, `describe`, the
dry-run levels, and tab completion. `nmbrs report workload=<impl>`
therefore lists and renders the same items, into the same
directory, as the run of that implementation did. A command that
reads an implementation file without binding it is a defect.

**Nothing else is taken.** Binding takes an implementation's op
bodies, `params:`, workload-level `bindings:` (concatenated,
blueprint first), `scenarios:` and `report:`. Any other top-level
block it declares (`status_metrics:`, `readouts:`, `wrappers:`,
`stop_when:`) is a load error naming the block, per the rule that
every input is acted on or rejected. Whether more of them should bind is
decided block by block, here, not by letting them through.

### Where each check lives

| Check | When | Mechanism |
|---|---|---|
| implementation scenario name collision, implementation report merge, unconsumed implementation blocks | load (parse) | the binder, structured errors naming the block or scenario and both files |
| slot coverage (both directions), scaffolding-field rejection, key collisions, `implements:` target identity | load (parse) | the binder, structured errors naming slot coordinates |
| `yields` names present | load (parse) | slot's bound op must declare each yield as a capture `as`-name (or a standard result wire) |
| `needs` names available | load (parse) | each need must be a declared param, workload/phase binding output, or cursor of the blueprint |
| `results` names delivered (SRD-109 Part 3) | load (parse) | slot's bound op must declare each results name as a `result:` binding LHS; a blueprint-side `result:` entry for an interface name is a collision (paths are protocol matter) |
| `needs`/`yields`/`results` TYPES | pre-map **synthesis** | when the op-template kernel compiles, every interface name that materializes as a program slot is verified against its port type (capture-only yields deliver through the wrapper stack's wire writes and hold no slot; their presence was the load-time check; `results` wires are *declared from* their interface type) — the same pass that type-checks every other wire |
| everything else (wire resolution, adapter fields) | synthesis, unchanged | normal GK compile; SRD-30 unknown-field rejection |

The interface types use the polydat DSL type vocabulary (`u64`,
`f64`, `str`, `vec_f32`, …): each is a polydat type keyword,
resolved to its port type when the workload is parsed. A name
that is not a keyword is refused there, and a spelling polydat
retired (`String`, `Str`, `Json`, `Ext`) is refused with the
keyword to write. Load-time checks are *named*
and *early*; the synthesis check is the *proof*, in the same
place it has always been.

### Authoring support — `nmbrs blueprint`

The `blueprint` command umbrella turns the typed interfaces into
scaffolding for implementation authors:

- `nmbrs blueprint list` — bundled workloads carrying unbound
  `abstract:` slots, with slot counts (candidates are text-scanned
  then actually parsed — no unverified claims).
- `nmbrs blueprint template <blueprint> [<out.yaml>]` — generate an
  implementation skeleton from the blueprint: `implements:`
  pre-set, the blueprint's declared params listed as reference
  comments, one stub op per abstract slot with its `needs` /
  `yields` / `results` contracts as guidance comments, and the
  delivery surfaces pre-wired (`capture:` entries per yield,
  `result:` path entries per results wire) with TODO markers.
  The generated file BINDS against its blueprint as-is — total
  slot coverage and every promised wire declared — so filling the
  TODOs is protocol work, not plumbing work. Existing output
  files are never overwritten.

### Reference composition — the vector suite

The FULL vector benchmarking suite ships as the reference
blueprint/implementation pair: `vector_suite_blueprint` (neutral
catalog; every scenario — traverse, capacity, load_build,
search_perf, filtered_grid, streaming, cold_warm, churn — with 24
typed abstract slots) bound by `cql/vector_suite/vector_suite_cql_impl`
(literal CQL) or a web driver library (`drivers/vendorx`). The
direct-bound monolith `cql/vector_suite/vector_suite_cql_direct` is kept as
the testing reference, and
`crates/nmbrs/tests/vector_suite_equivalence.rs` proves the pair
model-equivalent to it — same scenario trees, phase scaffolding,
op bodies, and effective params, modulo only the pair's `connect`
phase (SRD-109 session establishment).

## Part C — op templates (`op_templates:` / `uses:`)

Part B binds in one direction: the blueprint owns the phases and
declares slots at `<phase>.<op>` coordinates, and the implementation
fills them. Some protocol matter wants the other direction: a
**library of request shapes** that knows no phases, reused by any
number of workloads that own their own. An OpenAPI spec is the
motivating case — its operations are fixed request shapes, and a
workload decides which to run, how often, and with what values.

A document declares reusable op bodies under `op_templates:`, each an
ordinary op body carrying a typed `abstract:` interface of the wires
it `needs`:

```yaml
# petstore_ops.yaml (a library; see openapi-ops, SRD-109)
params:
  base_url: "http://localhost:8080/v1"
op_templates:
  getPetById:
    abstract:
      needs:
        pet_id: u64
    method: GET
    uri: "{base_url}/pets/{pet_id}"
```

A workload `extends:` the library and instantiates a template in any
op with `uses:`, qualifying its needs with ordinary bindings:

```yaml
extends: ./petstore_ops.yaml
phases:
  read:
    cycles: 10000
    ops:
      fetch:
        uses: getPetById
        bindings: |
          pet_id := mod(hash(cycle), 1000)
```

Semantics (all load time):

- Resolution is a document rewrite on the `extends:`-merged document,
  before ops are parsed: the op becomes the template's body with the
  op's own keys folded in, and `op_templates:` leaves the document.
  Everything downstream — synthesis, validation, the SRD-107 config
  digest — sees an ordinary op.
- A key both the template and the op declare is a load error (the
  request shape is fixed; qualify it, or declare a new template),
  except `params` (the op re-defaults) and `tags` (merged, the op's
  winning) — the same rules as Part B's binder.
- The instantiated op keeps the template's interface as a **bound**
  interface. Every `needs` wire must be supplied — by the op's, the
  phase's, the workload's, or the scenario tree's bindings, a
  declared workload param, or the phase's `for_each` variables — or
  loading fails naming the op, the template, the need, and its type.
  An op's own `params:` are activity settings, not wires, and supply
  nothing. The types are then proved at pre-map synthesis by the
  same `verify_op_interface` pass as Part B's slots.
- An unknown template name is a load error listing the known ones.
  `extends:` merges `op_templates:` per name, so a child can add or
  replace individual templates.
- A library runs nothing by itself: templates are not ops.

Coverage: `crates/nmbrs-workload/src/op_templates.rs` unit tests, and the
examples-verified library/workload pair in
`crates/nmbrs/examples/workloads/openapi/`.

### Provenance interaction (SRD-106/107)

Binding happens before the workload model reaches provenance, so
the bound ops are ordinary phase config: the SRD-107 config
digest covers the implementation's request shapes, and the
consumed-params closure sees the implementation's programs.
Swapping implementations re-runs idempotent prereqs (different
digest — correct: a different protocol produced different
physical state); re-running the same blueprint+impl pair skips
as usual.

## Non-goals (this SRD)

- No multi-impl mixing in one run (one `impl=`; per-phase or
  per-adapter mixing is future work if a real case demands it).
- No driver-manifest / registration layer (the web-client driver
  packaging builds ON this — separate SRD when that phase
  starts).
- No changes to `extends:` merge semantics.
