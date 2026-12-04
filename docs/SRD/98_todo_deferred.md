# SRD-98 — Deferred work

**Status:** living TODO list
**Owner:** project-wide
**Cross-refs:** the SRD each item attaches to (named in the
  item heading)

---

## Purpose

Features whose design has been settled (or is sufficiently
sketched) but which are not on the active implementation
queue. Each entry names:

- the SRD it slots into,
- the rough shape of the work,
- the constraint that lets us defer it without breaking
  current behavior,
- and the trigger that should reactivate the work.

Don't park ambiguous design questions here — those go in a
design memo until decided. Items here are concrete tasks
waiting for capacity.

---

## Tier 2 checkpointing — opaque cursor-state snapshot
(SRD-44)

**Shape.** The current Tier 1 implementation skips wholly-
completed phases on resume by matching `(yaml_path, polydat_hash,
op_hash)` identity. Tier 2 adds resumption *inside* a phase:
each cycle source captures an opaque cursor token at
checkpoint-flush time, the writer persists it alongside the
phase identity, and resume restores the cursor so the phase
continues from where it left off rather than restarting.

**What it depends on.** A `CursorSource` trait that exposes
`snapshot()` / `restore(opaque_blob)` on every cycle source
the runtime supports (sequential, hashed, GK-driven,
do-loop). For sources without a stable "where am I" notion,
the trait reports `Snapshot::Unsupported` and resume falls
back to Tier 1 behavior (full re-run).

**Why deferred.** Tier 1 covers the common operator workflow
(crash → fix → resume from the next *phase*). Per-cycle
resume helps on long phases but the engineering surface
includes per-source serialization, cross-process trim of the
metrics db past the cursor point, and a contract for what
"the same cursor in a different run" means. None of that is
load-bearing for current users.

**Reactivation trigger.** Operator hits a long phase that
takes hours to re-run after a transient fault, *and* the
phase's cycle source has a meaningful per-cycle resume
point.

---

## `verify:` op runtime support check
(SRD-44 §"Verify op")

**Shape.** Before honoring a saved `Completed` phase status
on resume, the planner runs the workload's `verify:` op
against the prior session's data. If verify fails, the
phase is reclassified `Incomplete` and re-runs. If verify
passes, the skip stands.

**What it depends on.** A standardized `verify:` op
contract — at minimum: a deterministic op declaration that
returns ok/error against the metrics db or the upstream
data store. Currently `verify` exists as an op kind but
isn't wired to the resume planner.

**Why deferred.** The skip-by-identity rule (yaml_path +
polydat_hash + op_hash) is sound when the workload and runtime
haven't changed between runs. Adding verify is belt-and-
suspenders for cases where the *underlying data* changed
between runs (which the identity check can't detect). Most
operators don't have this concern; the feature is a
correctness-paranoia tier.

**Reactivation trigger.** A user reports a resume that
silently kept stale data — or a workload class emerges
where the upstream store can drift between runs.

---

## Do-loop checkpointing
(SRD-44 §"Resume protocol")

**Shape.** Today, declaring `checkpoint: idempotent` on a
phase that lives inside a `do_while` / `do_until` loop is
rejected at workload-load time (SRD-44 + task #165). The
deferred extension snapshots the loop's interior coordinates
(iteration counter, accumulator) and resumes from the next
unfinished iteration.

**What it depends on.** A loop-coordinate cursor type that
extends Tier 2's `CursorSource` to multi-axis state, plus a
contract for "what iteration is `Completed`" — a phase
inside a loop has many incarnations, each of which needs its
own status entry.

**Why deferred.** The current behavior — reject the
combination at load time — is safe and explicit. Operators
who need a do-loop'd phase to skip on resume can wrap the
loop with explicit identity. Implementing this needs both
Tier 2's cursor machinery and a richer phase-identity
schema; no single user request is blocked on it today.

**Reactivation trigger.** A user actively wants resumable
loops and the Tier 2 cursor work has landed.

---

## Plot multi-axis: rail-tick rendering for axis 3+

SRD-65 ships `y3` and `y4` directives end-to-end — parsing,
storage (in `secondary_axes: Vec<AxisOpts>`), per-axis
range/scale resolution, and series rendering via projection
into the primary y-coord. What's missing: the right-side
rail showing tick labels for axis 3+. Today only axis 2
gets a visible rail (plotters' built-in `set_secondary_coord`
provides exactly one); axes 3 and 4 carry their values
implicitly via legend suffixes (`(R2)`, `(R3)`) plus the
per-axis `yN-label:` directive.

Implementation sketch when this lands: bump
`right_y_label_area_size` by ~70px per extra axis at
`draw_chart` time, fetch the chart's pixel-range from
`chart.plotting_area().get_pixel_range()`, and draw text
+ tick marks at the appropriate x-pixel offsets using
`root.draw_text` and `root.draw`. Each axis's tick
positions come from its resolved tick list (or plotters'
default picker on a `RangedCoordf64` we instantiate
purely to get key-points — not for any actual rendering).

## Plot multi-axis: small-multiples / faceting

SRD-65 caps the multi-axis surface at four (`y` + `y2` +
`y3` + `y4`) on a single chart. Beyond that, the legible
shape is faceting (small multiples) rather than stacking
more right-rails. Out of scope until a real workload asks.

When reactivating, decide:
- grammar (`facet by <label>` directive on a plot? a
  separate `grid` item kind?)
- the layout primitive (one image per facet vs a single
  composite image with subplots)
- what's shared vs per-cell (axis ranges? color palette?
  legend?)

## Plot multi-axis: axis-scoped style overrides

SRD-65's `style key=value:directives` is axis-agnostic — a
match against the discriminator label applies to whichever
axis(es) carry that series. If two axes legitimately share
a discriminator key and need different style overrides per
axis, the extension is something like
`style:y2 key=value:directives` to scope the override to a
specific axis. Defer until a workload demonstrates the
collision.

---

## How items leave this list

- A user reports a need that the deferred feature would
  solve → reactivate, file a fresh task on the queue, link
  back here.
- A design discussion changes the shape of the feature →
  update the entry here, don't shadow-implement an old
  design.
- The feature lands → delete the entry from this file and
  add a sentence to the parent SRD pointing at the
  implementation file.

This file should never grow indefinitely. If something has
been here for a year without movement, ask whether the
shape we sketched is still right or whether the item should
be retired entirely.

## Values written into op text are read again as op text

Found 2026-12-04 while giving op text one rule for braces
([SRD-21](21_parameters.md) §"Braces in op text").

The scope resolver (`scope::resolve_placeholders_in_string`) writes a
phase-constant value into a field as plain text, and the readers after
it (the bind-point scanner an adapter runs at dispenser construction,
the cycle-time renderer, the CQL statement walker) divide the whole
field again. A value that holds a brace group is therefore read as op
text where it lands: a param `pattern: '\d{8}'` used as `"{pattern}"`
reaches the later readers as `\d{8}`, which the renderer passes
through and the bind-point scanner refuses. The same holds for a
value that holds `\{`.

A value is data and should never be read as a template. The fix is
for the resolver to write values escaped (`{` as `\{`), which needs
every consumer of a resolved field to be a reader that removes
escapes; several adapters and phase-level settings read resolved
fields directly today. Until then a value that needs a brace group is
written in the field itself, escaped, and not passed through a param.
The CQL map case (`{'class': …}` in a param) is unaffected: a brace
before a quote is literal to every reader.

## `phase_outcomes` keeps one row for a swept phase

Found 2026-12-04 while reading a host series over each activation of
a phase ([SRD-118](118_host_measurement.md) §5.1, §7).

- **What is wrong:** the table's key is `(session, exec_id,
  phase_name, phase_labels)` and the rows are written with an empty
  `phase_labels`, so each activation of a swept phase replaces the row
  of the one before. A session of twelve activations over four phase
  names was left with four rows, each holding one activation's start,
  end and status.
- **Shape of the fix:** write the activation's labels (the sweep's
  coordinates) into `phase_labels`, as the key already expects
  ([SRD-76](76_phase_outcome_disposition.md)), and check what reads the table by
  name alone (`nmbrs replay`, `refine`'s skip validity) against several
  rows per name.
- **Why it can wait:** nothing reads an activation's time from this
  table. Reports and the per-phase reading of SRD-118 take it from the
  activation's own `result_success` samples, which are kept per
  activation.
- **Trigger:** any feature that needs a swept phase's outcomes one by
  one from the store, or a report of statuses per iteration.
