# SRD-125 — No response is not zero rows

**Status:** IMPLEMENTED 2026-12-16.
**Owner:** runtime (`traverse`, `poll`, `validate`) / CQL adapter
**Extends:** [SRD-124](124_op_result_verification.md) (V1, "missing is
never a pass") to captures, op-level polls and the admission check
**Amends:** [SRD-115](115_predicated_vector_search.md) §4.8 (the
admission check)

---

## Why

An op's result either carries a response body or carries none
(`OpResult::body` is `None`). Until this record, the two meanings of
"none" were mixed up in both directions:

- **The CQL adapter sent "zero rows" as "no response".** A `SELECT`
  that matched nothing returned no body at all, on both engines.
- **The runtime read "no response" as "zero rows".** With no body:
  - captures published 0 for `count` and `sum`, reset the others, and
    skipped `on_missing: error`, so an `until: pending == 0` held at
    once;
  - an op-level `poll` read zero rows and finished on its first try;
  - the admission check read no keys, found none it could reject, and
    passed.

An HTTP request whose timeout was accepted (`on_timeout: accept`)
observed nothing, and each of those read it as an observation of zero.

Two more of the same kind:

- **CQL rows that failed to decode were dropped** (scylla engine). A row
  that did not decode was skipped, and a result whose rows did not
  decode at all became zero rows.
- **Admission keys that could not be read were dropped.** A row whose
  `actual:` key was missing (a misspelt field) or not an integer added
  no key, so it could not fail the check.

## 1. Axioms

- **N1 — A response with no rows is a response.** An op that got a
  response returns a body, however many rows it has. A zero-row `SELECT`
  is a body of zero rows.
- **N2 — No body means no response.** `body: None` means the op got
  none (an accepted timeout) or produces none by nature (a sink such as
  the plotter). It never means zero rows.
- **N3 — No response is not a measurement.** Nothing that reads a
  response treats no response as an empty one: a capture is not
  written, a poll is not done, and a check does not pass.
- **N4 — A row that cannot be read is an error.** A row that does not
  decode fails the op. A row whose admission key cannot be read fails
  the check.

## 2. The CQL adapter

Both engines (scylla and cassandra-cpp) return a body for every
statement that executed: the rows of a read, zero or more, or the write
acknowledgment. The scylla engine refuses a result whose rows do not
decode, or any row that does not, as an op error (`cql_decode_error`)
naming the row and the reason.

A `verify:` block on a zero-row read is now checked against its body
(SRD-124): `min_rows: 1` fails with `observed: 0 rows`, and a field
check fails because there is no row to read the field from. That
includes `is: null`, which needs a row whose field is absent.

## 3. Captures (`traverse`)

With a response, every capture the op declares is published:

- its value, when the capture resolved to one;
- otherwise, the reset to the wire's declared initial value. A `count`
  over nothing is 0, and a `sum` over nothing is 0.

`on_missing:` applies to each capture that resolved to nothing, as
before. A capture that resolved to nothing used to be left unwritten,
holding the previous cycle's value. It is now reset.

With no response, no capture is written: the op observed nothing, so
each wire keeps its value. `on_missing:` applies to every declared
capture: `error` fails the op and `warn` logs. The default, `ignore`,
writes nothing.

## 4. Op-level `poll`

An iteration with no response is not done. Neither the `until:`
predicate nor the empty-result test (`await_empty`) is evaluated on it.
The poll logs the iteration and keeps polling, to its timeout if no
response ever comes.

## 5. The admission check

SRD-115 §4.8 is amended:

- **No response fails** the check: "the op returned no response, so no
  returned row could be checked". On an op that declares it can succeed
  with no response, the cycle is not evaluated instead, as for
  `verify:` (SRD-124 V3).
- **Each returned row must yield its key.** When the keys are read from
  the response's rows (the result-column walk), a row whose `actual:`
  field is missing or is not an integer fails the check, naming the
  row.
- **When the keys come from a projection or a wire**, a value that is
  not an integer fails the check, and a projection that reads nothing
  fails it.
- **A response with zero rows still passes.** It returned no row, so it
  returned no row the predicate excludes.

### 5a. Relevancy

A cycle with no response records no relevancy score. Scoring it would
read the absent result as a miss. The cycle is a failed validation, or
not evaluated on an op that declares an empty success. A response with
zero rows is scored as usual: the target returned nothing, and that is
a miss.

## 6. The optimizer's settled objective

A settled objective (SRD-86 §"Settling via the cadence pulse") has no
value until a pulse produces one. An objective reading that is `None`,
NaN or not numeric is held as no data, never read as 0.0. At completion:

- a grid or search coordinate whose objective has no value is refused
  ("produced no value"), as a coordinate-function objective already
  was;
- a servo setting whose settle ended with no value stops the servo,
  naming the coordinate.

A score of 0.0 for a window with no data could have won a maximizing
search.

## 7. `checkpoint.verify`

`checkpoint.verify` (SRD-44) had the same shape: it was parsed and
documented, and resume never ran it, so a phase declaring it was
skipped without the check. It is removed, and a `verify:` key under
`checkpoint:` is refused at load.
