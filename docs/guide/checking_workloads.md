# Checking workloads — `nmbrs check`

`nmbrs check` runs a workload (or every workload under a directory) and verifies
its output against rules the workload declares. It exits non-zero on any
failure, so it drops straight into CI — and it's the same verifier the bundled
examples are tested with, so checking your own workload works exactly the way
the project checks its examples.

The target is resolved exactly the way `nmbrs run` resolves `workload=…`: a
file, a directory, or a **bundled catalog name** (`nmbrs describe workloads` /
`--all` lists them). So whatever tab-completion offers for `nmbrs check <TAB>` —
local files *and* catalog names — you can check.

```sh
nmbrs check workload=my_workload.yaml      # one file
nmbrs check examples/cursors/all_cursor/enumerate   # a bundled catalog name (runs by name)
nmbrs check crates/nmbrs/examples/workloads/            # a whole directory (run concurrently)
```

A workload declares its verification rules in **either** of two equivalent
surfaces (a file may use one or both — their cases combine). Both are inert to
`nmbrs run`: comments are comments, and a `verify:` block is an unknown top-level
key the runtime ignores.

## 1. `#@` comment directives

Trailing comments, one directive per line:

```yaml
#@ run scenario=enumerate
#@ expect 50 completed, 0 failed
#@ case overload
#@   run concurrency=32 rate=100000
#@   expect-fail error_rate_exceeded
#@ requires backend (needs a live service to satisfy the poll predicate)
```

## 2. A `verify:` block

The same rules as structured YAML — three equivalent shapes:

```yaml
# a single case (a directive map)
verify: { run: scenario=enumerate, expect: "50 completed, 0 failed" }
```
```yaml
# a list of cases
verify:
  - { case: baseline, run: scenario=baseline, expect: "1 completed, 0 failed" }
  - { case: overload, run: "concurrency=32 rate=100000", expect-fail: error_rate_exceeded }
```
```yaml
# a name-keyed map (the key IS the case name)
verify:
  baseline: { run: scenario=baseline, expect: "1 completed, 0 failed" }
  overload: { expect-fail: error_rate_exceeded }
```

A case in a `verify:` block takes the directives below as its keys, with
the meanings they have in comments, and no other key: a misspelt one is
refused when the file is read, as an unknown `#@` directive is.
`requires` is for the file, so it is written beside the cases and not in
one.

## Directives

| Directive | Meaning |
|---|---|
| `run <args>` | CLI args for this case (`scenario=…`, `key=value`, …). Default: bare. |
| `again <args>` | Run the workload once more in the same sandbox, after `run` and any earlier step, with these args and the session state kept. The invocation before an `again` must succeed; `expect` reads the output of all of them together. Repeatable; in YAML, a string or a list. |
| `retry <args>` | Run the workload once more, as `again` does, after an invocation that **failed**: the invocation before a `retry` must exit non-zero, as the one before an `again` must exit 0. An invocation that does the other stops the case, naming it. `again` and `retry` steps run in the order written. Repeatable; in YAML, a string or a list, read in the order the keys are written. |
| `session cwd` | Do not give the run a session path: its sessions land under the sandbox's own `sessions/`, for behaviour keyed to `sessions/latest`. In YAML, `session: cwd`. |
| `expect <regex>` | A regex that **must** match the run's combined stdout+stderr. Repeatable; in YAML, a string or a list. |
| `expect-fail <regex>` | The run must exit **non-zero** *and* match `<regex>` (for workloads that demonstrate an error). |
| `requires <reason>` | Skip this file's declared cases (e.g. they need external infrastructure); the reason is reported. The dry-run floor still runs. Repeatable: each line is one requirement. |
| `requires dataset {param}` | The cases need the dataset named by the workload param `param`. The check asks whether it resolves: if it does, every case runs; if not, the declared cases are skipped, and a floor case that fails because that dataset does not resolve is skipped too, naming it. |
| `requires os <name>` | The cases need the operating system `name`: `linux`, `macos` or `windows`. On that system every case runs; on another the declared cases are skipped, saying which was needed and which this is. Any other name is refused. |
| `check <path>` | The case runs `nmbrs check` on the file at `<path>`, from this workload's directory, and does not run this workload. Its `expect` / `expect-fail` read what that check printed. Takes no `run`, `again`, `retry` or `session`. |
| `metric <query>` | A query against the session the case's run made, with what its result must be on the lines after it (see [Checking what a run measured](#checking-what-a-run-measured)). Repeatable. Not in a `check` case. |
| `timeout <secs>` | Per-case run timeout (default 90s). |
| `case <name>` | Start a new named case — a file may declare several. |

Each `nmbrs run` is launched in a sandbox working directory with a fresh
`--session-path`, so checks don't depend on prior-run state or pollute your
project. Exit code is `0` when every case passes (skips are fine), non-zero
otherwise.

## Continuing from a failure

A case that shows recovery starts from a run that fails. `retry` is the
step for that: it runs the workload again in the same sandbox, and the
invocation before it must have failed.

```yaml
#@ case the_staircase_resumes_to_completion
#@   session cwd
#@   run
#@   retry resume=sessions/latest
#@   retry resume=sessions/latest
#@   retry resume=sessions/latest
#@   expect value reached threshold 101
#@   expect 3 completed, 0 failed, 0 not run
```

Each invocation is held to the step after it: a failure before a
`retry`, a success before an `again`. The last one is held to the
case's own rules, so a sequence that ends in a failure ends with
`expect-fail`. A case that stops early says which invocation did what:

```text
invocation 2 of 4 succeeded, and the `retry` step after it continues
from a failure (`again` continues from a success)
```

`session cwd` gives the case a directory of its own, so the session the
first invocation leaves is at `sessions/latest` for the next to resume.
`examples/workloads/diagnostics/resume_test.yaml` is the worked example.

## The dry-run floor

Every scenario that no declared case runs is dry-run: `nmbrs check` adds
a case named `dryrun:<scenario>` that runs `dryrun=phase
scenario=<scenario>` and passes when the run exits 0
([SRD-126](../SRD/126_check_dry_run_floor.md)). A case runs the scenario
its `run` args name (`scenario=…`), or `default`. This holds for every
workload, with or without rules, so `nmbrs check` never passes a workload
it did not load.

The scenarios are the workload's as a run loads it: an implementation
(`implements:`) is dry-run through each scenario of its blueprint. Some
files are not dry-run, and the check says which:

- a blueprint with unbound abstract slots: a skip naming them; its
  implementations are dry-run instead;
- a file of `op_templates:` alone: a skip, since the workloads that extend
  it are checked;
- a driver manifest (`drivers/<name>/driver.yaml`): checked by parsing it.

A scenario meant to be refused is declared as a case that expects the
refusal (`run scenario=<s> dryrun=phase` with `expect-fail …`).

## Checking what a run measured

`expect` reads what a run printed. A `metric` rule reads what it
measured: it is a query in the metrics query language, evaluated
against the session's store when the case's run is over.

```yaml
#@ case the_run_measures_what_its_formulas_say
#@   run
#@   expect completed, 0 failed
#@   metric forecast_high / ignoring(family) forecast_low
#@     is 1.2222
#@     within 0.001
#@     series one
#@   metric step_counter_ops
#@     at-least 1
#@     at-most 6
#@     series one
```

The same rules in a `verify:` block:

```yaml
verify:
  the_run_measures_what_its_formulas_say:
    expect: "completed, 0 failed"
    metric:
      - query: forecast_high / ignoring(family) forecast_low
        is: 1.2222
        within: 0.001
        series: one
      - { query: step_counter_ops, at-least: 1, at-most: 6, series: one }
```

The lines after `metric` are the rule's options:

| Option | Meaning |
|---|---|
| `series one` | The query returns exactly one series, and its value satisfies the rule. |
| `series each` | The query returns one or more series, and every value satisfies the rule. |
| `series none` | The query returns no series. Takes none of the options below. |
| `is <n>` with `within <t>` | The value is within `t` of `n`. `within 1%` is that share of `n`; `within 0` is exactly. |
| `at-least <n>` | The value is `n` or more. |
| `at-most <n>` | The value is `n` or less. With `at-least`, a range. |
| `phase <name>` | Read every selector that names no phase for this phase. |
| `phase-samples <mode>` | Read a session's series over each phase: `within`, `overlapping`, `nearest`, `closing`. |

`series` is required, and there is no default. A query that returns
nothing fails `series one` and `series each`, so a measure that was
never recorded cannot pass as though it were in range. `is` always
takes `within`.

Each series is read at its last sample of the run. A range of time is
written in the query (`avg_over_time(latency_ms[30s])`).

There is no option under which some series may fail. Say what you mean
in the query and expect one series: `max(latency_ms)` with `at-most`,
or `count(latency_ms > 500)` with `series none`.

Two families divide only when their labels match, and every series
carries its family's name as a label. `a / b` therefore returns
nothing; write `a / ignoring(family) b`.

When a rule does not hold, the check prints the query, every series it
returned with its value, what was required and what was not held:

```text
metric forecast_high / ignoring(family) forecast_low
  {exec_id="1",op="synth_op_list",phase="predict",…} = 1.2222222222222223
  required: one series, is 1.3 within 1%
  not held: {…} = 1.2222222222222223 is 0.07777777777777772 from 1.3, more than 0.013000000000000001
```

A rule is `nmbrs metrics assert` run against the case's session, and
that command can be run by hand against any session:

```sh
nmbrs metrics assert 'forecast_high / ignoring(family) forecast_low' \
    --series one --is 1.2222 --within 0.001 --session-path sessions/latest
```

It exits `0` when the rule holds, `1` when it does not, and `2` when
the rule, the query or the store cannot be read. A query that is not in
the language fails its case before the workload runs.

The bundled example is `metrics/synthetic_metrics.yaml`.

## Checking what the checker refuses

A workload cannot show that its own rules are refused: a file whose
rules do not parse has no rules left to check it with. A `check` case
points at another file instead:

```yaml
#@ case a_misspelled_directive_is_refused
#@   check fixtures/expect_fail_misspelled.yaml.txt
#@   expect-fail `expect_fail` is not a directive; write `expect-fail`
```

The case passes when `nmbrs check fixtures/expect_fail_misspelled.yaml.txt`
fails and says that. The file it checks is a fixture: give it a name
that does not end in `.yaml` or `.yml` (`something.yaml.txt`), so that
`nmbrs check <directory>` does not take it for a workload and fail on
it. `nmbrs check <file>` checks any file it is given by name.

A `check` case needs its workload to be a file, since the path is
relative to it; a bundled workload checked by its catalog name has no
directory, and such a case fails saying so.

The directive is spelled `expect-fail`. `expect_fail` is refused in a
comment and in a `verify:` block, with the spelling to write.

`examples/workloads/checking/checker_refusals.yaml` is the worked
example.
