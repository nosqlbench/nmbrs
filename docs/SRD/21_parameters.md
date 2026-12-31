# 21: Parameters and Bind Points

Parameters configure workloads without editing YAML. Bind points
connect parameters and Polydat bindings to op templates.

> **Parameters vs runtime reads.** This document covers *launch-
> time* parameter resolution (CLI → workload → env) and the bind-
> point syntax that names parameter and Polydat values in op fields.
> *Runtime-mutable* values — anything a workload reads that can
> change mid-run — are accessed as Polydat bindings too, not as a
> parallel mechanism. See SRD 10 §"GK as the unified access
> surface" for the general principle and SRD 12 §"Runtime context
> nodes" for the node catalog (`control`, `metric`, `rate`,
> `concurrency`, `phase`).

---

## Parameter Resolution

Resolution is **closest-scope-wins**, layered from innermost
(per-op) outward to outermost (CLI):

1. **Op-local `params:`** on an individual op template.
2. **Block-local `params:`** on the containing phase / stanza
   block.
3. **Workload `params:`** at the top-level of the YAML.
4. **Environment** via the `env:VAR_NAME` shorthand in any
   of the above.
5. **CLI** `key=value` overrides.

The closest definition wins, so block-level and op-local
`params:` are the canonical way to say "this phase needs a
different value from the rest of the workload". CLI overrides
take the outermost layer: they ride on top and replace values
for the keys they name, which is the right scoping for the
"operator nudged it from the command line" use case.

```yaml
params:
  keyspace: baselines              # workload default
  concurrency: "100"               # workload default

blocks:
  - name: ddl
    params:
      concurrency: "1"             # block override for schema phase
    ops:
      create_table:
        prepared: "CREATE TABLE ..."
  - name: rampup
    ops:
      insert:
        prepared: "INSERT INTO ..."
```

CLI override: `nmbrs run ... concurrency=200` replaces the
effective concurrency for every block that hasn't overridden
it locally.

### A param's type is its declared default's (amendment 2026-12-02)

A param's type is read from its declared default, and that type
holds wherever the param is used. Two consequences:

1. **Overrides are coerced to it** (shipped). `max_size=10m`
   against a default of `1000000` is the integer 10,000,000. An
   override of a param whose default is a string is left as
   written, so a profile named `100m` stays a name. A scenario
   `set:` is an override too and follows the same rule
   (amendment 2026-12-10; SRD-18 §"Sugar form: set:"):
   `set: { main_ms: "5000" }` over a numeric `main_ms` is the
   number 5000, and a number or bool set over a string param is
   its text.
2. **A reference keeps it** (true from polydat 0.13.1). A param
   whose default is a string is a string
   at every point it is read, including a comprehension source.
   Before 0.13.0, `lt in {load_timeout_{size}}` substituted the
   param's *text* into the source, the text `30m` was then typed as
   a literal, and a suffixed number arrived where a string was
   declared:

   ```text
   type mismatch writing to slot 'bt': expected Str, got F64
   ```

   The rule: a placeholder that is a whole element of a source
   (`{name}`, including a composed name such as
   `{load_timeout_{size}}`) is a reference to that param and
   carries its value and type. Text substitution happens only
   where the placeholder is part of a larger token or inside a
   quoted string. A quoted element of a list is such a string
   (`["{profile_name}", "pre_{tag}"]`), read so from polydat 0.21.0
   (SRD-18f §7).

A magnitude or duration suffix therefore makes a number only of a
value whose param is declared numeric, or of a literal the author
wrote in a numeric position. It never re-types a string param.

Comprehension sources are evaluated by polydat (SRD-18c ownership
note), so the second consequence was put to polydat on 2026-12-02
and answered in polydat 0.13.0 (comprehension spec §3.1.5).
nmbrs builds on 0.14.0, which keeps the 0.13.1 column. Against a scope holding
`load_timeout_1m: str = "30m"` and `load_timeout_10m: str = "2.5h"`:

| Source | `lt` under 0.12.0 | `lt` under 0.13.1 |
|---|---|---|
| `lt in load_timeout_1m` (bare reference) | `Str("30m")` | `Str("30m")` |
| `lt in {load_timeout_1m}` | `F64(0.03)` | `Str("30m")` |
| `lt in {load_timeout_{size}}`, `size` = `1m`, `10m` | `F64(0.03)`, then `Str("2.5h")` | `Str("30m")`, then `Str("2.5h")` |
| `lt in [{load_timeout_1m}]` | `F64(0.03)` | `Str("30m")` |
| `lt in [{load_timeout_{size}}]` | error: list element `2.5h` failed to evaluate | `Str("30m")`, then `Str("2.5h")` |

The bare name and the whole placeholder are now the same
reference, as a whole source or as a list element, and a composed
name is the way to look a param up by an iteration variable.

0.13.0 alone had the list-element rows wrong: the traversal bound
the value with its type, but the synthesis-time inference nmbrs
declares the element's slot from (`pre_evaluate_clause`) still read
the element as text, and the run was refused with
`type mismatch writing to slot`. Reported 2026-12-02, corrected in
0.13.1.

The released 0.6.0 workloads predate the rule: the vector suite's
`profile in {fknn_profile}` bound `fknn_profile=1m` as the number
0.001 and named the table `vsuite_<tag>_0.001`. The suite now
writes the bare name, which is right under either polydat.

### `workload_dir`: the directory the workload file is in

A workload that reads `{workload_dir}` is given a param of that name
whose value is the directory its own file is in, so it can name a
file kept beside it:

```yaml
file: { dir: "{workload_dir}/fixtures/rotated", name: 'app\.log(\.(\d+))?' }
```

It is an ordinary param from then on: every scope resolves it as it
does any other, and a command line may set it. It is supplied only to
a workload that reads it, so one that never mentions it is unchanged.
A workload that declares `workload_dir` in its own `params:` keeps
its own value. A bundled workload and one given inline have no
directory of their own and get the working directory, which is what
relative paths in them already resolve against.

### Explicit layering with Polydat helpers

Closest-wins covers the common case, but workloads sometimes
need to say "use this value if it's defined, otherwise fall
back to *that* one" — across scopes, with explicit ordering.
The Polydat layer exposes three helpers for that:

- **`this_or(primary, default)`** — returns `primary` if it
  resolves to a defined value, otherwise `default`. Use when
  a block's value should override the workload default only
  when explicitly set. Both arguments are ordinary Polydat wires,
  so `default` can itself be another `this_or`, a literal, a
  capture from a prior op, or another param lookup.
- **`assert_defined(name)`** — asserts that `name` resolves to a
  defined, non-empty value at compile time; fails with a
  clear error if not. Use to catch missing-parameter bugs
  before any cycle runs. Equivalent to a compile-time
  precondition on the workload.
- **Value assertions** — a family of assertion nodes that
  constrain a resolved value: `assert_positive`,
  `assert_in_range(lo, hi)`, `assert_matches(regex)`,
  `assert_one_of(a, b, c)`, etc. Each returns the value
  unchanged on pass and raises a compile (or init) error on
  fail. Assertions stack — the same value can carry several —
  and are evaluated at the earliest time the input is known.
  (polydat 0.15 named them `assert_*`, so none reads as a
  predicate: `is_positive`, `in_range`, `matches`, `is_one_of`
  and `required` were their names through 0.14.)

```yaml
params:
  concurrency: "{this_or({param:concurrency}, 100)}"
  rate: "{assert_defined(rate)}"
  timeout_ms: "{assert_in_range({param:timeout_ms}, 10, 60_000)}"
```

These helpers live in the Polydat stdlib (SRD 12); workload param
values go through the same reification path as every other
runtime value (SRD 10), so predicates and layering compose
with bind points, capture references, and runtime context
nodes uniformly.

Parameters are string-typed at the YAML layer. Numeric
parsing happens at the consumer (runner parses `cycles`,
`concurrency`; adapters parse `port`, `timeout`).

### Interaction with dynamic controls

Every param that is also declared as a [dynamic control](23_dynamic_controls.md)
uses the layered resolution above as its initial value
(seeded with `ControlOrigin::Launch`). Runtime writers may
advance the control past that seed unless the declaring scope
marks it `final` — see SRD 23 §"Branch-scoped and final
controls" for the override-rejection semantics.

---

## Bind Point Syntax

Op fields use `{qualifier:name}` to reference values from
specific sources, or `{name}` as shorthand that resolves by
precedence.

### Qualified References (preferred in strict mode)

| Syntax | Source | Description |
|--------|--------|-------------|
| `{bind:name}` | Polydat binding | Output of a Polydat kernel node |
| `{capture:name}` | Capture context | Value captured from a prior op's result |
| `{input:name}` | Graph input | External input value (a scope's `input`, which takes the op's ordinal) |
| `{param:name}` | Workload params | Workload parameter value |

All four qualifiers resolve at cycle time from their respective
sources. Qualified references are unambiguous — each names exactly
one source. Required in strict mode (sysref 15).

`{param:name}` provides explicit access to workload parameters in
op fields. Without it, params are only available via pre-compile
string substitution in Polydat source. With it, a param can be
referenced directly in an op field without relying on the
pre-compile expansion phase.

### Unqualified Shorthand

| Syntax | Resolution Order |
|--------|-----------------|
| `{name}` | Polydat binding → capture → input → param (first match wins) |

Convenient for simple workloads. Produces a warning if `name`
exists in multiple namespaces (could resolve to the wrong one).

### Example

```yaml
ops:
  read:
    prepared: "SELECT [username] FROM users WHERE id = {bind:user_id}"
  update:
    prepared: "UPDATE users SET tag = {capture:username} WHERE id = {bind:user_id}"
```

### Braces in op text

Every text in an op is read by one set of rules, a top-level field
and a text nested in a mapping or a list alike. The division is made
by `nmbrs_workload::op_text::pieces`, which every reader of op text
uses: the bind-point scanner, the scope resolver, the inline
expression rewriter, the cycle-time renderer
(`wires::substitute_via_wires`) and the CQL statement walker. At each
position, in this order:

| Written | Is |
|---------|----|
| `\{`, `\}` | one literal brace |
| `{{ expr }}` | an inline expression |
| `{` then, after any whitespace, `'` or `"` | a literal brace: the opening of a CQL map or JSON object. The text after it is still read, so `{'class': '{strategy}'}` holds one bind point |
| `{ body }` with balanced braces and a body that is not blank | a group |
| any other `{` | a literal brace |

A backslash before anything but a brace is an ordinary character, so
`\d`, `\.` and `\n` in a pattern are untouched.

A group is one of these, decided by `bindpoints::classify_group`:

| Group | Is |
|-------|----|
| `{:=expr}`, `{:=expr:=}` | an inline expression |
| `{name:*}`, `{name:<type>}` | a reference with an lvalue assertion |
| a body with a call or an operator: `( ) + * / % ^ & \| ! < >` | an inline expression |
| `{name}`, `{a.b.c}`, `{input:name}`, `{k_{k}_limits}` | a reference |

**A group that is none of these is refused when the workload loads**,
with the op and field named:

```
`{8}` is not a bind point: its content is neither a name nor an
expression. Write `\{8\}` for literal braces, or `{{8}}` for an
expression
```

This is what a regex quantifier (`\d{8}`, `x{2,3}`), a set (`{0, 1}`)
or a format spec (`{:5.2}`) written without escapes gets. Before this
rule such a group was read as a bind point or as the constant
expression `8`, and the field was rewritten (`\d{8}` became `\d8`)
with no diagnostic. A bare number is therefore not an expression, and
neither is a body whose only operator-like character is `-` or `=`:
`{a - b}` and `{a == b}` are written `{{a - b}}` and `{{a == b}}`.

Escapes are kept by every reader that passes text on and are removed
once, by the reader that produces the final text: the renderer for a
field with bind points, and `op_text::unescape` for an adapter that
reads a field itself. A pattern is written
`'^app-(\d\{8\})\.log$'` and the adapter receives
`^app-(\d{8})\.log$`.

Two limits are known. A literal backslash directly before a bind
point (`\{name}` meaning a backslash and then the value) cannot be
written in text; an inline expression supplies it. And a value the
scope resolver writes into a field is read again as op text by the
readers after it, so a param whose value holds a brace group is
subject to these rules where it lands.

### Workload Params vs Polydat Bindings

Workload params are expanded **before** Polydat compilation. GK
bind points are resolved **per cycle** during execution.

```yaml
params:
  dataset: example     # expanded pre-compile

bindings: |
  dim := vector_dim("{dataset}")  # {dataset} → "example" before Polydat sees it
  user_id := hash(cycle)          # {user_id} resolved per cycle
```

The expansion order matters: `{dataset}` in Polydat source is a param
substitution (string replacement pre-compile). `{user_id}` in an
op field is a bind point (resolved per cycle from Polydat output).

---

## Activity Config from Params

Activity settings resolve from CLI > workload params, with GK
constant substitution for values like `cycles: "{train_count}"`:

```rust
fn resolve_param_with_polydat(cli, workload, kernel, key) -> Option<String> {
    // CLI always wins (no substitution)
    if let Some(v) = cli.get(key) { return Some(v); }
    // Workload params: substitute {name} from Polydat folded constants
    if let Some(v) = workload.get(key) { return Some(resolve_polydat_refs(v, kernel)); }
    None
}
```

Workload params referenced in op templates are injected into the
GK source as constant bindings before compilation. They resolve
as normal Polydat outputs at cycle time — no separate globals mechanism.

Settings resolved this way:
- `cycles` — total cycle count
- `concurrency` — async fiber count
- `stanza_concurrency` / `sc` — ops per window
- `rate` — cycle rate limit
- `stanzarate` — stanza rate limit

This means workloads can set sensible defaults:

```yaml
params:
  concurrency: "100"
  rate: "10000"
```

And users override on CLI: `concurrency=200 rate=50000`

---

## Param Expansion in Polydat Source

Before Polydat compilation, `{param}` references in binding source
strings are expanded from resolved workload params:

```yaml
params:
  dataset: example

bindings: |
  dim := vector_dim("{dataset}")
  # After expansion: dim := vector_dim("example")
```

This is pure string substitution — the Polydat compiler never sees
`{dataset}`, only the expanded value. This is necessary because
GK node constructors (like `vector_dim`) need the dataset name
at compile time, not cycle time.

Additionally, params referenced in op templates (e.g., `{dataset}`
in a stmt field) are injected as standalone Polydat constant bindings
(e.g., `dataset := "example"`) before compilation. This
makes them available as normal Polydat outputs at cycle time, eliminating
the need for a separate globals mechanism on `PolydatProgram`.

---

## Where workload-param values live in the kernel chain

Workload params arrive as `(name → string)` pairs from the
YAML `params:` block plus any CLI overrides. They are
compiled into a dedicated **params-kernel** at the root of
the scope chain:

```text
params-kernel    final dataset := "example"
                 final dim     := 25                       ← folded constants
                 final concurrency := "100"
   ↓
workload-root    extern dataset: str                       ← input slots,
                 extern dim: u64                             wired from
                 extern concurrency: str                     params-kernel
                 …authored `bindings:` block here…
   ↓
phase / op-template / for_each / do-loop / bindings scopes
                 extern dataset: str                       ← same cascade
                 …each scope's own bindings here…            shape downstream
```

The params-kernel is the **sole authority** for workload-param
values. Every descendant scope (workload-root, phase scopes,
op-template scopes, for_each / do_loop / scenario-tree
bindings scopes) emits `extern NAME: T` declarations for the
params it references, and their values flow in through
`materialize_wiring_from_outer`. Each scope-tree level can
shadow a param locally by declaring `init NAME = <override>`
or `final NAME := <override>` in its own body — the local-
authoritative shadow rule in SRD-13f §"Local-authoritative
shadow (transit suppression)" suppresses the upstream cell so
descendants resolve to the local declaration.

The workload-root program marks its workload-param `extern`
declarations as `inherited_outputs` so they don't appear as
the workload-root's own iteration coordinates — they're
cascade-pass-throughs, not scope-defining vars. This matters
for phase identity (the `phase_labels` string derived from
`scope_coordinates()` shouldn't carry every workload param)
and for the scene-tree presentation layer.

### How `set:` / `bindings:` shadow workload params

The shadowing mechanism uses the same machinery the chain
already provides. A scenario-tree `set: { rerank_mode: pinned }`
desugars to a `Bindings` scope-tree node carrying
`init rerank_mode = "pinned"`. That scope's kernel installs as
a regular child of the workload-root in the chain. Its local
init binding produces an authoritative output for
`rerank_mode`; the transit-suppression rule drops the
workload-root's cell for `rerank_mode` so descendants picking
up the cascade see the override, not the default. See SRD-18
§"bindings: (scenario level) and the set: sugar form".
