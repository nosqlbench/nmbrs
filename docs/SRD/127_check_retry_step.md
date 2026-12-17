# SRD-127 — `retry`: a check case that continues from a failure

**Status:** IMPLEMENTED 2026-12-17.
**Owner:** `nmbrs check` (`nmbrs_workload::verify`)
**Amends:** [checking_workloads.md](../guide/checking_workloads.md) (a case
gains the `retry` step; `again` is restated beside it)

---

## Why

A check case could run its workload several times in one sandbox with
`again`, and every invocation but the last had to succeed. A workload
whose subject is recovery starts from a run that fails: a resume after
an error (SRD-44), a second attempt after a refused precondition. Such a
case could not be written. `diagnostics/resume_test.yaml`, the resume
staircase, declared a free-text `requires` instead, and its four
invocations were checked only by a Rust test.

## The directive

```yaml
#@ case the_staircase_resumes_to_completion
#@   session cwd
#@   run
#@   retry resume=sessions/latest
#@   retry resume=sessions/latest
#@   retry resume=sessions/latest
#@   expect 3 completed, 0 failed, 0 not run
```

`retry <args>` runs the workload once more, as `again <args>` does: in
the same sandbox, after the invocations before it, with the session
state kept. The two differ in what they continue from.

| Step | The invocation before it |
| --- | --- |
| `again` | must exit 0 |
| `retry` | must exit non-zero |

## Rules

1. **Each invocation is held to the step after it.** An invocation
   followed by an `again` must succeed, and one followed by a `retry`
   must fail. One that does the other stops the case with a failure
   that names the invocation, what it did, and both directives:
   ``invocation 2 of 4 succeeded, and the `retry` step after it
   continues from a failure (`again` continues from a success)``.
2. **The last invocation is held to the case's own rules.** It must
   succeed, or fail under `expect-fail`, as the only invocation of a
   one-run case must.
3. **An invocation that times out stops the case**, whatever step
   follows it.
4. **Steps run in the order written**, `again` and `retry` mixed
   freely. In a `verify:` block each is a key holding a string or a
   list, and the keys are read in the order the map writes them. A
   sequence that returns to a directive after using the other is
   written with comment directives, since a map holds each key once.
5. **`expect` reads the output of every invocation together**, as
   before, so a case can require what each failed step said.
6. **A `check` case takes no `retry`**, as it takes no `run`, `again`
   or `session`.

Both harnesses that run check cases, the `nmbrs check` walker and the
in-process example sweep, apply rule 1 through one function
(`verify::step_fault`).

## What it found

Writing the staircase as a case used `resume=sessions/latest`, the link
to the session the run before left. The resume re-attached the session
by the link's own name, `latest`, and then pointed `sessions/latest` at
that name: a link to itself. Every second resume opened no session and
ran nothing. A resume through a link to a session now resumes the
session the link points at (`session::session_dir_behind`).

## Invariants

- No invocation's exit status goes unexamined: each is required to be a
  success or a failure by the step after it or by the case's rules.
- A case never continues past an invocation that did not do what its
  next step needs.
