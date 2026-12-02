# SRD-115 — Predicated vector search over record metadata

**Status:** accepted 2026-11-30 and built in nmbrs, on polydat 0.12.0,
but for two items that wait on a need (§5.1). §5.1 says what is built.
polydat and vectordata each reviewed it from source, without
prototyping, and the project owner settled the design choices (§10).
Stage 1 of §8 is released. §9 lists the facts still to establish.
**Owner:** nmbrs (bind points, the CQL adapter, relevancy, the bundled
workload). The dataset nodes are polydat's and the record and predicate
codecs are vectordata's; changes to either are requested of that
project (§6, §7), not made from here.
**Cross-refs:** SRD-33 (relevancy evaluation), SRD-50 (CQL adapter),
SRD-53 (vectordata access), SRD-74 (none propagation), SRD-85 (bundled
catalog), SRD-103 (adapter node naming), SRD-108/109 (the vector suite
blueprint), SRD-114 (dataset audit workloads).
**Supersedes:** `notes/46_vector_metadata_cql.md`, which proposed
rendering predicates as statement text. That is the inline contract
(§4.6); it is not how a prepared statement is driven.

**Where statement text comes from** was settled in three steps on
2026-11-30 (§10 D-12 to D-14), and the last stands: the dataset layer
hands an adapter structure, vectordata's predicate and record ASTs
with a form index, and the adapter transforms each form into its own
statement once. Text in a packaged vernacular, chosen by name, is a
separate facility for display and for targets that cannot prepare.
§1, §4.2 to §4.4, §4.6, §6 and §7 are written to that, against
vectordata's `docs/sysref/10-anode-codec.md` §10.7 and §10.8.

**The vectordata surface settled later on 2026-11-30**, after the
owner had vectordata review what it had added against what it already
had, and ruled on each overlap. The survey, the bind value and the
bound predicate that earlier drafts named are gone. What stands, and
what this SRD is now written against (vectordata's
`docs/design/srd-record-binding-and-forms.md` §15 and
`docs/sysref/10-anode-codec.md` §10.8):

- one representation of a predicate without its values, the
  *template*: the predicate tree with every comparand an open slot;
- one census of a predicate facet's forms, the same one the dataset
  toolkit verifies at publication;
- a binder per form, compiled from the form's template and the layout,
  which hands a predicate's comparands to the form's conditions in
  canonical order;
- values handed over as the record holds them, each beside the bind
  type of its field. Converting a value to a driver's type is the
  adapter's work, not vectordata's.

The nmbrs design kept its three rules through it: statement syntax
produced once per form, values from the codec stage, every statement
prepared at construction. vectordata released this as 5.0.0.

**Terms.** A predicate's **form** is its structure with the comparands
removed: which fields, which operators, in canonical order. This is
vectordata's term (`predicate_forms::PredicateForm`), the Java
engine's, and the name of the attribute datasets publish, so it is the
term here and the name of the metric label. Earlier drafts said
"shape". It is not vectordata's `binding::Form`, a named op-template
form declared in a facet's `forms` namespace, which this document
never means. A **template** is a form as a predicate tree with open
slots. A **fragment** is a value that stands for part of a prepared
statement: a form and the record that holds the values for it. A
**vernacular** is one of vectordata's packaged text forms for a record
or predicate, chosen by name. An adapter's **transform** is its own
code from a template or a layout to its statement syntax; it may
refuse.

---

## 1. Decision

nmbrs gains predicated vector search over datasets whose metadata is a
record per base vector and whose predicates are expressions over those
records, by carrying forward the design the Java nosqlbench already
ships (§3) and tightening it where nmbrs can prove more before the
first cycle.

1. **A metadata record binds field by field, in native types.** No
   field passes through text on its way to a typed column.
2. **A predicate binds as a fragment.** At a bind point of a prepared
   op, a fragment contributes statement text with its own parameter
   markers and the values for them. There is one prepared statement
   per distinct statement text.
3. **The adapter transforms structure; it is never handed syntax.**
   vectordata handles a record in two stages: a codec that yields the
   node (a metadata record or a predicate tree), and a rendering of
   the node into a form. For a prepared statement the second stage is
   the adapter's own: it receives each form as a tree, writes its
   parameterised clause or values tuple from that tree once, and
   refuses what its dialect cannot express. A cycle carries a form
   index, so structure is never processed twice. Text in a packaged
   vernacular is available by name, separately, for display and for
   inline statements. The values come from the codec stage,
   as the record holds them, each beside the bind type of its field;
   the adapter converts them to the driver's types.
4. **Forms are known before the first cycle.** The predicate facet is
   surveyed when the binding is built, and each form is rendered
   once. nmbrs prepares and type-checks a statement for every form
   at dispenser construction,
   where every other bind is checked today. A cycle never prepares a
   statement.
5. **Recall is read against what the predicate admits.** A filtered
   ground truth pads short rows with a sentinel. Strict recall keeps
   its definition; `recall_attainable` is reported beside it; and the
   ground truth is surveyed before anything is loaded, so a profile
   that cannot pay out a readable number is refused up front.
6. **A returned row must satisfy its predicate.** Each result key is
   checked against the rows the predicate admits. This check is new in
   nmbrs.
7. **Everything dataset-shaped is derived from the dataset.** The
   bundled workload takes a dataset and a profile; columns, indexed
   fields, forms and ground-truth depth come from the dataset.

**The boundary.** nmbrs makes no normative calculation about a
dataset. What a ground-truth entry means, how many neighbors a row
has, what a profile's recall ceiling is, and whether a dataset is
consistent with itself are vectordata's to define and compute; polydat
exposes them; nmbrs reads them. nmbrs computes only what a consumer
must in order to test a target: a score or a check that compares the
target's result with what the dataset publishes (§10 D-7).

**No re-verification on the measured path.** This is a performance
and accuracy testing system. What the dataset's publishing standards
guarantee is verified where datasets are published, by the dataset
toolkit, once. A consumer does not assert it again per record, per
row or per cycle: such a check spends compute inside the thing being
measured to establish what is already established. A consumer may
refuse at construction, from what a dataset *declares*, at no
per-cycle cost (§10 D-11).

Out of scope: disjunctive or nested predicates and predicates that
refer to fields by index (they have no flat named parameter list and
are refused by name, as the binding layer already refuses them), and
producing datasets, which is the dataset toolkit's work.

## 2. What such a dataset publishes

For a profile `<dataset>:<profile>`:

| Facet | Holds |
|---|---|
| `base_vectors`, `query_vectors` | the vectors |
| `metadata_content` | one record per base vector: named, typed fields |
| `metadata_layout` | the record schema, where the dataset publishes one |
| `metadata_predicates` | one predicate per query |
| `metadata_results` | per query, the base ordinals its predicate admits |
| `neighbor_indices` | exact top-k, unfiltered |
| `prefiltered_neighbor_indices` | exact top-k among the admitted rows: what a filtering index must reproduce |
| `postfiltered_neighbor_indices` | the unfiltered top-k with non-admitted rows removed: the most a post-filtering approach can return |

What this SRD requires of those facets, beyond what the facet names
guarantee, and checks at construction:

- `metadata_content` and `metadata_predicates` are record slabs. Both
  also have scalar encodings (the label datasets of SRD-114 use them);
  those are not records and are refused here by name.
- Every predicate is a flat conjunction of `field op comparand`
  conditions over named fields.
- Both filtered ground truths are fixed-width rows of depth k, padded
  with `-1` where fewer than k rows qualify. vectordata confirmed this
  for the current writers; it is not enforced on read and was not
  checked for older writers or other producers (§9 Q-3).
- `metadata_results` rows are ascending. The dataset pipeline checks
  this; vectordata's accessor does not. The audit checks it (§8).

Predicates differ in form from query to query: an equality on one
field, a bounded range on another, a conjunction of both. A predicate
set may be mixed (many forms, a ladder of selectivities) or uniform
(one form at one selectivity). The reference dataset's mixed set has
on the order of twenty forms over nine of its fifteen fields, using
`=`, `>=` and `<=`; its uniform sets have one two-condition form.

## 3. Prior art: the Java nosqlbench

The Java engine ships this end to end (`cql_vector_predicated`, the
`virtdata-lib-vectors` record functions, and the CQL adapter's dynamic
forms). This SRD is that design, restated in nmbrs terms.

| Java | Role | nmbrs (this SRD) |
|---|---|---|
| `RecordField(spec, facet, field)` | one field of the record at the cycle's ordinal, in its native type | record-field nodes (§6 P-1) |
| `recordColumns(spec, facet)` | column definitions derived from the record layout | layout projection (P-2) and a CQL adapter node (§5) |
| `PredicateClause(...)` → `PreparedFragment` | the predicate's clause text with markers, its typed values, its form key | a fragment (P-3): the text rendered once per form by a named renderer, the values from the codec stage (§4.3) |
| adapter `DynamicForms` | one prepared statement per form key, prepared when first seen | §4.3: prepared for every form at construction |
| `predicateForms(...)`, console survey | the forms and their counts, before the first cycle | §4.4 |
| `RecordText(spec, facet, vernacular)` | the inline rendering, for a driver that cannot prepare | §4.6 |
| `groundTruthCoverage`, `requireAttainableRecall` | ceiling survey and refusal before loading | §4.7 |
| `attainable_recall` | sentinels left out of the denominator | §4.5 |
| verifier pads a short result with non-matching sentinels | short results are legitimate under a predicate | §4.5, stated as a contract instead of padding |

What nmbrs changes: the clause is written by the adapter from
vectordata's tree, where the Java binding function composes it in the
dataset layer; every form is transformed, prepared and type-proved
at construction; the admission check (§4.8) is new; and the load is
dataset-neutral (§4.2; the Java workload lists the reference dataset's
fields by hand).

## 4. Design

### 4.1 Record fields

A record-field wire reads one named field of the record at an ordinal
and yields the value in the type the record gives it. The field name
is resolved to a position once, at construction; a field the layout
lacks is a construction error naming the fields it has. Per cycle the
name is never read (vectordata's binding contract, OT-7 and OT-12).

A node's output type is fixed when it is registered, before any
dataset is opened, so there is one record-field node per wire type and
the workload names the type as it names the field. Each refuses, at
construction, a field whose record type is not that type or a lossless
widening of it, naming the actual type.

The record format has more types than polydat has port types (decimal,
varint, date, time, the UUID kinds, lists, sets, maps). A field of such
a type has no native wire. It reaches a prepared statement only through
the record fragment (§4.2), or a `raw:` statement as text (§4.6).

A record-field node reads its field as the type the layout declares
and checks nothing per record: that every record carries the layout's
fields at the layout's types is the dataset's guarantee, verified at
publication (§1). A field whose declared type a scalar wire cannot
carry, including one the dataset declares may be null, is refused once
at construction, from the layout; such a field loads through the
record fragment, whose values have a null state (§4.2).

**The layout must come from the schema.** Today vectordata learns a
layout from record 0 alone: a field that is null there is typed as
null, a field absent there is not in the layout, and container element
types are unknown. A construction-time type proof cannot rest on that.
The layout is built from the `metadata_layout` facet (§7 V-2). A
dataset without one is loaded from record 0 with a warning naming the
weakness, and a layout with an undetermined type is refused.

### 4.2 Loading a record: the record fragment

The first workload names the reference dataset's fields by hand
(§4.9); this section is the dataset-neutral load that follows it. A
dataset-neutral load cannot name the fields in the workload text. The
record therefore binds through the same fragment mechanism as the
predicate, with exactly one form:

```yaml
bindings: |
  const columns := record_field_names(prebuffered, "metadata_content")   # "a, b, c"
  record := record_fragment(prebuffered, "metadata_content", row)
ops:
  insert:
    prepared: |
      INSERT INTO {keyspace}.{table} (key, value, {columns})
      VALUES ('{id}', {train_vector}, {record})
```

`{columns}` is constant text, substituted like `{table}` is today.
`{record}` is a fragment with a single form, the layout: the adapter
writes its syntax once from the layout (one marker per field), and the
statement is prepared at construction. The statement the
target receives is the literal insert an application would prepare for
that table.

A hand-written, dataset-specific workload may instead bind each field
with its own record-field wire (§4.1). Both paths reach the same
prepared statement.

Schema is derived the same way. The table's metadata columns are
constant text, written from the layout by a node the CQL adapter
supplies (`cql_columns`). It does not use the packaged `cql-schema`
vernacular, whose
type mapping is documented as wrong for binds (it gives a half-float
`smallint` and a null `text`). The column type chosen for a bind type
and the way that bind type is bound are one contract, so both live in
the adapter, in one exhaustive table, and a test binds a value of
every bind type into a column that node defined. The table is not
total: a null-typed field and a container with an undetermined element
type have no column and are refused by name; the bind types with no
faithful CQL column (half-width float, ULID, a timestamp carried as
text) each get a stated choice. One index is created per field the predicate
set references, by iterating the scenario over those fields:

```yaml
- for: "field in predicate_fields('{dataset}:{profile}')"
  phases: [create_metadata_index]
```

with `{field}` in the literal `CREATE INDEX` text. Fields no predicate
references get no index.

### 4.3 The fragment bind point

A fragment value carries its source's form inventory (§4.4), the
index of its own form, and the record that holds its values, as a
shared owner of the record's bytes. A wire of fragment type at a
bind point of a `prepared:` op is spliced instead of bound:

- **Structure, not syntax, crosses the wire.** polydat hands the
  adapter no dialect text. The inventory holds, per form, vectordata's
  template (the predicate tree with every comparand an open slot) and
  the form's binder; for a metadata record, the layout and its
  binder. These are vectordata's own types, re-exported by polydat
  (§10 D-14).
- **The adapter's transform.** At dispenser construction the CQL
  adapter walks each form's template once and produces that form's
  clause, a conjunction of `field op ?` conditions, together with the
  position each of the binder's values takes among the statement's
  parameters. For a record it writes a tuple of `?` from the layout.
  The clause takes the bind point's place in the statement, and its
  parameters sit, in order, between those that precede and follow the
  bind point. The transform and its result are adapter code and
  adapter data; nothing reads the clause back to learn what it
  contains.
- **The form index is what makes this once.** A fragment value names
  its form by index into the inventory. Everything derived from
  structure (the clause, the prepared statement, the parameter
  positions, the conversions) is computed per index at construction
  and looked up by index per cycle. No cycle walks a template.
- **Refusals.** The transform refuses a template its dialect cannot
  express (for CQL, `!=` has no relation), and vectordata refuses a
  binder for a form that is not a flat conjunction or names a field
  the layout lacks. Because every form is transformed and its binder
  compiled at construction, the refusals arrive together, each with
  the number of predicates of that form, and construction fails
  listing them all.
  What each target version serves alongside ANN ordering is the
  adapter's knowledge, kept with its transform.
- **Statements.** One statement is prepared per distinct composed
  text, not per form: two forms that differ only in the number of
  members of an `IN` compose to the same text when the dialect binds
  the members as one list. Each statement is verified against the
  target's parameter metadata under the strict policy. A fragment bind
  point takes no `:*` or `:<type>` assertion; one written there is a
  load error.
- **Values.** Each parameter has the type of the metadata field it
  constrains, never of the comparand's own variant (vectordata's
  OT-B), and the parameter types are vectordata's bind types, because
  polydat's port types cannot name every field type (§4.1). The
  values are not on the wire as a list. At bind time the adapter runs
  the form's binder over the fragment's record: for a predicate it
  hands each condition its comparands, in the order the template's
  slots were written, however the predicate wrote them; for a
  metadata record it hands each field in layout order. Each value
  arrives as the record holds it, beside its bind type, and the
  adapter converts it to the driver's type. The CQL bind path
  therefore gains a second input beside polydat values: a conversion
  per bind type, in one table that is exhaustive with no wildcard
  arm. The conversion tests nothing about the value: every published
  predicate has been verified at publication against a typed
  database (§9 Q-10, §1). Binding a metadata record allocates nothing.
  Binding a predicate decodes its tree on every call, which
  allocates, so the predicated search path carries that client-side
  cost per cycle; vectordata has no allocation-free reader for
  predicates and builds one only if the owner asks. The types reach
  nmbrs through polydat's
  `vectordata` feature; nmbrs still links vectordata only through
  polydat (SRD-114).
- **Per cycle** the prepared statement is selected by the value's
  form index. A value cannot name a form outside its own inventory.
- **One bind point may vary per statement.** Any number of
  single-form fragments may appear (the record fragment); at most one
  bind point may carry more than one form. Two would multiply the
  statement set, and no workload here needs it. More is a load error.
- **Batches.** A batched op may carry single-form fragments only: a
  batch binds one statement, and an op whose fragments give it more
  than one is refused at construction. Each row is bound from the
  values gathered at its own position; a fragment value carries its
  record, so it binds that row after the kernel has moved on. A
  batched op's per-cycle values, its fragment included, are bound at
  the phase and not in a scope of the op's own (§5.1).
- **`raw:` ops.** A fragment at a bind point of a `raw:` op is a load
  error that names the inline rendering (§4.6).
- **Dry run and diagnostics** show the form key, the rendered
  statement, and the values.

Both CQL engines implement this through the adapter's one statement
construction path. Another adapter takes part by supplying its own
transform from a template to its request form; until it does, it
refuses a fragment wire at load.

Compile-once is preserved: the wire has one static type, fragment, in
every iteration and every cycle. What varies per cycle is a value.
The binding that produces a fragment names no dialect, so it lives in
the blueprint unchanged for every implementation (§4.9).

### 4.4 The form inventory

The fragment source takes vectordata's census of its facet when it is
built: every predicate read once, each distinct form recorded with
its key, its template, and the number of predicates taking it. The
source adds, per form, the form's binder, whose conditions carry the
parameters' names and bind types. The census is the one
the dataset toolkit holds a dataset to at publication, so a run reads
the forms that were verified. The key is the identifier datasets
publish as `form`: canonical (independent of the order the conditions
were written in), stable across releases, and usable as a metric
label. Only a flat conjunction has a key; a form without one has no
binder either and is among the refusals of §4.3.

The compiled program exposes the inventory per fragment-typed output
wire, after compile and before any cycle; the workload names no
inventory. A source's handle and facet must be
scope-init constants, leaving the ordinal as its only per-cycle
input. The compiler carries
inventories along fragment-typed wires (a node that passes fragments
through has the union of its inputs'), and a fragment-typed wire whose
inventory cannot be determined statically is a compile error. That is
what makes the closed set true of every fragment wire, not only of the
two sources. The census and the binders are computed once per
source and facet, not once per fiber.

The inventory is logged before the first cycle, one line per form
with its count and the statement the adapter composed for it, so a run declares how
many prepared statements it holds. `predicate_fields` (§4.2) is a
projection of the same survey.

**The metric breakdown is made with cells** (§10 D-16), the mechanism
nmbrs already has for a label whose values arrive from data
(`docs/metric-dimensions-from-data.md`). The probe phase declares the
dimensions, and the op names an expression for each in a `cell:` of
its own:

```yaml
stratified_probe:
  dimensions:
    form: str
    family: str
    band: str
  bindings: |
    const form_keys := predicate_form_keys("{dataset}:{profile}")
  ops:
    select_ann_filtered:
      bindings: |
        predicate := predicate_at(forms, q)
        form := predicate_form_at(forms, q)
        family := predicate_family_at(prebuffered, q)
        band := predicate_band_at(prebuffered, q)
      cell:
        form: form
        family: family
        band: band
```

An op's `cell:` places the op's own measurements: each executed
cycle's service time, each relevancy score, and the cycle's validation
outcome are recorded in the cell the coordinate names for that cycle.
A cell is a child of the op's component, so its series carry `op`,
every label above it, and the coordinate:

```text
recall_mean{phase="stratified_probe",op="select_ann_filtered",form="citation_percentile.range_topic_l1.eq",family="topical",band="1e-2",k="5",n="2"} 0.8
cycles_servicetime{phase="stratified_probe",op="select_ann_filtered",form="citation_percentile.range_topic_l1.eq",family="topical",band="1e-2"}
```

The phase's totals are not replaced. They stay on the activity's
component, a tier above, under the same family names, and a query for
the breakdown selects on `op` (or on a dimension being present) to
leave the total out. At phase end each cell is also logged on one
line under the totals.

A coordinate expression reads the op's own scope, so the strata are
bound in the op's `bindings:` beside the fragment. The runtime knows
nothing of fragments or forms: the breakdown is whatever the workload
places by. Where an op's measurements are placed is the blueprint's
to say; an implementation op may not set `cell:`.

`predicate_family_at` and `predicate_band_at` are refused on a facet
that publishes no strata, so the bundled blueprint keeps the
breakdown in a scenario of its own (`stratified`, §4.9) and the
default probe runs on any record dataset.

The form is the key the dataset publishes for it
(`predicate_form_at`, polydat 0.12.0, requested for this). A predicate
set holding a form with no key (a disjunction, or a field addressed by
index) cannot be labelled by form; the phase declares the constant
`predicate_form_keys` so that such a set is refused when the phase is
built and not at its first query.

### 4.5 Relevancy under a predicate

Three changes to SRD-33's relevancy evaluation. All apply to any
ground truth; an unfiltered ground truth can carry sentinels too.

1. **Live neighbors.** A ground-truth row may hold fewer neighbors
   than its width. Which entries are neighbors is the dataset's to
   say, so relevancy scores against the row's *live neighbors* as the
   dataset layer delivers them (§7 V-7, §6 P-10), and the number of
   them is the row's *live depth*. nmbrs does not interpret a padding
   value: a workload binds `expected:` to the row's live neighbors
   (`*_live_indices_at`) and relevancy scores what it is given, with
   no check of its own.
2. **`recall_attainable`.** A new function: `|relevant ∩ actual| /
   min(k, live depth)`. A row with live depth zero records no
   `recall_attainable` score and increments a `relevancy_empty_rows`
   counter. `recall` keeps its definition and still divides by `k`,
   so a padded profile reads low on `recall` by construction and
   reads through on `recall_attainable`.
3. **The retrieval-window contract admits short results.** Today an
   op that declares `r:` fails unless exactly `r` rows return. Under
   a predicate, fewer is correct when fewer are admitted. The
   relevancy block gains `admitted:`, a wire giving the number of rows
   the predicate admits. With it, the op must return exactly
   `min(r, admitted)` rows; any other count is the same
   `relevancy_error` as today. Without `admitted:` the contract is
   unchanged.

The workload chooses the ground truth: `prefiltered` by default, since
a filtering index restricts before it ranks, and `postfiltered` by
scenario (§4.9).

### 4.6 The inline rendering

`record_text(handle, facet, renderer, ordinal)` yields a record or
predicate as text. It is the same mechanism as a fragment's text, with
a renderer that inlines the comparands instead of writing markers, and
applied to the record itself instead of an exemplar. It is for
display, for printing the predicate a failure concerns, and for a
`raw:` statement against a target that cannot prepare.

The packaged renderers (`cql`, `sql`, `json` and the rest, by name)
never refuse: the packaged CQL one writes `!=` as a disjunction of two
ranges and a pattern match as `LIKE`, neither of which a CQL target is
expected to accept. A workload that sends that text gets whatever the
target makes of it. A host renderer that refuses can be written for a
`raw:` path held to the standard of §4.3; none is planned.

### 4.7 Ground-truth coverage

Before anything is loaded, a `coverage` phase reads the chosen
ground-truth facet alone and reports, for the depth `k` in use: the
queries with all `k` neighbors, the queries with none, and the ceiling
(the `recall` a perfect search would score). These are properties of
the dataset, computed by the dataset layer (§7 V-8); the phase reads
and reports them. It asserts `ceiling >= min_attainable`
(default `0.95`) as a named assertion binding
(`ceiling_reaches_min_attainable`), so the run stops with the
assertion's name before a load whose number could not be read.
`min_attainable=0` lets a smoke run through. The assertion is
evaluated when the phase's op runs, so a dry run does not make it.

### 4.8 The admission check

A new `evaluations:` member, `admission:`, takes the result keys and
the wire holding the admitted ordinals for the cycle's query
(`metadata_results_at`). Every returned key must be a member. A
violation fails the validation, counts in `validations_failed`, and
under `strict` fails the op, naming the cycle and the first key that
is not admitted. This separates "the index ranked badly"
(recall) from "the index returned a row the filter excludes"
(correctness), which recall alone cannot do.

### 4.9 The bundled workload

The workload is a blueprint and its CQL implementation (§10 D-4). A
literal workload for the reference dataset was to come first (§10
D-1) and was dropped (§10 D-17).

`vector_predicated_blueprint` in the neutral catalog and
`cql/vector_predicated/vector_predicated_cql_impl` binding it. Built
(§5.1). The blueprint is separate from `vector_suite_blueprint`, so
the suite's slots, its implementations and its equivalence test are
untouched, and only an implementation whose adapter defines the
fragment splice implements this one. It uses the suite's parameter
names (`dataset`, `dataset_tag`, `suite_k`, `suite_limit`) and its
table-namespace convention under its own prefix,
`vpred_{dataset_tag}_{profile_tag}`, so one `dataset=` reads the same
in both.

The blueprint owns the dataset access: the forms constants `layout`
and `forms`, the `record` fragment (made in the load phase's
bindings, because the load is batched) and the `predicate` fragment
(made in the probe op's own bindings, because the probe has
evaluations). None of that names a dialect. Its slots declare
`record: fragment`, `predicate: fragment` and `layout: forms` as
needs; a need is met by a wire the blueprint makes at the workload,
the phase or the slot itself. An implementation writes the statements
and, from `layout`, whatever its dialect needs of the record's shape:
the CQL implementation declares `columns` and `column_names` from the
adapter's `cql_columns` and `cql_column_names` as workload-level
constants.

Parameters: `dataset`, `dataset_tag`, `profile`, `profile_tag`,
`distance_function`, `suite_k`, `suite_limit`, `min_attainable`,
`concurrency`, `query_concurrency`, the suite's governance bounds, and
for the CQL implementation the conventional keyspace and replication
knobs. `dataset` defaults to the catalog's placeholder, as in every
bundled dataset workload.

A profile whose base window does not start at zero is refused when
its filtered ground truth is opened, by the dataset layer (§10 D-6).

| Scenario | Phases |
|---|---|
| `default` | `connect`, `coverage`, `teardown`, `schema`, per-field `create_metadata_index`, `load`, `await_index`, `filtered_probe` |
| `stratified` | `connect`, `coverage`, `stratified_probe`: the loaded target probed again as `filtered_probe` does, with recall and service time also reported per predicate form, family and selectivity band (§4.4). For a dataset that publishes those strata |
| `postfiltered` | `connect`, `postfiltered_coverage`, `postfiltered_probe`: the loaded target probed again, scored against the postfiltered ground truth |
| `unfiltered` | `connect`, `unfiltered_probe`: the same queries with no predicate against the unfiltered ground truth, the baseline the filtered numbers are read against |
| `inventory` | `coverage`, `postfiltered_coverage` and the predicate survey only; touches no target |

The ground truth is chosen by scenario and not by a `groundtruth`
parameter, as first drafted: a binding names its node
(`prefiltered_neighbor_live_indices_at`), and a parameter cannot stand
in a node's name. `min_attainable` gates the default scenario only.

`filtered_probe` is one phase over every query in dataset order, each
cycle issuing that query's form. That is the interleaving an
application with mixed filters produces, and it gives one measurement
window for the whole set. `stratified_probe` is the same phase with
its measurements also placed by form, family and band (§4.4).

## 5. nmbrs changes

| Area | Change |
|---|---|
| `nmbrs-workload` bind points | recognize a fragment-typed wire at a bind point; the load errors of §4.3 |
| `nmbrs-adapter-cql` (both engines) | the splice of a fragment's rendered text, construction-time prepare and verify, statements deduplicated by text, per-cycle selection by form index, binding through the form's binder with an exhaustive conversion from each vectordata bind type to the driver's type |
| `nmbrs-adapter-cql` transforms | from a form's template to a parameterised clause with its parameter positions, and from a layout to a values tuple, both with the dialect's refusals; the `cql_columns` node (column definitions from a layout) |
| every crate matching on port types | the `fragment` port type (polydat 0.11.0) |
| `nmbrs-runtime` relevancy | sentinels, `recall_attainable`, `relevancy_empty_rows`, `admitted:` |
| `nmbrs-runtime` validation | the `admission:` evaluation |
| `nmbrs-workload`, `nmbrs-runtime` metrics | an op-level `cell:` that places the op's service time, relevancy scores and validation outcomes by declared dimensions (§4.4) |
| `nmbrs` workloads | `vector_predicated_blueprint` and its CQL implementation (§4.9) |
| `nmbrs-workload` blueprint binder | a slot's need is met by a wire the blueprint slot binds for itself, as well as by a param, a workload binding or a phase binding |
| docs | SRD-33 and SRD-50 updated when their sections land; a guide page for reading recall on a predicated search |

### 5.1 Built in nmbrs, on polydat 0.12.0

- **Relevancy** scores what it is given: the interim sentinel filter
  is gone, a workload binds `expected:` to a row's live neighbors
  (`*_live_indices_at`), and an empty row of indices is a query with
  no neighbors, counted and not refused.
- **Admission** reads the typed admitted-row set. Its wire is checked
  to be `admitted_rows` when the op is built, and the list form is
  refused, naming `admitted_rows_at`.
- **The CQL dialect over structure** (`nmbrs-adapter-cql`,
  `common::fragment*`): the type table from a bind type to a CQL
  type, a form's template as `WHERE` conditions, a record's tuple, a
  layout's column definitions, the conversion of a record field and
  of a comparand to a bound value, and the plan of an op: one
  statement per form, deduplicated by text, with where each parameter
  comes from. Tested against the shared fixture, whose mixed set
  plans into six statements.
- **Both CQL engines** prepare every statement of the plan at
  dispenser construction, hold each record-borne parameter to the
  type the target reports, log the statements with their forms and
  counts, and per cycle select by form index and bind from the
  record. The rules for such an op (`common::fragment_op`) and the
  composition of a statement's text (`common::statement_text`) are
  one path for both. The cassandra-cpp engine binds a record's values
  in place; the scylla engine's driver serializes a row after it is
  assembled, so that engine copies each record-borne value into a
  cell first.
- **Statement text on the scylla engine** is now composed as on the
  other: a placeholder that holds one value for the phase activation
  is written into the text. Before, that engine marked every
  placeholder, so a prepared statement naming `{keyspace}.{table}`
  could not be prepared on it.
- **Batches.** A batched op takes fragments that give it one
  statement, on both engines, and a byte-budgeted batch sizes a
  fragment by its record's stored bytes.
- **Decimals** bind on both engines, from the record's scale and
  unscaled digits (the vendored cassandra-cpp wrapper gained
  `Statement::bind_decimal_parts`).
- **The blueprint pair** of §4.9, with a guide to reading its numbers
  (`docs/guide/predicated_recall.md`), tested over the shared fixture
  with the blueprint bound to its generated skeleton
  (`crates/nmbrs/tests/vector_predicated_workload.rs`).
- **`vectordata/audit` is removed** with its defect-variant test
  (§10 D-8), the dataset toolkit having shipped the audit under the
  same check names. `vectordata/inventory` and the `recall_audit`
  scenario keep their tests (`vectordata_label_workloads.rs`).

- **`cql_columns` and `cql_column_names`**, adapter nodes that write
  a record layout's column definitions and column list.

Run against a local Cassandra 5 on polydat 0.11.1 (2026-11-30), with
the shared fixture and a scratch workload, not a bundled one: the
table was created from `cql_columns`; one index was created per field
the predicate set references, by iterating the scenario over
`predicate_field_names`; 190 rows were loaded through a record
fragment as one prepared insert, every field in its own type; and the
mixed predicate set ran as six prepared statements, ten queries, with
no errors. Before the indexes existed the target refused the first
statement at prepare ("ANN ordering by vector requires all restricted
column(s) to be indexed"), at construction, as §4.3 intends.

The probe ran with its evaluations: `recall` read 80% over ten
queries and `recall_attainable` 100% over the nine that have
neighbors, the tenth being counted as an empty row, and the admission
check passed every returned row.

The blueprint pair ran against the same target on 2026-12-01 with
the shared fixture, on both engines, the load batched to the server's
batch limit: 190 rows, six prepared statements, `recall` 80% (the
coverage ceiling the run had just reported, 0.8) and
`recall_attainable` 100% over the nine queries with neighbors. The
`unfiltered` and `postfiltered` scenarios ran on the loaded target.

**Where a fragment is made.** A fragment is made in the scope of the
op that binds it, from a forms constant. An op with `bindings:`,
`result:` or `evaluations:` has a scope of its own, so its fragment
goes in the op's own `bindings:`; the forms constant is declared once above and
reaches the op's scope by value when its kernel is bound, which is
how every constant travels down a scope tree in polydat. A fragment
declared in the phase's bindings and used by such an op arrives as a
per-cycle value with no inventory behind it, and is refused at load
with that instruction. An earlier request that polydat follow such a
value back to its forms was withdrawn: polydat's scope model already
carries the constant, and nothing in polydat or in the adapter
interface needed to change.

That run exposed a defect in the engine that predates this work: a
cursor written directly at a bind point was taken for a phase
constant and written into the statement text at its
construction-time value, so every row went to one key. A coordinate
is now always bound.

**A batched op keeps its phase's scope.** A batch dispenser reads a
stanza of rows by moving its own kernel's cursor and pulling the op's
bind points at each position. In a scope of the op's own, a per-cycle
value the phase computes arrives through a cell that moving the op's
cursor does not recompute, so every row of a batch would bind the
stanza's first value. That predates this work and loaded repeated rows
silently; it surfaced when the CQL implementation gave the batched
insert a binding of its own. A batched op that binds such a value is
now refused at construction on both engines (`common::batch_rows`),
naming the value. The check sees a bind point that is itself such an
input; one computed from such an input inside the op's scope is not
traced, which is marked in the code. So the two fragments are made in
different places, each for its reason: `predicate` in the probe op's
own bindings, `record` in the load phase's.

Collections (2026-12-01, on the owner's direction after §7 V-12 was
answered). A record field that holds a list, a set or a map is stored
in a `list<…>`, `set<…>` or `map<…, …>` column of single values and
bound through both engines (`common::fragment_collections`):

- The column type comes from the layout, before any record:
  `cql_columns` writes it and the record point holds it. A collection
  whose element type the layout does not state (its exemplar is empty,
  or holds elements of more than one type) is refused when the
  statement is built, by field name, as is a collection of
  collections, which CQL nests only frozen.
- The elements are read from the record decoded to its node form by
  the dataset layer's decoder. That allocates the whole record, so
  only a record whose layout has a collection field is decoded; its
  single-valued fields, and every record of a layout without one,
  still bind from the borrowed view.
- A field that holds no value binds null and an empty collection
  binds empty. A null inside a collection is refused when the cycle
  binds it, since CQL stores none. An element with no conversion to
  the column's element type is an error naming both.
- Each engine holds the cluster's declared type to the collection's
  kind and element type when it prepares the statement.

No dataset nmbrs is tested against has a collection field, so this is
covered in two halves that meet at the bound values: tests that take a
record written with the dataset layer's own types from its layout to
what is bound, and a live test per engine (ignored by default; it needs
a node on `127.0.0.1:9042`) that writes such a record through the
driver and reads it back. Both live tests pass against the local
Cassandra 5. A run from a published dataset with a collection field has
not been made.

Found by the live test: the cassandra-cpp engine reported every
cluster type it had no wire binder for as unknown, so a record field
of type decimal, varint, timestamp, uuid or timeuuid was refused at
prepare on that engine. The mapping from the driver's type code is now
complete.

Not built, each marked in the code or open in §9:

- **A bind point computed from a phase's per-cycle value inside a
  batched op's own scope** is not detected (above).

## 6. Requested of polydat

Names and exact shapes are polydat's to settle. polydat judged all of
this feasible on review.

**Built, 2026-11-30: polydat 0.11.0, in its working tree, on
vectordata 5.0.0, passing its release checks; uncommitted and
unreleased.** By the owner's instruction in polydat's session there is
no separate compatible release: the early work and the structural work
ship together, typed. Its own account is
`crates/polydat/docs/guides/porting_to_0_11_0.md`. Where an item below
describes an earlier proposal, this is what was built:

- **Port types** `forms`, `fragment` and `admitted_rows`, stated in a
  program's manifest.
- **One value variant** holding vectordata's types, matched and never
  downcast: the ordinal set for admitted rows; predicate forms (the
  census, the layout and the predicates facet); record forms (the
  layout, its all-fields binder and the records facet); and a
  predicate or record fragment.
- **A fragment carries the record's ordinal, not its bytes**: its
  forms, a form index and the ordinal. Making one reads nothing and
  allocates nothing; the adapter reads the record when it binds. This
  differs from §4.3's wording, which has the bytes on the wire; the
  read is the same one, moved to the bind path. The admitted rows
  cost one small allocation per cycle.
- **Nodes.** `predicate_forms` and `predicate_at`; `record_forms` and
  `record_at`; `admitted_rows_at`, `admitted_rows_contain`,
  `admitted_rows_len`; text in a packaged vernacular as
  `record_text_at`, `predicate_text_at` and the constant
  `record_layout_text`; the constants `record_field_names`,
  `predicate_field_names`, `predicate_families`, `predicate_bands`
  with `predicate_family_at` and `predicate_band_at`; and the early
  work as recorded under P-1, P-4, P-5 and P-10.
- **Unbindable forms are not refused by polydat.** They are in the
  census, and asking a form for its binder gives its error.
- **Before the first cycle** a program reports, for an output, the
  forms it can depend on: those fixed at build, the names of forms and
  fragment inputs for the host to resolve in the outer scope, and any
  computed from something not constant. Forms cross scopes as a
  declared extern of type `forms`.
- **Re-exports** of vectordata's types at vectordata's own paths.
- **A defect found and fixed on the way:** the dataset pipeline
  publishes the admitted rows as a slab of records, which polydat
  could not open, so the admitted-row accessors failed on a
  pipeline-built dataset. Both encodings now read.
- **Tested** on every engine against the shared fixture. Untested: a
  selection between two fragment wires, for want of a node that
  selects between such values.

- **P-1 Record fields.** One node per wire type (text, boolean,
  64-bit integer, float, bytes), each taking the field name as a
  constant and reading that field of a record facet at an ordinal;
  name resolved to a position at construction; a missing or
  wrongly-typed field, or one the layout declares may be null,
  refused then; nothing checked per record.
  *Built 2026-11-30 on vectordata 5.0.0, in polydat's working tree,
  unreleased; planned for a compatible release.* As two steps per
  type: `record_field_i64(source, "name")` resolves the field from
  constant inputs, so it is evaluated when the program is built and a
  refusal is a build error; `record_i64_at(field, row)` reads it. The
  pairs are `_str`, `_bool`, `_i64`, `_f64` and `_bytes`. Refused at
  build: a field the records lack, a type that is not the node's or a
  lossless widening of it, a type the layout does not establish, and
  a field declared nullable. A field whose nullability the dataset
  does not declare is accepted. A source may name a dataset directory
  as well as a catalog entry.
- **P-2 Layout projections**, constant: the field names of a record
  facet as comma-joined text, which is what scenario iteration and
  `{columns}` both take; and the fields a predicate facet references,
  comma-joined.
- **P-3 Structural access: fragments.** A value that carries its
  shared form inventory, a form index and the record's bytes as a
  shared owner; and two sources: the predicate at a query ordinal,
  and the record at an ordinal. At construction a source takes
  vectordata's census (or the layout), compiles each form's binder,
  and holds the template, the binder and the count per form in the
  inventory, which the compiled program exposes per fragment wire
  before any cycle (§4.4). It holds no dialect text and takes no
  renderer name. Per cycle it yields the form's index and the record,
  never decoded values: the values are borrowed views into the
  record, which a port value cannot hold, so the host's adapter runs
  the binder over the record when it binds (§4.3). Whether this value
  is a new `fragment` port type, which is a breaking change and so
  polydat 0.11.0, or rides the opaque carrier polydat used for the
  admitted-row set, is polydat's to judge.
  *polydat's recommendation, 2026-11-30, from reading its code; not
  built or tested, and awaiting the owner's word:* the opaque
  carrier, no new port type, so a compatible release. In two steps,
  as the record fields are: `predicate_forms(source)` is a constant
  holding the inventory (each form's key, template, binder and count,
  the unbindable forms with their counts and reasons, and the
  strata), and `predicate_at(forms, q)` yields the per-cycle value;
  the record side is the same pair over the layout. Unbindable forms
  do not refuse the build; nmbrs refuses at dispenser construction,
  listing them with the forms its own dialect cannot express.
  In place of a port type, a program query returns, for an output,
  every constant opaque value and every extern name it can depend
  on, walking backward through all inputs, both branches of a select
  included; it may over-report and never under-reports. nmbrs
  recognises a structural bind point by the constant's payload type,
  requires that the bind-point wire depends on exactly one inventory,
  following externs through its own scopes, and refuses at load
  otherwise. That replaces the per-wire inventory of §4.4 and adds no
  per-cycle check.
  *The owner's caveat, same day:* "the structurally-aware and the
  opaque serialization pathways SHOULD be distinct. Let's avoid duck
  typing here." nmbrs reads this as ruling out the recognition step
  above: finding a structural bind point by pulling an opaque value
  and inspecting its payload type is duck typing. A structural value
  therefore has a type of its own that a program's manifest states,
  distinct from text and from the general opaque carrier, and a bind
  point is recognised from that type. That is the `fragment` port
  type, and with it polydat 0.11.0. The two-step shape, the inventory
  contents and the single-inventory rule stand; with a port type the
  compiler can enforce that rule per wire, as §4.4 describes, and the
  dependency query is not needed for it. Put to polydat.
- **P-11 The vectordata type system, re-exported.** *Replaces the
  renderer table, which is withdrawn (§10 D-14).* polydat re-exports
  vectordata's anode types and what a structurally aware host works
  with, since nmbrs reaches vectordata only through polydat: the node
  types, the template, the operator type, the comparand, the bind
  type, the layout, both binders and the condition type, the
  record-field view and the shared record bytes. A host applies its
  own transforms to them. polydat keeps no table of host renderers
  and defines no rendering type.
- **P-4 Filtered ground truth by name.** *Built 2026-11-30 in
  polydat's working tree, unreleased.* `prefiltered_*` and
  `postfiltered_*` accessors. vectordata has both; polydat exposes
  only `filtered_neighbor_*`, a legacy name for the prefiltered facet.
  The names are `prefiltered_neighbor_indices_at`,
  `prefiltered_neighbor_distances_at` and the `postfiltered_` pair.
- **P-5 Coverage.** For a ground-truth facet and a depth: full rows,
  empty rows, and the ceiling, as constants.
  *Built with P-1.* `neighbor_full_rows`, `neighbor_empty_rows` and
  `neighbor_recall_ceiling`, each taking a handle and a depth, and
  the same three under `prefiltered_` and `postfiltered_`. The values
  are vectordata's; polydat computes none of them.
- **P-6 Text by a built-in vernacular.** A record or predicate at an
  ordinal as text, in a vernacular the workload names from those
  vectordata packages (§4.6), as a text wire. A name vectordata does
  not package is refused at construction, listing the names it does.
  These functions are separate from the structural ones of P-3.
- **P-7 Admitted count** is already there (`metadata_results_len_at`);
  listed so the dependency is visible.
- **P-8 Predicate strata.** Where a predicate facet publishes a band
  and a family per predicate: the distinct values of each as constant
  comma-joined text, and the value for a query ordinal. Exposed to the
  host with the inventory, so instruments exist before the first
  cycle.
- **P-9 Base window start.** *Withdrawn.* vectordata refuses a
  filtered facet over a window that does not start at zero, and
  polydat surfaces that refusal, so no node is needed.
- **P-10 Live neighbors.** Accessors for a ground-truth row's live
  neighbors and its live depth, as vectordata defines them (V-7). The
  existing fixed-width accessors stay for consumers that need the row
  as written. P-5's coverage values are read from vectordata (V-8),
  not computed in polydat.
  *Built with P-1.* `neighbor_live_indices_at` and
  `neighbor_live_depth_at`, and both under `prefiltered_` and
  `postfiltered_`. The live indices are 64-bit, where the fixed-width
  accessors give 32-bit, because that is what vectordata's reader
  hands back.

## 7. Requested of vectordata

vectordata found that none of the first draft's asks existed as
written and proposed the shapes below, which this draft adopts.

The rendering surface is what vectordata already had (its
`docs/sysref/10-anode-codec.md` §10.7, §10.8, and §15 of its
`docs/design/srd-record-binding-and-forms.md`): a predicate's text is
rendered by walking the form's template; a record's by a record codec
over the layout record; packaged renderers, including the one that
writes a form's key, resolve by name. Its test `rendering_stage.rs`
is an adopter-written dialect run against the fixture. Nothing
further is requested of vectordata for statement text.

- **V-1 The forms of a predicate facet.** *Settled 2026-11-30 as the
  census vectordata already had, moved into its library; uncommitted.*
  The first ask was for a survey type built for this purpose.
  vectordata built one, and the owner removed it on review because it
  duplicated the form census that the toolkit's analysis and
  `veks check` already used. The census gives each form with its
  rendered text (equal to the published `form_shape` attribute), its
  key (the published `form` identifier; absent for a form that is not
  a flat conjunction, with the reason), its template, its count, the
  field accesses it needs and its families; the form of each predicate
  by ordinal; and the strata. A form yields its binder for a layout:
  the conditions in canonical order, each with field, operator, arity
  and bind type, and a call that hands a predicate's comparands to
  those conditions however the predicate wrote them. A form that
  cannot be bound is the error from asking for its binder, with the
  form's count behind it.

  The census no longer reports, per predicate, a comparand its field's
  type cannot hold: typing values is the consumer's (V-3, §9 Q-10).
  An earlier reading of the reference dataset through the removed
  survey found 22 forms in the mixed set, with parameters of 16-bit
  integer, 32-bit integer, text and boolean types, four families and
  seven bands, and one form in a uniform set whose key equals the
  profile's `form` attribute. That reading has not been repeated
  through the census.
- **V-2 A layout from the schema.** A `Layout` built from the
  `metadata_layout` facet, with every field present and typed and
  container element types known (§4.1).
  *Built 2026-11-30, in the vectordata-rs working tree, not yet
  released.* The layout resolves from the strongest source a dataset
  offers (the `metadata_layout` facet, then the content slab's
  `layout` or `schema` namespace, then the first record), reports
  which it used and which fields' types the source did not establish,
  and is checked against record 0. The warning and the refusal of
  §4.1 key on those two reports. The reference dataset publishes no
  layout today, so it resolves from the first record until the facet
  is added to it; the dataset pipeline has a step that writes one.
- **V-3 Bind values.** *Withdrawn by the owner's decision,
  2026-11-30.* The ask was for one owned, typed bind value for both
  fragment kinds, with vectordata projecting each comparand to its
  field's type. vectordata built it and the owner removed it, taking
  the position its binding design had from the start: vectordata
  hands values over as the record holds them, and typing them for a
  driver is the adapter's work. A record field arrives as a borrowed
  view with typed accessors (integer, float, boolean, text, bytes,
  epoch nanoseconds, decimal, and a null test) and a predicate's
  comparands as they were written, each beside the bind type of its
  field. A caller that keeps a record past the read holds its bytes
  through a shared owner (the read call for that stayed) and binds
  from them, which is what a fragment value does (§4.3).
- **V-4 A fixture**, kept in vectordata-rs and published with it
  (§10 D-3): a small dataset generated by the dataset pipeline, so its
  ground truths are computed, not hand-written, with record metadata,
  a multi-form predicate set with bands and families, results and
  both filtered ground truths, including a row with fewer than k
  admitted and a row with none. vectordata regenerates it when the
  format changes; polydat and nmbrs test against the same copy.
- **V-5 The window convention.** Verify that `metadata_results` and
  both filtered ground truths number rows within the profile's base
  window, as the prefiltered writer does, and state it in the facet
  contract. Until then nmbrs refuses a profile whose window does not
  start at zero (§10 D-6).
- **V-6 Predicate strata.** Confirm what the reference dataset
  publishes per predicate (band, family), and expose the distinct
  values and the per-predicate value through the census of V-1.

- **V-7 The meaning of a ground-truth row**, after a deep dive into
  whether this is the right contract. Requested: a normative
  definition of which entries of a ground-truth row are neighbors, for
  every ground-truth facet (unfiltered, prefiltered, postfiltered),
  every writer and import path vectordata supports, and the paired
  distances; and a read call that returns a row's live neighbors and
  live depth, so that no consumer interprets a padding value. The deep
  dive should say whether stripping on read is sound (padding only at
  the tail, or anywhere; older writers; ground truth imported from
  other producers under the legacy name), what a consumer should be
  told when a row does not meet the definition, and whether a
  different shape serves better.
  *Deep dive reported 2026-11-30; recommended, not yet built.* Keep
  the fixed-width rows on disk. Define in the facet spec: a row's live
  neighbors are the entries before the first negative entry, in rank
  order; everything after is exactly `-1`; live entries are distinct
  and within the base window; the paired distance is `+infinity`
  exactly where the index is `-1`; an unsigned file has no padding. A
  ground-truth reader per facet gives a row's live neighbors, live
  depth and width, and a row that breaks the definition is an error
  from the read naming the query and position, never a repaired row.
  For the prefiltered facet, live depth equals `min(k, admitted
  count)`, so the count §4.5's `admitted:` needs can come from this
  reader.
- **V-8 Coverage of a ground-truth facet** at a depth: full rows,
  empty rows, and the ceiling, defined and computed in vectordata,
  from V-7's definition.
- **V-9 Dataset verification stays in the dataset toolkit.** Confirm
  which of these the pipeline's own verification already establishes
  for a record dataset, and add what it does not: admitted lists
  ascending; each admitted list equal to the predicate evaluated
  against the records; prefiltered ground truth contained in the
  admitted list; postfiltered equal to the unfiltered row with
  non-admitted entries removed; padding per V-7.

  *Reported 2026-11-30.* The pipeline already re-evaluates a sample
  of predicates against the records and recomputes a sample of
  prefiltered and postfiltered rows per profile, and refuses to write
  or search an admitted list that is out of order. It has no
  whole-facet structural check. vectordata proposes one verification
  over every row, also run by `veks check`: V-7's definition;
  prefiltered live depth equal to `min(k, admitted count)`; every
  prefiltered entry admitted; postfiltered equal to the filtered
  unfiltered row; and a zero window start.
- **V-10 The label-dataset audit.** Take over every check of
  SRD-114 §2.A, with the tie-by-recomputed-distance rule of its §3.2,
  a verdict that stops at the first inconsistency naming the check and
  the row, and the defect-variant fixture as the test.

  *Coverage reported 2026-11-30, from a reading of both
  repositories, not a test.* `veks check` already covers, on every
  row, the default profile's filtered ground truth (row count, index
  range, distances matching indices) and each label profile's
  ground-truth row count and index range. Nothing in veks covers the
  rest: predicates and metadata ranging over the same values, the
  counts that refer to metadata, the profile-name rule, repeated
  indices, the translated-set equality with distance-verified ties,
  and payload identity. vectordata's plan: one verification under the
  same check names, over every row, stopping at the first
  inconsistency by default and reporting all with a flag, reachable as
  a pipeline command and from `veks check`; the acceptance test is
  nmbrs's defect-variant fixture ported as it stands. The port has to
  settle four differences between that fixture and what veks writes:
  label profiles are declared `partition: true` under a format
  version; they are named with a zero-padded label; a label no query
  selects gets the full query file in an otherwise partitioned
  dataset, which nmbrs's "as many queries as the default means shared"
  rule would misread; and the canonical ground-truth key is
  `prefiltered_neighbor_*`.

- **V-11 The admitted-row set**: the admitted list as a vectordata
  value holding a shared handle to the results record, checked
  ascending when it is made, with `contains` and `len`. Shape agreed
  with polydat, which carries it on a wire (§10 D-9). polydat needs no
  new port type for it: an existing opaque carrier holds a
  lifetime-free shared value that nmbrs downcasts to a type polydat
  re-exports, so the set does not depend on polydat 0.11.0. polydat
  leans to the carrier that also gives the value a display for dry
  runs.
  *Built 2026-11-30 in polydat's working tree, unreleased, with the
  rest of its stage 1.* `admitted_rows_at(source, q)` yields the set
  for a query without reading its record; a host downcasts the pulled
  value to polydat's `AdmittedRowSet` (`contains`, `len`, ascending
  iteration; cloning copies nothing), and a program has
  `admitted_rows_contain` and `admitted_rows_len`. polydat tested
  that a set made fresh each cycle behaves the same on every engine.
  Holding a set keeps its record's storage open; nmbrs holds one for
  one operation.
  *The owner, later that day: the set gets a distinct type too*, by
  the rule that ended the opaque carrier for fragments (§6 P-3): no
  recognising a value by inspecting an opaque payload. So the set is
  a port type of its own, stated in the manifest, and the
  `admission:` evaluation checks its wire by type at load. That is a
  second new port type and belongs to polydat 0.11.0; the form built
  on the opaque carrier is superseded. Asked of polydat.

- **V-12 A container's elements through the record-field view.**
  *Sent 2026-12-01 and answered the same day: not a missing
  capability.* A list, set or map field of a record has a bind type
  (`BindType::List`, `Set`, `Map`, with the element type where the
  layout's exemplar states one), and the field view a binder hands a
  host has scalar accessors only. vectordata's reply, read from its
  5.0.0 source:
  - The elements are readable today through the dataset layer's own
    decoder: the record decoded to its node form holds each container
    as its typed elements in stored order (list, set, array, and both
    map encodings). A host reading them that way re-derives nothing.
    It decodes and allocates the whole record, where the binder's
    field-by-field path borrows.
  - An undetermined element type is already reported when the layout
    is made (`Layout::unproven`), with no record read. It reports and
    does not refuse; a host that wants a refusal checks it once when
    it builds its statement.
  - What is absent is only a borrowing element view on the field, a
    fast path. vectordata will not build one without a dataset to
    measure it against, and has put that to its owner.

  So collections were nmbrs's to build, and are built (§5.1): the CQL
  adapter binds a container field from the decoded record and keeps
  single values on the borrowing path.

The record tuple needs nothing new: the existing all-fields binder
gives names, types and values, and the adapter joins the markers.

## 8. Staging

Released on 2026-11-30: stage 1 in full, and to vectordata V-7 to
V-11 (the ground-truth reader, coverage, whole-facet verification, the
window-numbering fix, the label-dataset audit and the admitted-row
set). Polydat 0.11.0 (the fragment
port type) waits for a second go-ahead once vectordata's settled
surface is committed.

1. **Early work, in parallel.**
   - vectordata: V-1 to V-6.
   - polydat, in a compatible release: P-1, P-4, P-5, P-9, on V-2.
   - nmbrs: relevancy (§4.5) and the admission evaluation (§4.8),
     tested against the existing label datasets and synthetic rows.
2. **The literal reference-dataset workload** (§4.9), on polydat's
   compatible release: `coverage`, schema, load, `unfiltered_probe`.
   A live run of the smallest sized profile.
3. **Polydat 0.11.0**: P-2, P-3, P-6, P-8, P-11, on V-1 and V-6.
   Second go-ahead.
4. **Fragment bind point** in `nmbrs-workload` and the CQL adapter,
   against the fixture: single-form (record insert), then multi-form
   (predicate). Acceptance: each statement prepared exactly once,
   before the first cycle; a type mismatch in any form fails
   construction naming the form and the parameter; a form the
   dialect refuses fails construction listing every such form.
5. **The predicated probe and the blueprint pair.** The literal
   workload gains `filtered_probe`; `vector_predicated_blueprint` and
   its CQL implementation follow, held model-equivalent to it by test
   apart from the load. Acceptance on the fixture: a consistent
   dataset passes; a profile below `min_attainable` is refused before
   load; a target that returns a non-admitted row fails `admission`.
   Then live validation against the reference dataset: its smallest
   sized profile as a smoke run of the mixed set (ceiling below 1 by
   construction, so `min_attainable=0`), then a uniform set on a
   profile large enough that its ceiling is 1.0, where strict recall
   is the number to hold a target to. This also answers which forms
   each target serves alongside ANN ordering, which is unverified.
6. **Live neighbors.** Done: nmbrs's interim sentinel filter is
   removed (§4.5).

Carried out through stage 5 but for the literal workload of stage 2,
which the fragment work overtook and the owner dropped (§10 D-17),
and with it the model-equivalence test of stage 5.
The live validation of stage 5 ran on the fixture and on the
reference dataset's smallest sized profile (§5.1); the uniform set on
a profile large enough that its ceiling is 1.0 has not been run.

Not staged in nmbrs: verification of a record dataset's own
consistency. An earlier draft had `vectordata/audit` re-derive
admitted lists and check ground-truth containment and padding. Those
are normative calculations about a dataset and belong to the dataset
toolkit (§7 V-9). The checks `vectordata/audit` already makes for
label datasets (SRD-114) retire into the dataset toolkit under the
same rule (§10 D-8), and are removed from nmbrs (§5.1).

## 9. Open

None of these is a design choice; each is a fact to establish.

- **Q-1 Unverified in polydat.** That a facet which cannot be opened can be made a
  construction error where it is an evaluation panic today; and how
  the survey cache fits the existing facet cache.
- **Q-2 Storage address stability in vectordata — confirmed.** Every
  storage mapping is a plain field or a set-once cell and is never
  replaced, so ranges into it are safe to hand out (V-3).
- **Q-3 Ground truth from older writers and other producers.**
  vectordata's deep dive (V-7) read the current writers: all three
  index facets are fixed-width rows of signed 32-bit entries, live
  entries first in rank order, then `-1` to the end, with `+infinity`
  at the same positions of the paired distances. Older releases'
  writers and ground truth imported under the legacy
  `filtered_neighbor_*` name were not read. V-7's reader makes a row
  that breaks the definition an error, so an unchecked producer cannot
  yield a silently wrong score.
- **Q-4 Row numbering off a zero window — closed by refusal.**
  Unfiltered and prefiltered indices are positions within the
  profile's base window while `metadata_results` ordinals are absolute,
  so the filtered facets cohere only when the window starts at zero.
  vectordata made the incoherent case impossible to produce or read:
  the prefiltered writer refuses such a window, and opening a filtered
  ground truth or the admitted rows for such a profile is refused.
  It did not add support for it, since no dataset has a predicated
  profile over a mid-file window. nmbrs needs no window logic (D-6).
- **Q-5 Where the admission membership test lives — settled** (D-9):
  in vectordata's admitted-row set, which polydat carries on an
  existing opaque wire carrier.
- **Q-7 The unfiltered ground truth and padding — settled** in favor
  of the writers: one row definition for all three ground truths, and
  the verifier no longer refuses padding in an unfiltered one.
- **Q-8 Who keeps the table of host renderers — withdrawn by D-14:
  there is no such table.** What follows is the record of the earlier
  position. polydat had agreed to host it, and has put the ownership to the project owner in its own
  session as theirs to confirm. Its design: link-time entries of two
  kinds, each a name and a renderer whose output is text, one kind a
  function over a template and the other a record codec (the markers
  are in the text; parameter bind types come from the form's binder);
  host table first, then vectordata's packaged names; an
  unknown name refused at construction listing both sets; a duplicate,
  or a host name equal to a packaged one, an error naming both, which
  needs vectordata to expose the list of packaged names. polydat
  re-exports, under its `vectordata` feature, exactly the items
  vectordata names as stable for a host to use, plus what the bind
  path needs: the template, the operator type, the comparand, the
  bind type, both binders and the condition type, the record-field
  view and the shared record bytes. vectordata has told polydat that
  the record-field view and its accessors are committed surface; the
  rest of the wire-level scan module is not re-exported.
  The node enums are exhaustive, so a vectordata release that adds a
  value kind or an operator fails nmbrs's build until the renderer
  handles it. The cost: a
  breaking change to vectordata's types becomes a breaking change to
  polydat's public surface, so such vectordata releases become polydat
  releases.
- **Q-9 Column definitions for types the node cannot carry —
  mostly closed.** The owner ruled that the node types stay
  exhaustive, a new kind being a breaking release, and decimal,
  arbitrary-precision integer and validated text are now value kinds
  of their own in vectordata's working tree, carried as themselves by
  the layout record, so `cql_columns` sees them. One case remains
  where the layout record says less than the layout's exact types: a
  container with an open element type appears empty. A disagreement
  between the column defined and the value bound still fails
  construction at the prepared-statement check.
- **Q-10 Comparands and their fields' types: not a gap.** Raised
  from nmbrs when typing moved to the adapter, and withdrawn. The
  dataset pipeline verifies every published predicate against an
  independent typed database: the metadata is loaded with each column
  typed from its field, each predicate is evaluated there with its
  comparands as literals, and the rows are compared with the
  published admitted rows. The adapter converts comparands at bind
  time on a dataset the toolkit has verified, and tests nothing
  (D-11).
- **Q-11 How the metric breakdown is made — decided: cells** (§10
  D-16, §4.4).
- **Q-12 The literal reference-dataset workload — decided: dropped**
  (§10 D-17).
- **Q-6 Engine support.** Which forms each target serves alongside
  ANN ordering (text and boolean equality, bounded ranges,
  two-condition conjunctions). Stage 5's live run answers it.

## 10. Decided

Settled in review with polydat and vectordata:

- **How the dispenser reaches the inventory.** The compiled program
  exposes it per fragment wire (§4.4).
- ~~**Who owns dialect text.** The adapter.~~ Withdrawn; see D-12.
- **How a fragment value holds its data.** As a shared owner of the
  record's bytes, with no lifetime; values are read from it when the
  adapter binds (§4.3). A host that retained fragment values would
  pin that storage; nmbrs holds a value for one cycle.

Confirmed by vectordata, 2026-11-30: the reference dataset's mixed
predicate set publishes a family per predicate (topical, structural,
bibliographic, control) and a selectivity measured at generation; the
band is the dataset's own half-decade tiling of that selectivity and
is exposed through the census, so no consumer recomputes it
(D-5). The mixed set has 22 forms, and a form's key and the `form`
attribute of uniform profiles come from one function.

Built in vectordata's working tree by the end of 2026-11-30,
unreleased, with its own design references
(`docs/design/srd-ground-truth-rows.md`, and §14 of
`srd-record-binding-and-forms.md`): the ground-truth reader with live
neighbors, depth and coverage (V-7, V-8); the admitted-row set and the
admitted count read without touching the record (V-11); the
whole-facet verification, exhaustive on request (V-9); the window
refusal (V-5); and per-field nullability in the layout. Its
end-to-end test builds a layered predicated dataset and requires it to
pass the exhaustive verification; none of it has been run against the
reference dataset.

Also built there, unreleased: the label-dataset audit (V-10), as
`veks pipeline verify partition-profiles --directory <dataset>`, run
by `veks check` for any dataset that declares partition profiles
(its page: `docs/sysref/commands/verify-partition-profiles.md`); and
the fixture (V-4), a small predicated dataset written by
`vectordata::fixtures::predicated` behind a `fixtures` cargo feature,
with a mixed profile whose ceiling is below 1 (full, short and empty
rows) and a uniform profile whose ceiling is 1. The fixture is
regenerated, not byte-stable, so tests assert its properties and not
its row contents.

The veks audit covers every check of nmbrs's audit under the same
names, over every row, with nmbrs's defect-variant fixture ported as
its test. It differs from nmbrs's in four deliberate ways: a label no
query selects is not a failure; the tie test runs in both directions
(nmbrs's passed a partition row that replaced a strictly nearer
neighbor with a second boundary tie); tail padding is allowed in
partition and filtered ground truths; and the dataset is declared as
veks declares one. It has not been run against a real label dataset.
nmbrs's workload and test are removed once that work is committed
(D-8).

Decided by the project owner, 2026-11-30:

- **D-1 Load: literal first, then neutral.** A literal workload for
  the reference dataset ships on polydat's compatible release; the
  dataset-neutral record-fragment load follows with polydat 0.11.0
  (§4.2, §4.9). *As carried out:* the neutral load is built and the
  literal workload is not, and D-17 drops it.
- **D-2 Fragment values bind from vectordata's values**, so every
  field type a dataset can hold is loadable and filterable (§4.3). The
  alternative, restricting fragments to fields polydat can type, was
  not taken. As later settled in vectordata's session, those values
  are the record's own, typed for the driver by the adapter, and not
  a value type vectordata projects (§7 V-3).
- **D-3 The fixture lives in vectordata-rs** and is published with it
  (§7 V-4).
- **D-4 A separate predicated blueprint.** Predicated search gets its
  own blueprint and CQL implementation, not a new slot in
  `vector_suite_blueprint`, which SRD-108's total-coverage rule would
  force on every implementation of the suite (§4.9).
- **D-5 Band and family are labels read from the dataset** where it
  publishes them as a closed set (§4.4). Built with cells (D-16).
- **D-7 nmbrs makes no normative calculation about a dataset** that
  is not squarely required as a consumer-side test feature. The
  sentinel rule, live depth, the recall ceiling and dataset
  self-consistency move to vectordata, after vectordata has examined
  whether the proposed contract is appropriate (§1, §7 V-7 to V-9).
  `recall_attainable` and the admission check stay: each compares a
  target's result with what the dataset publishes.
- **D-8 `vectordata/audit` retires into the dataset toolkit.** The
  label-dataset audit of SRD-114 is dataset self-consistency, so veks
  takes it over (§7 V-10). nmbrs keeps the workload and its
  defect-variant test until veks covers every check, then removes
  both, as SRD-114 retired the audit binary before it. The vector
  suite's `recall_audit` scenario tests a target and stays;
  `vectordata/inventory` stays.
- **D-9 The admission test reads an admitted-row set from
  vectordata** (V-11), so nmbrs owns neither the search nor the
  ordering assumption. Until it exists, §4.8's search over the list
  wire stands.
- **D-10 vectordata builds the ground-truth reader, coverage, the
  whole-facet verification and the window-numbering fix** in the
  shapes its deep dive recommended (V-7 to V-9, §9 Q-4), and makes
  the zero-window refusal itself.
- **D-11 No re-verification of dataset guarantees on the measured
  path** (§1). Decided when a per-record null check was proposed for
  the record-field nodes: the reference dataset's survey shows no
  nulls in its integer and boolean fields, the publishing standards
  are what make that so, and a per-record check would spend compute in
  the load being measured to re-establish it. The nodes read what the
  layout declares. Consequences elsewhere: relevancy does not check
  what the ground-truth reader delivers; vectordata's read calls and
  values should not validate per read what its verification
  establishes (the ground-truth reader's malformed-row error and the
  admitted-row set's ascending check are for vectordata to move to
  verification); polydat has no null-scalar problem to solve for P-1.
  *vectordata's response, 2026-11-30:* agreed, and changing all
  three of its read paths. The ground-truth reader returns the entries
  before the first negative entry and checks nothing else; the full
  row definition is checked by its verifier, for every row of all
  three ground truths. The admitted-row set does not read its record
  when made (on the reference dataset an admitted list averages about
  5.7 MB per query at the largest profile and can reach roughly
  160 MB, so an order pass per query would have dominated the
  measurement); order is checked in verification, by default on a
  spread of queries and exhaustively on request. Records are checked
  against the layout once, at resolve. A layout will carry, per field,
  never-null, nullable or unknown, taken from the producer's schema;
  the reference dataset's source declares all fifteen fields
  never-null, and its converter cannot write a null for such a column.
  One per-record comparison remains in vectordata's binder, pending
  the owner's view: the count of fields bound against the binder's
  count, without which a short record would yield nulls that were
  never in the data.
- **D-12 Statement text is a rendering of the AST, through
  vectordata's rendering stage.** The project owner, correcting the
  review's conclusion: "we are expecting adopters to be able to
  provide if needed, the rendering stage using the AST-enabled first
  stage, but we also want packaged implementations of those renderers
  to be usable by name in downstream systems. This is a downstream
  concern so long as the trait abstractions are in place at the
  foundational level." So a renderer for a dialect's parameterised
  clause, values tuple and column definitions implements vectordata's
  rendering trait over the AST and is selected by name, as the
  packaged renderers are. A downstream crate may supply one; it is
  still a renderer under that trait, not adapter code over a condition
  list. vectordata provides the AST stage, the trait (fallible, so a
  renderer can refuse what its dialect cannot express, and able to
  yield text with markers together with the values for them) and
  by-name resolution. The first draft of this SRD had this right; the
  review moved away from it without either side having read
  vectordata's `docs/sysref/10-anode-codec.md`.
  *polydat's preliminary position on by-name selection, awaiting
  vectordata's trait:* one registry, vectordata's, with polydat
  re-exporting the trait and the registration entry point; link-time
  registration, as nmbrs already registers its adapter nodes, so a
  host's renderers exist before any program compiles; the renderer
  name a constant argument of the fragment source, an unknown name
  refused at construction listing the registered ones; the set of
  rendered forms closed at construction, so a cycle yields an index
  into the inventory plus values and never new text; a form the
  renderer cannot produce reported from the survey with its count and
  reason; no two renderers under one name. The inline rendering
  (§4.6) is the same mechanism with a renderer that has no markers.
  *Resolved against vectordata's surface, 2026-11-30:* there is no
  new trait. A record is rendered by the existing record codec and a
  predicate by a walk over its form's template, and the sections
  above are written to that. Open is only who keeps the table of host
  renderers (§9 Q-8).
- **D-13 A fragment is not a passed-through piece of syntax.**
  Decided with the go-ahead for polydat 0.11.0. The owner: "proper
  prepared statement construction which is efficient because it
  bypasses reparsing or opaque string forms (for named, bound
  parameters) is not possible if we simply have polydat pass through
  a syntax fragment. Syntax fragment should be yielded by the second
  stage predicate conditioning which is applied as a vernacular
  against the predicate and metadata ASTs." So the syntax is the
  output of vectordata's second stage, a vernacular applied to the
  predicate or metadata AST, and it arrives with its parameters as
  structure: named, typed, and tied to the condition or field each
  binds. An adapter builds and binds a prepared statement from that
  structure and never recovers parameters from the text. The earlier
  wording, in which a renderer returned text and the parameter types
  were read separately from the form's binder, is replaced (§4.3,
  §6 P-3 and P-11).
  *What exists, as vectordata read it from its 5.0.0 release:* the
  parameter list is already structure. A form's binder gives its
  conditions in canonical order, each with field, parameter name,
  operator, bind type and arity, and a record binder gives names and
  bind types in bind order; the second-stage contract leaves a
  renderer's output type open, so a rendering that is more than text
  needs no new trait. What does not exist is a type holding the
  syntax and the parameter list together, or anything that says how a
  dialect wrote a condition's values (one marker each, or one list).
  *Open, for the owner:* where that pairing is defined. polydat would
  have it in vectordata. vectordata's own binding design lists
  "vectordata knowing any driver" and a form implying a statement as
  non-goals and says dialect text is the adapter's, so placing a
  statement-fragment type there changes that design; vectordata
  suggests at most the dialect-neutral half beside its binder, and
  has put the question to the owner.
- **D-14 Text by built-in vernacular; structure for everything
  else.** The owner, settling where a rendering is defined: "polydat
  should allow the user to pick the vernacular representation from
  those that are built-in for string serializations which are already
  supported. In a separate set of functions, it should allow (and
  re-export) the vectordata anode type system so that a structurally
  aware predicate implementation can apply its own ast-to-form
  transforms as needed (and rely on the variant index to avoid
  reprocessing structure)". So polydat has two separate sets of
  functions. One yields text in a packaged vernacular chosen by name
  (§4.6, §6 P-6). The other yields structure: the forms of a facet
  with their templates and binders, a predicate's form index, and its
  record (§6 P-3), over vectordata's types as polydat re-exports them
  (§6 P-11). The CQL adapter is the structurally aware
  implementation: it transforms each form's template into a prepared
  statement once, keyed by form index, and binds by index per cycle
  (§4.3). This answers D-13's open question with neither: no
  rendering type is defined in vectordata or in polydat, because
  syntax never crosses polydat. It withdraws the table of host
  renderers (§9 Q-8), the `cql_prepared` renderer name and the
  blueprint's `renderer` parameter, and it narrows D-12: an adopter's
  dialect is a transform over the AST in the adopter's own code, not
  a renderer registered by name.
- **D-15 Distinct types, and vectordata's own.** Three rulings by
  the owner on how structure reaches nmbrs. (a) "the
  structurally-aware and the opaque serialization pathways SHOULD be
  distinct. Let's avoid duck typing here": a structural value has a
  declared type, and nmbrs recognises a bind point from it, never by
  inspecting a value (§6 P-3). (b) The admitted-row set gets a
  distinct type too (§7 V-11). (c) "The underlying types exposed by
  vectordata should be preserved as much as possible for
  type-specific handling without duck-type-interrogation at the nmbrs
  level. At least try. Let's not complicate the surface of polydat as
  it exposes vectordata types if we can help it." So what nmbrs
  handles are vectordata's types, reached by static type and not by
  downcast: the census and its forms, the template, the binders, the
  layout, the shared record bytes, the ordinal set. polydat adds a
  type of its own only where vectordata has none, and keeps the
  nodes and port types for this to the fewest that state a wire's
  type in the manifest. How far polydat can go is its to report.
  *polydat's design in reply, an opinion and not built:* all of it
  can be done. Port types `admitted_rows`, `fragment` and `forms`
  state what a wire carries. One new value variant holds a public
  enum whose variants are vectordata's types directly: the ordinal
  set itself for admitted rows (polydat's wrapper of stage 1 goes
  away); for the inventory a struct of two public fields, the census
  and the layout, from which nmbrs asks each form for its binder
  itself, so an unbindable form is simply the error from that call;
  and for a fragment the inventory, a form index and the record's
  shared bytes. That last pairing is the one type polydat adds,
  because vectordata has no value meaning "this form of this census,
  for this record". None of it has methods of polydat's own, and
  nmbrs matches on it with no downcast. Not verified by polydat: that
  a new value variant travels through every engine's compiled tiers,
  which it names as the main risk; and that it fits polydat's size
  budget for a value without an allocation per cycle for a fragment.
  The cost polydat names: vectordata's types become part of polydat's
  value type, so every breaking vectordata release is a breaking
  polydat release.
- **D-16 The metric breakdown is made with cells** (2026-12-01,
  closing §9 Q-11). An op places its own measurements in a
  dimensional cell, by the mechanism a declared metric already uses
  (`dimensions:` on the phase, `cell:` on the op). The alternative,
  instruments in the runtime that know of fragments and label
  themselves, was not taken: it would be a second way to label a
  metric from data. Built for form, family and band (§4.4); the form
  key node arrived in polydat 0.12.0.
- **D-17 No literal reference-dataset workload** (2026-12-01, closing
  §9 Q-12). The fragment work arrived before it was needed, and the
  blueprint pair has had its live runs directly. It would have named
  one dataset's fields and defaulted to a dataset name that is not
  public. The fixture tests and the live runs stand as the pair's
  proof; D-1's first step is withdrawn.
- **D-6, as carried out:** the refusal below is made by vectordata
  when a filtered ground truth or the admitted rows are opened (Q-4),
  not by the workload, and polydat's P-9 is not needed by nmbrs.
- **D-6 A profile whose base window does not start at zero is
  refused** until vectordata has verified the window convention
  (§4.9, Q-4).
