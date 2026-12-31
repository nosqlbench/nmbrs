# 18: Uniform Control Flow Primitives

How `for_each`, `do_while`, and `do_until` work as composable,
nestable control flow constructs at any level of the scenario tree.

---

## Principles

1. **A cycle's ordinal is immutable.** It is the activity-assigned
   ordinal, the identity of the work unit, and a scope reads it as
   the value of its input, under whatever name the workload gives
   that input (SRD-10 §"Names a Scope Reads"). Interior loops do not
   mutate it. All ops within a cycle's stanza are part of that
   cycle's lineage, regardless of how many loops they pass through.

2. **Loop counters are explicit.** If a loop needs an iteration
   index, it declares a named `counter` variable. This is a GK
   scope value — visible to all children via the standard scope
   composition mechanism (auto-externs, `shared`/`final`).

3. **Three constructs, one shape.** `for_each`, `do_while`, and
   `do_until` are all tree nodes that wrap children. They differ
   only in termination logic:
   - `for_each` — pre-resolved value list, iterate all
   - `do_while` — evaluate condition after each iteration, continue while true
   - `do_until` — evaluate condition after each iteration, stop when true

4. **Nestable to arbitrary depth.** Any construct can contain any
   other construct. A `for_each` can contain a `do_until` which
   contains another `for_each`. The execution plan is flattened
   recursively.

5. **Uniform at all levels.** The same constructs work at:
   - Scenario level (wrapping phases)
   - Phase level (on the phase's `for_each` field)
   - Op level (future: wrapping individual ops within a stanza)
   The Polydat scope model (SRD 13c) handles variable resolution
   at every level.

---

## Cycle Identity and Data Lineage

A cycle is the fundamental unit of work in an activity. When a
cycle spawns additional operations through loop constructs, those
operations are part of the same cycle's **causal lineage**:

```
cycle 42 → stanza ops → [do_until loop → op A, op B] → op C
```

All of op A, op B (across loop iterations), and op C share
cycle 42. The loop counter is a separate variable — it doesn't
replace or shadow the scope's input.

If an inner op needs a unique ordinal (e.g., for deterministic
data generation within a loop), it derives it from the loop
counter variable combined with the scope's input, here one named
`turn`:

```
inner_id := hash(turn + attempt * 1000000)
```

This preserves determinism: same cycle + same attempt = same result.

---

## Syntax

### for_each (scenario level)

> **Ownership note:** `for_each` is a YAML-level surface that
> desugars to polydat comprehension constructors per polydat
> spec §3 + §8. The runtime variants below (`ForEach`,
> `ForCombinations`, `ForEachUnion`) are this SRD's terms for
> what shape the resulting polydat AST has — they are not
> three distinct types but three patterns in the polydat
> algebra:
>
> - `ForEach` → polydat `clause(var, source)` (polydat spec §3.1)
> - `ForCombinations` → polydat multi-axis `cartesian` (polydat spec §3.2)
> - `ForEachUnion` → polydat `union` of cartesians (polydat spec §3.4 + §8.4)
>
> What each shape *means* (its tuple sequence, cardinality,
> footprint) is owned by the polydat spec; this SRD describes
> only the YAML-to-shape detection rules.

`for_each` accepts six syntactic shapes that collapse to three
polydat AST patterns — `ForEach` (one var, single value list),
`ForCombinations` (cartesian over distinct vars), and
`ForEachUnion` (union of cartesians). The shape is auto-
detected from the YAML structure plus the variable-name reuse
pattern; see §"Detection rule" below.

#### Form 1 — single var (string)

```yaml
- for_each: "profile in matching_profiles('{dataset}', '{prefix}')"
  phases:
    - drop_table
    - create_table
```

One variable, one value list. The simplest form.

#### Form 2 — multi-var inline (string, distinct vars)

```yaml
- for_each: "profile in {profiles}, k in {k_values}"
  phases:
    - search
```

Cartesian product of distinct vars. Equivalent to nested
`for_each`s in iteration order, but flatter syntactically.

#### Form 3 — multi-var array (list of single-clause strings, distinct vars)

```yaml
- for_each:
    - "profile in {profiles}"
    - "k in {k_values}"
  phases:
    - search
```

Identical semantics to Form 2 — cartesian over distinct vars.
Use when individual specs are long enough that the inline form
hurts readability.

#### Form 4 — multi-var array, single entry (multi-clause)

```yaml
- for_each:
    - "profile in {profiles}, k in {k_values}, limit in {limits}"
  phases:
    - search
```

A single multi-clause sub-space — equivalent to Form 2 with
the same clauses inlined. Most useful as a starting shape that
can grow into Form 6 by adding more entries.

#### Form 5 — repeated var (union by clause grouping)

```yaml
- for_each: "x in 1, x in 2, x in 3"
  phases: [step]
```

```yaml
- for_each:
    - "x in 1"
    - "x in 2"
    - "x in 3"
  phases: [step]
```

When the *same* variable name appears in multiple positions,
each position is its own single-var sub-space and the iteration
enumerates the union. The two forms above are equivalent and
both produce three iterations: x=1, x=2, x=3. (This is also
equivalent to `for_each: "x in 1,2,3"` in the simple case;
it's most useful when the values come from different sources.)

#### Form 6 — multi-var array with repeated vars across entries (the main use case)

```yaml
- for_each:
    - "index_state in building, k in 10,  limit in 10,20,30"
    - "index_state in building, k in 100, limit in 100,200,300"
  phases:
    - ann_query
```

Each list entry is its own multi-dim Cartesian sub-space; the
iteration enumerates the **concatenation** of those products.
Variable names typically repeat across entries so children
see a uniform binding shape.

Use this when only certain combinations of multiple dimensions
are valid — e.g. `k=10` only makes sense paired with limits in
one range while `k=100` needs a different range. The full
Cartesian k×limit would visit invalid corners; the union form
skips them by construction.

The example above produces 6 tuples
(`{(k=10, limit=10), (k=10, limit=20), (k=10, limit=30),
(k=100, limit=100), (k=100, limit=200), (k=100, limit=300)}`)
instead of the 12 tuples a Cartesian k×limit would generate.

### Detection rule

The parser collects every `(var, expr)` pair across the spec
(string clauses or array entries become structural sub-spaces).
The detection produces a polydat AST per polydat spec §3 + §8;
the rules below say which polydat constructor the parser emits.

- **No variable name appears more than once** ⇒ polydat
  `cartesian` (multiple clauses) or `clause` (single pair);
  see polydat spec §3.1, §3.2, §8.1.
- **Any variable name appears more than once** ⇒ polydat
  `union` of cartesians, with structural sub-spaces preserved
  (one sub-space per top-level clause for string form; one
  per array entry for array form); see polydat spec §3.4 +
  §8.4 (inferred union as a parser convenience).

The clause splitter respects parens, brackets, braces, and
recognizes a clause boundary only when a top-level comma is
followed by `<ident> in `. This means values containing commas
(`limit in 10,20,30`) and function calls
(`matching_profiles('a', 'b')`) survive the split correctly.

### Empty iteration sources

A `for_each` whose expression resolves to zero values, a
`for_combinations` dimension that resolves to zero values, or a
`for_each_union` sub-space whose Cartesian product is empty —
all produce zero iterations of their children.

| Mode | Behavior |
|------|----------|
| Default | Warning to stderr / session log, naming the offending dimension and (for `for_each_union`) which sub-space (`N/M`) collapsed. Run continues with the other sub-spaces. |
| `--strict` | Hard error — fails the run with the same diagnostic, before any of that sub-space's children execute. |

This is sometimes intentional — toggling a sub-space off by
setting one of its dimensions to an empty value list — and
sometimes a workload-config error (typo, missing parameter,
filter that didn't match anything). The default-mode warning
gives operators visibility either way; `--strict` is the
correct setting for CI / production where silent zero
iteration is unacceptable. See SRD-15 §"Empty Iteration
Sources" for the canonical contract.

### Comparison: cartesian vs. union

For a workload with two dimensions, three values each:

| Form | Iterations |
|---|---|
| `for_combinations: { x: "1,2,3", y: "a,b,c" }` | 9 (3×3 Cartesian) |
| `for_each: ["x in 1, y in a", "x in 2, y in b", "x in 3, y in c"]` | 3 (union — three matched pairs) |

Pick `for_combinations` (or distinct-var `for_each`) when every
combination is meaningful. Pick the union form when the valid
combinations are a sparse subset of the full Cartesian product.

### do_while (scenario level)

```yaml
scenarios:
  default:
    - do_while: "remaining_profiles > 0"
      counter: batch
      phases:
        - process_batch
```

### do_until (scenario level)

```yaml
scenarios:
  default:
    - load_data
    - do_until: "empty"
      counter: attempt
      phases:
        - await_compaction
```

### bindings: (scenario level) and the set: sugar form

`bindings:` is a scenario-tree node that publishes Polydat matter
over its `phases:` subtree. It's the canonical way to layer
scope-local bindings between an enclosing scenario context and
a leaf phase — workload-param shadowing, derived expressions
spanning a subtree, shared cells, or any other Polydat construct
the grammar accepts.

`set:` is the convenience sugar form for the workload-param
override case. The two forms produce the same internal model
(`ScenarioNode::Bindings { source, children }`) — `set:` just
spares the author the GK-syntax boilerplate when the body is
"declare a few names with literal values."

#### Long form

```yaml
scenarios:
  noisy_search:
    - bindings: |
        init mode = "verbose"
        init batch_size = 1000
      phases:
        - search
```

The `source:` body is Polydat matter, compiled by the standard
synthesizer that builds phase-level `bindings:` scopes. The
modifier choice (`init`, `final`, no-modifier, `shared`,
`volatile`) follows the standard SRD-11 §"Three Evaluation
Lifecycles" rules:

- `init NAME = expr` — evaluated **once per scope activation**
  after materialize-wiring populates extern slots, then fixed
  for the scope's lifetime. RHS may reference other in-scope
  names (workload params, outer iter-vars, parent bindings)
  via `{name}` interpolation or bare-identifier reads.
- `final NAME := expr` — evaluated at compile time by the
  const folder. RHS must be const-foldable end-to-end. Use
  for true compile-time constants where no chain-resolved
  inputs are needed.
- `NAME := expr` — per-cycle evaluation, the default cycle-
  binding form.
- `shared NAME := expr` — SharedCell-backed, cross-kernel
  mutable, see SRD-16 §"Mutability Rules: Shared Mutable".

The `init` modifier is the right choice for the typical
"shadow this param for this subtree" case because the RHS may
reference upstream chain values (`init mode = "{mode}_bulk"`)
that don't exist as compile-time constants but are populated
during materialize-wiring at scope activation.

#### Sugar form: set:

```yaml
scenarios:
  noisy_search:
    - set: { mode: verbose, batch_size: 1000 }
      phases:
        - search
```

The parser desugars `set: { name: value, … }` to a `bindings:`
node carrying one `const NAME := <rhs>` line per pair
(`crates/nmbrs-workload/src/set_sugar.rs`). Multiple keys produce
sibling lines in the same source body, in declaration order.

A value that overrides a workload param is coerced to that
param's type, by the rule a CLI override follows (SRD-21 §"A
param's type is its declared default's"; amendment 2026-12-10):

- over a param with a numeric default, a value written as a
  number, a quoted number or a magnitude is that number:
  `main_ms: 5000`, `main_ms: "5000"` and `main_ms: 5k` are each
  `const main_ms := 5000`;
- over any other scalar param (a workload-root param whose default
  is text, `true` or `false` is a string), a number or a bool is
  its text: `set: { mode: 5 }` is `const mode := "5"`;
- over a list param or an `env:` param, the value is lowered as
  written.

polydat 0.14 refuses binding a value of one type over a param
input of another, so without the coercion a quoted number over a
numeric param fails the scope's binding.

A value that is a wire reference (a bare identifier) is not
coerced: its type is the wire's, known only at run time. To give
a string param the text of a wire of another type, interpolate
it: `enable_hierarchy: "{eh}"`.

A value for a name that is no workload param is lowered as
written:

- numeric-parseable YAML number → bare: `set: { count: 100 }`
  → `const count := 100`
- `true` / `false` → bare boolean
- a bare identifier → a wire reference
- a polydat-quoted string (`'"verbose"'` in YAML) → as written
- everything else → quoted Polydat string literal with `\` and `"`
  escaped

Strings carry Polydat's `"prefix {name}"` interpolation surface for
free — `set: { mode: "for_{size}" }` desugars to
`init mode = "for_{size}"`, which compiles to
`init mode = printf("for_{}", size)` at the Polydat layer.

A single-string shorthand is also accepted for the one-key
form:

```yaml
- set: "mode=verbose"
  phases: [search]
```

#### Lexical shadowing

A local `init NAME = …` or `final NAME := …` in a scenario-
tree bindings scope shadows any same-named binding from an
enclosing scope. Shadowing is enforced by the local-final/init
transit-suppression rule in `materialize_wiring_from_outer`:
when the child kernel declares NAME as a local authoritative
output (final OR init), the materializer drops the transit
cell that would have carried the upstream value through this
scope. Descendants resolve NAME via the standard
`extern NAME` lookup, which finds this scope's freshly
computed value rather than the stale upstream cell.

Sibling bindings scopes encapsulate independently — two `set:`
blocks under a common ancestor each publish their own
overrides over their own `phases:` subtree, and the included
phase subtree is **cloned per include site** at parse time so
their kernels and state buffers are physically distinct:

```yaml
scenarios:
  fanout:
    - set: { mode: verbose }
      phases:
        - scenario: load_test
    - set: { mode: quiet }
      phases:
        - scenario: load_test
```

Both `load_test` instances share the same `Arc<GkProgram>`
AST (immutable, structural) but have distinct `PolydatKernel`
state. Each materializes from its own bindings-scope parent,
so each picks up its own override at scope-init.

#### Composition with for_each

A `bindings:` (or `set:`) scope is transparent to enclosing
iterations:

```yaml
scenarios:
  swept:
    - set: { mode: swept }
      phases:
        - for_each: "n in 1,2,3"
          phases:
            - announce_with_n
```

The iter-var `n` and the shadowed `mode` coexist; the
iter-var's per-step kernel chains through the bindings-scope
kernel, so the leaf phase sees both `n` (per iteration) and
`mode = "swept"` (constant over the subtree).

#### Empty-children warning

A `bindings:` or `set:` block with no `phases:` body (or an
empty list) is structurally a no-op: the scope is entered and
immediately exited with no descendants reading any of its
declared names. The parser warns at workload-load time and
keeps the scope node out of the resolved tree. Almost always
an author error — the intended fix is to add a `phases:`
block listing the subtree the binding applies to, or to move
the binding to the workload's top-level `bindings:` field if
the intent was workload-wide scope.

### scenario: <name> (logical inclusion)

Wherever a phase name can appear in a scenario tree — at the
top level of a scenario, in a `phases:` list under any of the
iteration constructs above — an entry of the form
`scenario: <name>` includes the named scenario at that point.
The included scenario's nodes are spliced in logically; the
include wrapper is preserved in the parsed tree so the scope
tree retains the include hierarchy and the renderer can show
the operator which group of phases came from which scenario.

```yaml
scenarios:
  smoke:
    - schema
    - rampup

  bench:
    - scenario: smoke
    - for_each: "k in 10,100"
      phases:
        - scenario: smoke   # may also appear nested
        - search
```

#### scenarios: [list] (plural form)

When you're stitching several named scenarios together at one
point in the tree, the singular form is repetitive
(`- scenario: a`, `- scenario: b`, …). The plural list form
expands to one `scenario: <name>` per element:

```yaml
scenarios:
  rampup_fknn:
    - schema
    - rampup
    - await_index

  query_fknn:
    - for_each: "k in {k_values}"
      phases:
        - search

  test_fknn:
    - scenarios:
        - rampup_fknn
        - query_fknn
```

Each list entry can be a bare scenario name (string) or any
other scenario-node shape (`{ scenario: name }`,
`{ for_each: …, phases: … }`, etc.) — entries are
heterogeneous and the parser routes each one through the
standard `parse_scenario_nodes` path. The two forms are
equivalent; pick whichever reads better at the call site.

Resolution runs once after the YAML parse, with cycle
detection. `A` referencing `B` referencing `A` (transitively or
directly) errors at parse time with the cycle path in the
message; an unknown scenario name errors with a list of the
known scenarios.

The diamond case — `A` reaches `C` via two distinct paths but
never recursively from itself — resolves once per occurrence.
It runs where a coordinate tells the occurrences apart: an
include binds no value, and a phase runs once for each
coordinate path it is under
([SRD-18b](18b_scenario_tree_and_scheduler.md) §"Scope
coordinates"). Two occurrences of `C` under one coordinate path
would run each of its phases twice under one identity, and the
workload is refused when it loads. Put the second occurrence
under an iteration:

```yaml
scenarios:
  both:
    - scenario: smoke
    - for_each: 'pass in "again"'
      phases:
        - scenario: smoke
```

At runtime the wrapper is **transparent**: there is no extra
binding scope, no extra label, no extra concurrency boundary.
Iteration variables and parameter bindings flow through it
unchanged. The wrapper exists only for diagnostic clarity in
the scope tree, `dryrun=phase` output, and TUI rendering.

### Phase-level for_each (lifted into tree)

```yaml
phases:
  search:
    for_each: "k in {k_values}"
    ops:
      select_ann: ...
```

This is equivalent to a `ForEach` node wrapping the phase in
the scenario tree. The runner lifts it during plan building.

---

## Condition Evaluation

### for_each

The expression is evaluated once at loop entry. The result is
a comma-separated string. Each value drives one iteration.
The iteration variable is injected as a Polydat init constant.

### do_while / do_until

The condition is a Polydat expression or a result body check:

- **Polydat expression**: evaluated after each iteration using the
  current scope state. Returns a boolean (or u64 where 0=false).
- **`"empty"`**: special keyword — checks if the last op's result
  body has zero rows (same as poll wrapper's await_empty).

The condition is evaluated AFTER each iteration (guarantee at
least one execution), matching do-while/do-until semantics in
most languages. It is never read before the first iteration: a
`do_until` whose condition is already true, or a `do_while` whose
condition is already false, still runs its body once. A test that
must come before the body is not a do-loop's: the pre-entry gate is
`continue_if`, on a sweep (SRD-101).

### Counter variable

When `counter: name` is specified, the variable starts at 0 and
increments by 1 per iteration. It's available to all children as
a Polydat scope value via `shared` semantics — inner scopes see it,
and it carries across iterations.

The counter is incremented before the condition is read: the
condition evaluated after iteration `k` sees `k + 1`, the iteration
it decides. So `do_while: "{i} < 3"` runs iterations 0, 1 and 2, and
`do_until: "{attempt} >= 3"` the same three.

The counter is the loop scope's coordinate: each iteration of the
loop is an activation of its own, with the counter in the identity of
every phase the body runs
([SRD-18b](18b_scenario_tree_and_scheduler.md) §"Scope coordinates").
A loop whose body runs a phase must therefore declare `counter:`; one
that does not is refused when the workload loads.

---

## Implementation

### ScenarioNode enum

```rust
enum ScenarioNode {
    Phase(String),
    ForEach { spec: String, children: Vec<ScenarioNode> },
    /// Cartesian product of distinct dimensions.
    ForCombinations { specs: Vec<(String, String)>, children: Vec<ScenarioNode> },
    /// Union (concatenation) of multiple Cartesian sub-spaces.
    /// Each inner `Vec` is one sub-space; the runtime walks each
    /// in turn and yields the concatenation of their tuples.
    ForEachUnion { sets: Vec<Vec<(String, String)>>, children: Vec<ScenarioNode> },
    /// Logical inclusion of another scenario by name. `children`
    /// is populated post-parse from the referenced scenario;
    /// transparent at runtime, structural in the scope tree.
    IncludedScenario { name: String, children: Vec<ScenarioNode> },
    DoWhile { condition: String, counter: Option<String>, children: Vec<ScenarioNode> },
    DoUntil { condition: String, counter: Option<String>, children: Vec<ScenarioNode> },
}
```

### Plan flattening

`for_each` is pre-resolved into a flat list of `(phase, bindings)`.
`do_while` and `do_until` cannot be pre-resolved — they're
evaluated at runtime. The execution plan has two types of entries:

1. **Static entries** (from `Phase` and `ForEach`): fully resolved
   at plan time, executed sequentially.
2. **Dynamic entries** (from `DoWhile`/`DoUntil`): evaluated
   at runtime, looping until the condition is met.

### Polydat scope integration

Loop variables (iteration values, counters) are injected as GK
init constants into the inner scope. This uses the same mechanism
as `for_each` — `init {var} = "{value}"` prepended to the GK
source before compilation. The variable is then available as a
GK output for op field resolution, relevancy config, and all
other GK-dependent paths.

No side-channel text substitution. All values flow through GK.

---

## Interaction with Other Features

- **`shared`/`final`**: Loop counters use `shared` semantics.
  `final` variables from outer scopes cannot be modified by loops.
- **Scope modes** (`loop_scope`/`iter_scope`): Apply to `for_each`.
  `do_while`/`do_until` always inherit from the enclosing scope.
- **Diagnostics** (`dryrun=op,wiring`): `for_each` shows all
  iterations. `do_while`/`do_until` show one iteration (the first).
- **Metrics**: Each loop iteration's ops contribute to the same
  activity's metrics (same cycle). The counter variable can be
  used as a dimensional label for per-iteration tracking.
