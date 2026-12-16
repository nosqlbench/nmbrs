# SRD-124 — Op result verification: `verify:` never passes on nothing

**Status:** IMPLEMENTED 2026-12-16.
**Owner:** runtime (`validate` wrapper) / workload parser
**Amends:** the `validate` wrapper of [SRD-32a](32a_wrapper_registry.md);
the `verify:` field of [SRD-20](20_workload_model.md)

---

## Why

An op's `verify:` block lists checks on the op's response:

```yaml
verify:
  - field: status
    eq: "200"
  - field: balance
    gte: 0
  - min_rows: 1
```

Until this record, four things made a `verify:` block pass when it had
checked nothing:

1. **No response passed.** When an op returned no response at all,
   `eq`, `gte`, `lte`, `contains` and `is: null` counted as passed.
   The rule was added so that an HTTP request whose timeout was
   accepted (`on_timeout: accept`) would not fail a `status` check,
   but it applied to every op of every adapter. A check written
   against a DDL statement, or against the wrong op, passed on every
   cycle.
2. **A block that was not a list ran no checks.** `verify:` written as
   a string or a map loaded without complaint, and the op was shown
   with its validation active. At run time the block yielded no checks,
   no validation layer was installed, and every cycle passed.
3. **`min_rows:` that was not an integer became 0.** `min_rows: "1"`,
   `min_rows: 1.5` and an unresolved `{placeholder}` all became
   `min_rows: 0`, which always holds.
4. **Malformed items were dropped.** An item with no `field:`, an
   unknown `is:` value, or a check nmbrs does not have (`ne:`, `gt:`)
   was skipped without a word.

## 1. Axioms

- **V1 — Missing is never a pass.** A check that had nothing to read
  either fails or is counted as not evaluated, and the run reports it.
  It never counts as passed.
- **V2 — No response fails, unless the op declares it.** When an op
  returns no response, every check of its `verify:` block fails, naming
  the check and saying the op returned no response.
- **V3 — A declared empty success is not evaluated.** An op whose
  adapter says, at construction, that the op can succeed with no
  response (§3) counts a cycle with no response as *not evaluated*,
  never as passed. That cycle is not a failure, under `strict` or
  otherwise. The phase reports how many cycles were not evaluated.
- **V4 — The shape is checked when the workload loads.** A `verify:`
  block that is not a list of checks, or an item that is not one
  well-formed check, is refused when the workload is parsed, naming the
  op and the item.
- **V5 — Bounds are checked before the first cycle.** A bound may be a
  `{placeholder}`. Once placeholders resolve, when the phase sets up
  the op, a bound that is not a number is refused, before any cycle
  runs.

## 2. The block

`verify:` is a list. Each item is one check, and has exactly one of the
check keys below.

| Check | Needs `field:` | Value | Holds when |
|---|---|---|---|
| `eq: <v>` | yes | any scalar | the field's value, as text, equals `v` |
| `contains: <s>` | yes | any scalar | the field's value, as text, contains `s` |
| `gte: <n>` | yes | number | the field is a number `>= n` |
| `lte: <n>` | yes | number | the field is a number `<= n` |
| `is: not_null` | yes | — | the field is present |
| `is: null` | yes | — | the field is absent |
| `min_rows: <n>` | no (refused) | integer `>= 1` | the response has at least `n` rows |

- A number may be written as a number or as a string that holds one
  (`gte: "5"`), and may be a `{placeholder}` that resolves to one.
- `min_rows: 0` is refused: a check that cannot fail checks nothing.
- `is:` takes exactly `not_null` or `null`.
- An item with any other key, with no check key, or with two check keys
  is refused. The message names the keys an item may have, and the
  nearest one when a key looks misspelt.
- `verify: []` is refused: an empty block checks nothing.

The same block is accepted inside `evaluations:`
(`evaluations: { verify: [...] }`) and is checked the same way.

## 3. Ops that can succeed with no response

An adapter decides, when it builds an op's dispenser, whether that op
can succeed with no response
(`OpDispenser::succeeds_without_response`). The answer is a fact the
op's own fields declare, not something learned while running. Wrappers
pass the question to the dispenser they wrap.

Today one op declares it: an HTTP op with `on_timeout: accept`, which
turns a client-side request timeout into a success with no response
(the server is still working, and a poll is the real observer). Every
other op answers no. That includes an HTTP 204, which is a response
with an empty body, not the absence of a response.

For an op that answers yes:

- A cycle **with** a response is checked as usual.
- A cycle **with no** response counts `validations_not_evaluated`, not
  `validations_passed` or `validations_failed`. The phase-end line
  reports it:

  ```text
  validation: 9 passed, 0 failed, 1 not evaluated (the op accepted a result with no response)
  ```

## 4. What is reported

| Counter | Counts a cycle when |
|---|---|
| `validations_passed` | every check held |
| `validations_failed` | some check failed, including for no response (V2) |
| `validations_not_evaluated` | the op declared an empty success and returned no response (V3) |

The phase-end `validation:` line appears whenever a cycle failed or was
not evaluated. Under `strict: true`, a failed cycle is an op error, as
before. A cycle that was not evaluated is not an error.

A result the op skipped (`skipped`, from a wrapper that did not run
the op) is not a verification case: it is passed through unchecked and
counted as a skip by the activity, as before.

## 5. What moved

- `AssertionPredicate::MalformedBound`, the runtime failure of a
  non-numeric bound, is removed. V5 refuses such a bound before the
  first cycle.
- The test `value_predicates_are_vacuous_without_a_body` locked in the
  old rule, and is replaced by tests of V2 and V3.
- The construction model listed `verify:` as a list, a map or a string
  expression. It now lists only the list form, which is the only one
  that ever ran.
- The HTTP adapter's log line for an accepted timeout no longer says
  that value checks "go vacuous".

## 6. Not in this record

- `admission:` with no extractable row keys, and captures and
  op-level `poll:` with no response, are
  [SRD-125](125_no_response_is_not_zero_rows.md).
- `checkpoint.verify` has the same missing-is-a-pass shape and is a
  separate change.
