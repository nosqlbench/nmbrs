# SRD-126 — The dry-run floor of `nmbrs check`

**Status:** IMPLEMENTED 2026-12-16.
**Owner:** `nmbrs check` (`nmbrs_workload::verify`, `nmbrs_runtime::check_floor`)
**Amends:** [checking_workloads.md](../guide/checking_workloads.md) (a
workload with no rules is no longer skipped; `requires` gains a dataset form
and, by the amendment of 2026-12-17, an operating-system form)

---

## Why

`nmbrs check` ran only the cases a file declares. A scenario that no case
ran was never loaded by any check. A workload outside `examples/` with no
rules was skipped as "nothing to check". The bundled workloads have almost
no rules, so a polydat release that refused one of their scenarios at load
(`full_cql_vector_sweep.yaml :: idx_sweep`, an `extrema` order over a
cartesian of param sources) passed the whole gate. Only a dry-run sweep run
by hand, outside the gate, found it. That sweep had no expectations, so its
48 intended refusals had to be explained by hand each time it ran.

A dry run is the least a workload can be asked to do (the validation floor):
it loads, binds and walks every phase of a scenario without touching a
target. So the checker asks it of every scenario.

## The rule

For every workload it checks, `nmbrs check` derives one **floor case** for
each scenario that no declared case runs:

- the case is named `dryrun:<scenario>`;
- it runs `dryrun=phase scenario=<scenario>`;
- it passes when the run exits 0.

A declared case **runs** a scenario when its `run` args name it
(`scenario=<s>`). A case with no `scenario=` runs `default`. A `check` case
runs no scenario of its own file. A scenario with a declared case that
runs is held to that case, which may expect a failure; the floor adds
nothing for it. A scenario whose declared cases are skipped (a `requires`
the check cannot meet) falls to the floor, since a dry run needs no
target.

The scenarios are those of the workload as a run loads it: its `extends:`
chain merged and, for an implementation, bound into its blueprint
(SRD-108), so an implementation is dry-run through every scenario of its
blueprint. A workload that declares no `scenarios:` has the one scenario
`default`, as a run of it walks.

The floor applies to every workload, with or without rules, inside
`examples/` or not. A workload with no rules and no floor cases is still
"nothing to check", which is a failure under `examples/` (unchanged) and a
reported skip elsewhere.

## What the floor does not dry-run, and says so

Each of these is a reported outcome, never silence:

| The file is | Outcome |
|---|---|
| a **blueprint** with unbound abstract op slots | one skip: "blueprint: unbound slots […]; its scenarios are dry-run through each implementation" |
| an **op-template library** (`op_templates:` and no `ops:` or `phases:`) | one skip: "op-template library: checked through the workloads that extend it" |
| a **driver manifest** (`drivers/<name>/driver.yaml`, SRD-109) | checked by parsing it as a manifest: a pass, or the parse error as a failure |

A file that is none of these and does not load is a floor failure with
the load error.

## Datasets: `requires dataset {param}`

A scenario that reads a dataset cannot be dry-run where the dataset is not
installed: the walk has to read the dataset to expand a loop over its
profiles. A file says so:

```yaml
#@ requires dataset {dataset} (the vector catalog this suite reads)
```

`{param}` names the workload param whose value is the dataset. The
checker asks polydat whether that dataset resolves, as a run would
(`dataset_group_open`), with the param's declared value:

- **It resolves:** this form adds nothing, and every case runs.
- **It does not:** a declared case is skipped with the reason, as any
  `requires` skips the file's cases. A floor case still runs. If it
  fails because that dataset does not resolve, it is a skip naming the
  dataset, the param and polydat's reason. If it fails any other way,
  it is a failure. So a scenario that reads no dataset (`idx_sweep`) is
  dry-run whether or not the data is here.

Attribution reads the run's own error. It is made only in a file that
declares the dataset, only once the probe has found the dataset absent,
and only for an error that names that dataset as failing to resolve.

`requires dataset` without a `{param}` is refused, and the refusal says
what to write.

## Operating systems: `requires os <name>`

Amendment 2026-12-17. A case that reads something only one operating
system has (`/proc`, a control group) says which it needs:

```yaml
#@ requires os linux (the read: op reads /proc)
```

The checker compares the name with the operating system it is running
on (`std::env::consts::OS`):

- **It is that system:** this form adds nothing, and every case runs.
- **It is another:** a declared case is skipped, saying which system
  was needed, the reason, and which this host is. The floor still runs.

The name is one of `linux`, `macos` and `windows`. Any other, a missing
one, and one written in another case (`Linux`) are refused, and the
refusal lists the names. A free-text `requires a Linux host` was the
form before this one; it skipped the case on every host, Linux included,
because the checker had nothing to test.

## Every other `requires`

Every other `requires <reason>` skips the file's declared cases (it
says they need infrastructure a check does not have). The floor still
runs for such a file, since a dry run touches no target. A file may say
`requires` more than once (a backend and a dataset); each line is one
requirement, and none replaces another.

## Invariants

- **Every scenario is dry-run or held to a declared case.** No scenario of
  a checked workload goes unloaded unless the file is a blueprint, a
  library or a driver manifest, and the check reports which.
- **A skip always says why.** The dataset skip names the dataset and the
  probe's reason. A blueprint skip names its unbound slots.
- **One planner.** The subprocess check, the per-file example trials and
  the in-process example walker get their floor cases from the same
  planner (`verify::plan_floor`) and the same facts provider
  (`nmbrs_runtime::check_floor`).
