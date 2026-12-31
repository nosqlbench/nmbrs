# 64: Report CLI  *(DRAFT — for refinement)*

> **Status: proposal.** Companion to SRD-46 (data model).
> Iterating before code lands.

This SRD specifies the **command-line surface** for SRD-46
report items: the `nmbrs report` family, its subcommands,
their dynamic completion behavior, and the
"render-then-promote-to-workload" workflow.

The motivating premise: SRD-46 says what a report *is* —
plots, tables, text blocks, files — and how it lives in the
workload YAML. SRD-46 does not say how a user **discovers**
the valid grammar from the shell, nor how they **iterate**
on a single report item against the latest session before
committing it to the workload. Both are CLI concerns; both
need the same authoritative grammar to drive them.

Cross-refs: SRD-46 (report data model — load-bearing parent),
SRD-45 (sessions), SRD-60 (CLI surface), SRD-44 (checkpoints
for reproducibility), SRD-47/48 (metricsql for plot/table data).

---

## 1. Goals

1. **Discoverability via shell completion.** `nmbrs report
   plot <TAB>` surfaces every valid directive name, and
   each directive's value position offers the canonical
   value list — palette names, agg functions, metric names
   from the active session, etc. There is no SRD-46 directive
   the user can type into a workload YAML that they cannot
   discover via tab-completion at the CLI.

2. **Iterative single-item rendering.** A user can run one
   `nmbrs report plot recall_at_k10 over limit by profile ...`
   and have exactly that one component rendered into the
   active session directory. No surrounding YAML mutation,
   no rerun of the workload — just the renderer pointed at
   the existing metrics db.

3. **Promote-to-workload as an explicit follow-up.** Once
   the user is happy with a rendered component, they can
   re-invoke the same command with `--add` (and optionally
   `--contextual` and/or `--replace`) and the **exact same
   grammar** is recorded into the workload YAML at the
   appropriate scope.

4. **Single source of truth for grammar.** Tab-completion
   suggestions, CLI argument parsing, and YAML report-block
   parsing all consult the same registry of kinds /
   directives / value providers. Adding a new directive is
   one change, visible in three places.

---

## 2. Subcommand surface

`nmbrs report <kind> <name> [directives...]` is the canonical
form. Each `<kind>` is one of the SRD-46 component kinds:

| Subcommand | Kind | Notes |
| --- | --- | --- |
| `nmbrs report plot <name> ...` | `Plot` | renders PNG + section in markdown |
| `nmbrs report table <name> ...` | `Table` | renders markdown table |
| `nmbrs report text <name> ...` | `Text` | prose section; body via `--body` or `--body-file` |
| `nmbrs report file <stem>` | `File` | scope directive; only meaningful with `--add` |
| `nmbrs report details [<name>]` | `Details` | auto-injected run-context block; explicit form lets the user pin its position |

Plus management subcommands:

| Subcommand | Purpose |
| --- | --- |
| `nmbrs report list` | list every named item resolved against `workload=` (or stored in the session db) |
| `nmbrs report all` | render every named item in declaration order |
| `nmbrs report figure <N>` | render the Nth figure-numbered item |
| `nmbrs report show <name>` | print the resolved spec for a named item without rendering |

There are no top-level `nmbrs plot` / `nmbrs table` commands; the
kind-filtered forms are `nmbrs report plot|table|stat` (SRD-46). No
aliases. `nmbrs report stat <glob>` matches the stats of a report by
name and renders the row each is in, once (SRD-116 §4). A row is
rendered by name and takes `--to`; it has no renderer flags, and a
flag given in a name's place is refused with that said.

### 2.0 Amendment 2026-12-02 (bound workload, Run Details, directive help, `--out`, `--clean` by manifest, `--to html` and `stat` implemented)

**The workload a report reads is the bound workload.** When
`workload=` names an implementation, `nmbrs report` resolves its
`implements:` and `extends:` chains exactly as `nmbrs run` does
and reads the report of the result (SRD-108). The items listed and
the files written are those of the run of that same file.

**One output location per report.** A workload's declared report
renders into the session directory, the same directory the run's
automatic rendering wrote to, whichever of its files is named
(blueprint or implementation) and whether or not one is named. A
*synthesized* report (SRD-113, a workload with no `report:` block)
keeps its own `report/` subdirectory, as before. The two were
confused only because an unbound implementation looked like a
workload with no report. Single-item scratch renders keep
`scratch/` (§5.1).

**Run Details on every render.** The Run Details block is written
from the session's stored facts on a re-render as on the run.

**New flags**, on `all`, `<glob>`, `figure` and the kind forms:

| Flag | Effect |
| --- | --- |
| `--out <dir>` | Write the rendering into `<dir>` and leave the session directory untouched. The directory is created; existing files in it that this render does not write are left alone. The session's db is read from a copy, never opened in place (SRD-116 §6, §13). Given with anything that is not a render (a listing, `scratch`, `rename`, `synth`, an ad-hoc flag-form render), it is a usage error. |
| `--clean` | When the render is done, remove this session's report artifacts that the current report no longer declares, printing each: the files of an item the report no longer has, a file an item used to write and no longer does, a report file no group targets any more, and, inside a report file that stays, the section of such an item. Only what the session's report manifest records is a candidate: the metrics database, logs, checkpoints and anything nmbrs did not render are never touched. With `--out`, it applies to `<dir>` and that directory's own manifest. Given with anything that is not a render, it is a usage error. |
| `--to html` | The HTML destination of SRD-116 §7, beside the existing `--to` vocabulary (built 2026-12-30). `nmbrs report all --to html` writes the document for any session. The document is written by a render of the whole report; a render of some items leaves it as it was and names this command. The manifest records it, so `--clean` removes the document of a report that no longer routes to it. |

The manifest is `report_manifest.json` in the directory rendered
into: the path and item name of every file a render wrote, and the
anchor and item name of every section it wrote into a report file.
Each writer records what it writes as it writes it, so nothing is in
the manifest because of what it is called. Each render rewrites the
manifest, adding what it wrote to what was recorded before; the run
adds the table summaries it writes as it ends. A session rendered
before the manifest existed has none, and `--clean` on it removes
nothing and says why.

**What `--clean` removes** (built 2026-12-30). The removal comes
after the render, because one of its cases is known only then:

| Recorded | Removed when |
| --- | --- |
| a file or a section of an item | the report no longer has the item; or the item was rendered without a failure by this command and did not write it (its `as` stem changed) |
| a table summary the run wrote for an item | the report no longer has the item (a render of the item never rewrites it) |
| a report file | no group of the report targets it |
| a section no item owns (Run Details) | never |

An item that failed to render keeps what it wrote before. A path in
the manifest that is not a plain path under the manifest's own
directory is left alone and reported.

**Several sessions.** `--db` and the session flags may be given more
than once (and `--db` takes a comma list). A render then reads the
sessions together as one report and requires `--out` (SRD-116 §13).
A session named twice, by its directory and by its db, is one
session. `report table` and `report plot` given several dbs read
the same view: every series of every session, each with its
`session` label, so a query aggregates over the sessions or itemizes
them as it does any other dimension. Sessions are read from copies,
which the command removes when it is done. `report table --create`
stores a table in a session's db, and is refused with several.

**A table stored with `--create`** (`report table --name <NAME>
--create <spec>`) is a table item of the session's report (ruling of
2026-12-31). It is kept as the session's row `summary.<NAME>` and is
placed after the items the report declares, in name order, so the
figure numbers of the declared items do not move when a table is
stored. Every form of the command reads the same items from the one
resolver, so every form shows the same set: `report list`, `report
all`, `report table all`, `report table <NAME>`, `report <NAME>`,
`report figure <N>`, and the table renderer's own flags (`report table
--name <NAME>`, a bare `report table`, `report table --db <db> all`).
This holds whichever source the report's own items come from: a
workload file named on the command line, the items the session stored,
or its stored workload source. A session whose workload declares no
report has its stored tables after the tables the report synthesizes
for it, and after nothing where it synthesizes none. The table
renderer's own flags show the synthesized tables as well, as the
selector forms do. The listing marks a stored
table as stored, and the command's opening line says how many of the
items are. The render at the end of a later execution of the session
(`resume`, `refine`) is the same pipeline as `report all`, and renders
them with the rest.

A stored table's `{name}` placeholders are filled as a declared item's
are: with the params the session recorded, and a param on the command
line over those. It is written to the default document
(`summary.md`), as an item under no `file` directive is.

Its name may not be one the session's report has an item under, of
any kind: `--create` refuses it. Where the report in hand has an item
under a name a table was stored under earlier (`workload=` names
another report), the report's item is the one read, and a note says
so. Stored again under its name, a table replaces itself: it is
configuration and not a measurement
([SRD-77](77_working_sessions_and_refine.md) §Invariants, 6).

**One selector.** A render takes one selector (`all`, an item's
name, a glob, a figure number), then flags and `name=value` params,
which it hands to each item's renderer. A bare word after the
selector that no flag takes is a usage error naming it: no renderer
reads it, and a render that passed over it would look as if it had
done what was asked (a second session directory left by a shell
glob, say).

**Params on the command line.** `name=value` on a `nmbrs report`
command sets a workload param for that render, over the value the
session recorded, for every item: tables, plots, text and the
document's title alike.

**A `stat` kind** joins the table above (`nmbrs report stat <name>
…`), per SRD-116 §4.

**Help is the grammar.** `nmbrs report <kind> --help` lists every
directive the kind accepts, with values and one line each, from the
vocabulary table of §3. Usage alone is not help.

### 2.1 Component-name positional

Every render subcommand takes the component **name** as a
required positional. This is the SRD-46 canonical name and is
what gets persisted to the workload on `--add`. Names must be
unique across the workload (SRD-46 §"Shared file targets").

For ad-hoc one-shot renders where the user doesn't care
about a name, `--name auto` (or omitting the positional
entirely) generates a timestamped scratch name like
`scratch_20260505_153012` that lands in the session dir but
is rejected by `--add` unless an explicit name is then
supplied via `--name <stem>`.

---

## 3. Directive grammar — CLI ↔ YAML parity

Every SRD-46 directive that can appear in a report-item body
has a corresponding CLI flag, **with identical semantics and
identical value vocabulary**. The mapping is mechanical:

| YAML directive | CLI flag |
| --- | --- |
| `over <key>` | `--over <key>` |
| `by <key1>,<key2>` / `by *` | `--by <list>` |
| `where <k>=<v>,...` | `--where <list>` |
| `agg=<fn>` | `--agg <fn>` |
| `label "<text>"` | `--label <text>` |
| `palette <name\|N>` | `--palette <ref>` |
| `line=<style>` | `--line <style>` |
| `width=<n>` | `--width <n>` |
| `marker=<shape>` | `--marker <shape>` |
| `size=<n>` | `--size <n>` |
| `color=#RRGGBB` | `--color <hex>` |
| `xlabel="..."` | `--xlabel <text>` |
| `ylabel="..."` | `--ylabel <text>` |
| `xscale=<linear\|log>` | `--xscale <scale>` |
| `yscale=<linear\|log>` | `--yscale <scale>` |
| `as <stem>` | `--as <stem>` |
| `series <key>=<val> {...}` | `--series <key>=<val>:<json>` (repeatable) |
| `defaults <directives>` | not on item subcommand; lives on parent group |

The CLI parser turns the flag-form into the exact same
`ReportItem` AST node that the YAML parser produces. That
AST node is what gets rendered, and what gets serialised
back to YAML on `--add`. There is one shape, one renderer,
one promotion path.

### 3.1 Why flag-form, not directive-string-form

CLIs that accept `nmbrs report plot recall over limit by
profile where dataset=example` look ergonomic at a demo but
fight the shell:

- spaces inside quoted directives don't survive
  word-splitting cleanly,
- shell completion has to know which positional starts the
  directive blob and walk the body parser every keystroke,
- `--add` writing the same string back faithfully requires a
  round-trip serializer with quote-escape rules.

Flag-form ducks all three. The user can type
`--label "p99 latency"` once and never worry about where
that label ends. Tab completion knows `--<TAB>` always
offers directives. `--add` knows each flag maps to one AST
field and serializes back deterministically.

The directive-string form remains valid in YAML (SRD-46 §3
unchanged); the CLI just doesn't accept that flavor.

---

## 4. Dynamic completion

### 4.1 Tap progression

`nmbrs report` is **Tap 2** (secondary commands, post-run
analysis), matching `nmbrs summary` today.

### 4.2 Completion cascade

Completion at each cursor position is decided by three
inputs, in order:

1. **The kind subcommand** in the current command line.
   `nmbrs report plot --<TAB>` offers plot-applicable
   directive flags only; `--xlabel` doesn't appear under
   `nmbrs report table`.
2. **The active session db.** Resolved from
   `--db <path>` / `--session <name>` / `logs/latest`
   (in that order). Metric names, x-axis keys, series keys,
   filter values are sourced from this db's schema and
   sample of recent rows.
3. **The optional `workload=<path>`.** When passed, name
   completion includes already-defined item names (so the
   user can `--replace` an existing one).

### 4.3 Value providers per flag

| Flag | Value provider |
| --- | --- |
| `--over` | distinct label keys observed in metrics db |
| `--by` | same — multi-valued, comma-separated |
| `--where` | `key=` completes to a label key, then `=<TAB>` to its observed values |
| `--agg` | closed set: `mean min max p50 p99 sum count` |
| `--palette` | closed set: `wong cividis_5 ibm tol_bright tol_high_contrast tol_light tol_muted viridis_5` plus numeric indices, and `light_dark` (by name only; the palette of the HTML document, SRD-116 §7) |
| `--line` | closed set: `solid dashed dotted dashdot none` |
| `--marker` | closed set: `auto none circle square triangle diamond plus cross` (`auto` = per-series shape cycle) |
| `--xscale` / `--yscale` | closed set: `linear log` |
| `--metric` (positional after kind name) | metric names from the active db, filtered by kind |
| `--name` (on `list`/`show`/`figure`/--add) | item names already defined in the workload + items already persisted in the session db |
| `workload=` | filesystem walk for `*.yaml` / `*.yml` |
| `--session` | session names under `logs/` |

Closed sets live in one Rust source-of-truth (likely
`nmbrs_workload::report::vocab`) consulted by both the CLI
parser (for validation) and the completion node (for
suggestions). Adding a new palette adds it once; both
surfaces update.

### 4.4 Discovery walk

The intended flow:

```
nmbrs report <TAB>           → plot table text file details list all show figure ...
nmbrs report plot <TAB>      → (existing names) auto
nmbrs report plot recall_q1 --<TAB>
                            → --over --by --where --agg --label --palette ...
nmbrs report plot recall_q1 --over <TAB>
                            → cycle limit profile dataset ... (label keys in db)
nmbrs report plot recall_q1 --over limit --by <TAB>
                            → profile dataset table optimize_for ...
```

The user reaches the full SRD-46 grammar without leaving
the shell, without reading the SRD, and without
trial-and-error YAML edits.

---

## 5. Output destination

### 5.1 Default (no `--add`)

Each render subcommand writes its output **into the active
session directory** under a deterministic filename:

- Plot: `<session>/plot_<name>.png` plus a markdown stub at
  `<session>/scratch/<name>.md` containing only the figure's
  anchored section. The stub is for review; nothing
  otherwise consumes it.
- Table: `<session>/table_<name>.md`.
- Text: `<session>/scratch/<name>.md`.
- File: render-time no-op; only meaningful at promote time.
- Details: `<session>/scratch/details_<name>.md`.

The `scratch/` subdirectory keeps single-component renders
out of the way of `summary.md` (which is the assembled
report) so users can iterate without churn.

`<session>` resolves via the same precedence as elsewhere:
`--session <name>` → `--db <path>`'s parent → `logs/latest`
symlink → error if none exists.

### 5.2 With `--add`

The render still happens (so the user gets immediate visual
confirmation that the spec is valid). Additionally, the
spec is serialised back into the referenced workload YAML.
See §6.

### 5.3 Standard output

`--stdout` skips file writing for `text` and `table` items
and prints to stdout instead. Plots reject `--stdout`
(binary PNG to a terminal is hostile); `--ascii` is the
plot equivalent and dispatches to the existing terminal
plotter.

---

## 6. Promotion to workload (`--add`)

`--add` records the just-rendered item into a workload YAML
file. The default target is the workload that produced the
active session — discoverable from the session's
`checkpoint.json` (`workload_path` field). Override via
`workload=<path>` (the same kv `nmbrs run` takes; `--workload` is
not a flag).

### 6.1 Anchor selection

The promotion code must pick **which `report:` block** to
attach the new item to. There are three orthogonal ways to
specify an anchor:

| Form | Behavior |
| --- | --- |
| `--add` (no anchor flag) | Workload root — top-level `report:`. Always-safe default. |
| `--add --at <scope>` | Explicit named scope. Forms below. |
| `--add --contextual <mode>` | Derive the anchor from the active session's data. Modes below. |

**`--at <scope>`** names a specific instance:

- `--at root` — explicit form of the bare default.
- `--at scenario:<name>` — named scenario's `report:`.
- `--at phase:<name>` — named phase's `report:`.
- `--at op:<phase>.<op>` — named op-template's `report:`.

If the named scope doesn't exist in the workload, the CLI
errors and lists the candidates that *do* exist.

**`--contextual <mode>`** derives the anchor from the
session's dispatch tree by walking the item's metric
references:

| Mode | Behavior |
| --- | --- |
| `--contextual auto` | Walk → pick the most-specific scope that uniquely covers the data. |
| `--contextual root` | Force root anchor. |
| `--contextual scenario` | Force scenario level — error if the data spans scenarios. |
| `--contextual phase` | Force phase level — error if the data spans phases. |
| `--contextual op` | Force op-template level — error if the data spans op-templates. |

The `auto` walk is deterministic:

1. List every (scenario, phase, op-template) tuple in the
   active session that emitted at least one row matching the
   item's `where`/`by` filter.
2. If the tuples all share scenario+phase+op-template,
   anchor at the op.
3. Else if they share scenario+phase, anchor at the phase.
4. Else if they share scenario, anchor at the scenario.
5. Else (span scenarios) — anchor at root.

The forced modes (`scenario` / `phase` / `op`) run the same
walk but **fail loudly** if the resolved level is coarser
than the requested one. Rationale: when the user names a
level, they're expressing an intent that the data must
support; silently coarsening the anchor would put the
report at a different scope than the user asked for.

`--at` and `--contextual` are mutually exclusive — passing
both is a usage error. The walk is side-effect-free; the
chosen anchor is printed before the YAML write.
`--dry-run` prints anchor + diff without writing.

### 6.2 Group selection

A `report:` block contains user-named groups (SRD-46 §3).
The CLI defaults to a group named `cli_added` if no group
target is specified — keeps round-trip stable, lets the
user move items by hand later. Override with
`--group <name>`.

### 6.3 Name collision

Item names are unique across the workload (SRD-46
§"Shared file targets — the 'net' rule"). The CLI:

- with no flag, refuses to add when a same-named item
  already exists, pointing the user at `--replace` or
  `--name <other>`;
- with `--replace`, overwrites the existing item's spec
  in-place at its existing anchor (regardless of whether
  the chosen anchor matches — the existing site wins, with
  a note printed);
- with `--rename <new>`, renames the new item and proceeds
  without conflict.

`--replace` is the unambiguous flag. No silent overwrite.

### 6.4 Edit mechanics

Workload YAML promotion is an **AST-preserving edit**: the
YAML library reads the file, the report block at the
chosen anchor is mutated, and the file is rewritten. This
must:

- preserve comments and ordering of unrelated keys,
- preserve quote style on existing scalars,
- emit the new item as a single multi-line block scalar
  (`|`) under its group, matching SRD-46's example shape,
- pass `parse_workload` after the edit.

The post-edit roundtrip parse is mandatory; if it fails
the file is restored from the in-memory pre-edit copy and
the CLI errors with the parser's diagnostic.

### 6.5 Backup + locking on every workload mutation

Every workload-mutating CLI invocation (`--add`,
`--replace`, `nmbrs report rename`, future `nmbrs report rm`
etc.) writes a **backup of the pre-edit workload** before
touching the on-disk file. Backups use a stable-name
convention so re-running edits doesn't blow up disk under
auto-generated names:

- Path: `<workload>.bak` adjacent to the workload file.
- A second-most-recent backup at `<workload>.bak.prev`
  (so the user always has the previous-previous state
  available — covers the "I just realised that last
  rename was wrong, let me undo two steps" case).
- Rotation: on edit, `<workload>.bak` → `<workload>.bak.prev`,
  then current → `<workload>.bak`, then write the new
  content. Atomic via rename, so an interrupted CLI never
  leaves an inconsistent backup pair.

Two-deep is the policy floor; deeper history belongs in
git, not on the working tree.

**Cooperative file locking** wraps the read → mutate →
roundtrip-parse → write sequence. The lock is held on the
workload file via `flock(LOCK_EX)` (Unix) /
`LockFileEx` (Windows); on contention the second writer
waits up to 5s then errors with the holding-pid (where
known). Locks are advisory — they protect concurrent
`nmbrs` invocations, not arbitrary editors. An open
editor holding the file in a buffer is the user's
responsibility.

### 6.6 `nmbrs report rename <old> <new>`

In-place rename of an existing item across the workload.
Mechanics mirror `--add --replace`:

1. Locate the existing item by `<old>` name. Error if not
   found.
2. Re-anchor stays at the existing site (rename is a name
   change, not a scope change).
3. Update the item's name token and any
   anchor-cross-references (e.g. shared-target-file
   anchors that name the item — the SRD-46 `{#anchor}`
   tokens in markdown are derived from name and update
   automatically; nothing inside the YAML body needs
   patching today, but the rename pass scans for future
   forward-references).
4. Same backup + lock + roundtrip-parse as §6.4 / §6.5.
5. Reject if `<new>` is already in use unless `--replace`
   is also passed (`--replace` here means "drop the
   existing item under `<new>` and rename `<old>` over
   it"). That's a destructive operation; it's spelled out
   explicitly so it can't happen by accident.

`nmbrs report rename` does **not** render anything — it's a
pure metadata edit. To re-render after rename, run the
appropriate `nmbrs report <kind> <new>` (no `--add`).

---

## 7. The "scratch" lifecycle

Items rendered without `--add` live under
`<session>/scratch/`. They are **session-local**,
disposable, and out of `summary.md`'s assembly path.

`nmbrs report scratch list` lists scratch items in the
active session.

`nmbrs report scratch promote <name> [--add ...]` is sugar
for `nmbrs report show <session-stored-name> --add ...`,
turning a scratch item into a workload definition without
re-typing every directive.

`nmbrs report scratch clean` deletes the scratch directory.

Scratch items don't collide with workload-defined names —
they live in their own namespace per session.

---

## 8. Idempotence + reproducibility

A given `nmbrs report ...` invocation must produce the same
artifact bytes given the same session db. This is already
true of the underlying renderers; the CLI's contribution is:

- not embedding wall-clock timestamps in the artifact body
  unless the user asked (`--include-timestamp`),
- preserving directive order in the YAML emission so a
  promoted spec round-trips through `parse → emit → parse`
  to an equal AST.

### 8.1 Replay against historical sessions

`--session <name>` accepts any session under `logs/`, not
just `latest`. Reports of a six-month-old run remain
renderable as long as the metrics db is intact.

The session's checkpoint.json carries the `workload_path`;
the CLI uses that for `--add` discovery unless overridden.
When the workload no longer exists at that path, `--add`
errors and points the user at `workload=`.

---

## 9. Error semantics

| Situation | Behavior |
| --- | --- |
| Invalid directive | Reject at parse, name the bad token, exit 2 |
| Metric name not in active db | Render with empty data + warn; user often wants this during dev |
| `where`/`by` key absent from db | Same — empty render + warn |
| `--contextual` finds no matching tuples | Error: "no scope in session emitted rows matching this item" |
| `--add` on a workload that fails to round-trip parse | Restore + error |
| Name collision without `--replace` | Error: "name X already defined at scenario:foo; use --replace or --rename" |
| Active session not resolvable | Error: "no active session — pass --session or run a workload first" |

No silent fall-through. Every input is acted on or
explicitly rejected (cf. memory: "Never Ignore Silently").

---

## 10. Implementation pointers

- **Single grammar registry.** A new module
  `nmbrs-workload::report::vocab` exposes:
  - `KINDS: &[Kind]`
  - `directives_for(kind) -> &[Directive]` where
    `Directive { flag, yaml_directive, value_provider, ... }`
  - `value_vocabulary(kind, flag) -> ValueProvider`
  consumed by:
  - `crates/nmbrs/src/completion.rs::report_node()` for completion,
  - `crates/nmbrs/src/report_cmd.rs` for arg parsing,
  - `crates/nmbrs-workload/src/report.rs` for YAML parsing,
  - the `--add` emitter for YAML round-trip.

- **Workload mutation primitive.** `nmbrs-workload::edit`
  (new module) exposes the read → lock → backup-rotate →
  mutate → roundtrip-parse → write transaction as a single
  function. `--add`, `--replace`, and `nmbrs report rename`
  all dispatch into it; tests don't reach for backup files
  individually. Failure at any step restores from the
  in-memory pre-edit copy and rotates the backup pair
  back.

- **AST and emitter symmetry.** `ReportItem::to_yaml_directive_string()`
  is the round-trip serialiser; it must be tested against
  every shape the parser accepts (round-trip property test).

- **Session resolution helper.** Already exists in spirit
  across `replay.rs` / `summary.rs`; consolidate into one
  `nmbrs_runtime::session::resolve_active(args, env) -> SessionHandle`
  that all post-run commands share.

- **Workload edit.** Use a YAML AST library that preserves
  comments. Cannot use `serde_yaml` directly (lossy on
  round-trip); evaluate `yaml-rust2` or `marked-yaml` for
  the AST-preserving path. This is the riskiest piece of
  the implementation — likely a separate push from the
  rendering work.

---

## 11. Resolved design decisions

The following questions were raised during initial review
and resolved before this draft. Captured here so the
rationale survives:

- **Multi-add: not supported.** A single CLI invocation
  promotes at most one item. Chaining via repeated
  `--also` shapes complicates error handling and provides
  no leverage over running the CLI twice.
- **Anchor selection model:** root is the bare-`--add`
  default, `--at <named-scope>` names a specific instance,
  and `--contextual <mode>` derives the anchor from session
  data (`auto` walks to the most-specific unique scope;
  `root` / `scenario` / `phase` / `op` force a level and
  hard-error if the data doesn't support it). See §6.1.
- **`figure N` does not drive `--add`.** Figure numbers
  shift as items move; only stable item names anchor a
  promotion. `nmbrs report figure 3` is render-only.
- **Backup + locking on every workload mutation.** Every
  `--add` / `--replace` / `rename` writes
  `<workload>.bak` (rotating `<workload>.bak.prev` to keep
  a two-deep stable history) under a cooperative file
  lock that serialises concurrent `nmbrs` writers. See §6.5.
- **`nmbrs report rename` is in scope.** Detailed in §6.6
  alongside the other promotion flows; not parked.
---

## 12. Acceptance test sketch

A lightweight end-to-end script that proves the contract:

```text
1. Run a tiny workload with no `report:` block.
2. nmbrs report plot demo --over cycle --metric throughput
   → produces logs/<session>/scratch/demo.md and
     logs/<session>/plot_demo.png. No workload mutation.
3. nmbrs report plot demo --over cycle --metric throughput \
                        --label "Demo" --add
   → re-renders identical artifact + writes
     `report.cli_added.demo: |\n  plot demo\n    over cycle\n    metric=throughput\n    label "Demo"`
     to the workload's root report block. Backup at
     <workload>.bak holds the pre-edit content.
4. nmbrs report plot demo --over cycle --metric throughput \
                        --label "Demo v2" --add
   → errors with "name 'demo' already defined at root; pass
     --replace or --rename".
5. nmbrs report plot demo --over cycle --metric throughput \
                        --label "Demo v2" --add --replace
   → in-place updates the existing block's `label`. Backup
     pair rotates: <workload>.bak → .bak.prev, current
     state → .bak.
6. nmbrs report rename demo demo_v2
   → renames the item across the workload. Same
     backup-rotate transaction as --add.
7. nmbrs report plot demo_v3 --over cycle --metric throughput \
                            --add --contextual scenario
   → errors if no scenario in the active session uniquely
     covers the row stream; otherwise anchors the new item
     at the chosen scenario's `report:`.
8. parse_workload(workload_path) succeeds at every step.
9. Run two `--add` invocations concurrently against the
   same workload: only one wins per round; the other waits
   on the cooperative lock or errors with the holding pid
   after a 5s timeout. Backup pair never appears
   half-written.
```

Plus per-directive completion tests asserting that `<TAB>`
at every prefix offers the closed-set or db-derived value
list documented in §4.3.
