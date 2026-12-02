# Reading recall on a predicated vector search

A predicated search asks for the nearest neighbors *among the rows a
predicate admits*. This page says how to run one with the bundled
workload and how to read the numbers it reports. The design is
SRD-115.

## Running it

```text
nmbrs run workload=cql/vector_predicated/vector_predicated_cql_impl \
         dataset=<name> hosts=<host>
```

The dataset is a record dataset: each base vector has a metadata
record, each query has a predicate over the record's fields, and the
dataset publishes each query's filtered ground truth and the rows its
predicate admits.

| Scenario | What it does |
|---|---|
| `default` | Checks coverage, drops and creates the table, creates one index per field the predicates constrain, loads every vector with its record, waits for the build, then probes every query under its own predicate. |
| `stratified` | Probes the loaded table again under each query's predicate, and also reports recall and service time per predicate form, family and selectivity band. For a dataset that publishes those strata. |
| `postfiltered` | Probes the loaded table again, scored against the postfiltered ground truth. |
| `unfiltered` | Probes the loaded table with no predicate: the baseline. |
| `inventory` | Prints coverage and what the predicates constrain. Touches no target. |

Run `inventory` first on a dataset you have not used before. It costs
a read of the dataset and tells you which of the numbers below can be
read against 1.0.

Parameters you are likely to set: `profile`, `suite_k` (the
evaluation depth, no deeper than the dataset's ground truth),
`suite_limit` (rows retrieved, `suite_k` by default), `keyspace`,
`concurrency` and `query_concurrency`. Set `dataset_tag` or
`profile_tag` when a dataset or profile name is not a valid
identifier; the table is `vpred_{dataset_tag}_{profile_tag}`.

## Why `recall` can read low on a perfect search

A predicate may admit fewer than `suite_k` rows. Its ground-truth row
then holds fewer than `suite_k` neighbors, and no search can return
more. The workload reports two functions:

| Metric | Definition | Reads |
|---|---|---|
| `recall` | found / `suite_k` | The share of `suite_k`. Low by construction on a short row. |
| `recall_attainable` | found / min(`suite_k`, neighbors that exist) | The share of what could be found. |

A query with no neighbor at all has no attainable recall. It records
no `recall_attainable` score and is counted in `relevancy_empty_rows`,
so compare the two metrics' counts (`n=`) before comparing their
means.

The `coverage` phase says, before anything is loaded, what to expect:

```text
<dataset>:<profile> prefiltered ground truth at k=5: 10 queries,
  5 with k neighbors, 1 with none, recall ceiling 0.8 (min_attainable 0.95)
```

The *recall ceiling* is the `recall` a perfect search would score. It
is the dataset's own figure, read from the dataset layer.

- When the ceiling is 1.0, every query has `suite_k` neighbors, the
  two metrics agree, and `recall` is the number to hold a target to.
- When it is below 1.0, read `recall` against the ceiling, not against
  1.0, and hold the target to `recall_attainable`.

The default scenario refuses to load when the ceiling is below
`min_attainable` (0.95), naming `ceiling_reaches_min_attainable`. That
is deliberate: on such a profile a low `recall` says nothing about
the target. Pass `min_attainable=0` to run it anyway. A dry run does
not make this check.

## Prefiltered and postfiltered ground truth

| Ground truth | A query's neighbors are | Use it for |
|---|---|---|
| prefiltered | the nearest rows among those the predicate admits | a target that filters before or while it ranks (the default) |
| postfiltered | the unfiltered nearest rows that the predicate also admits | a target that ranks first and filters after |

A postfiltered row is short whenever few of the unfiltered nearest
rows pass the predicate, so its ceiling is usually far lower.

## Admission

`admission` is a correctness check, separate from recall. Every key a
probe returns must be a row its predicate admits.

- A target that ranks badly loses recall.
- A target that returns a row its filter excludes fails admission.
  The failure names the cycle and the first such key, counts in
  `validations_failed`, and under `strict` fails the op.

A probe must also return exactly `min(suite_limit, admitted rows)`
rows. Fewer or more is a `relevancy_error`.

## Statements and forms

The predicates of a set take a closed set of *forms*: the fields
constrained and the operator on each. The CQL adapter prepares one
statement per form when the probe is built and lists them in the run's
log with the number of queries that take each:

```text
cassandra-cpp op 'select_ann_filtered': 6 prepared statement(s) for fragment `predicate`
  citation_percentile.range_topic_l1.eq (2): SELECT key FROM … WHERE citation_percentile >= ? AND topic_l1 = ? ORDER BY value ANN OF ? LIMIT 5
```

A form the target's language cannot say (`!=`, `OR`, a pattern match)
is refused then, every such form in one error with its query count,
before any query is sent. A field a predicate constrains must be
indexed for the target to serve it beside ANN ordering, which is why
the scenario creates one index per constrained field.

## Reading a mixed set by form, family and band

A mixed predicate set has several kinds of predicate at several
selectivities, and one mean over all of them hides which kind a target
serves badly. The `stratified` scenario runs the filtered probe with
each query's measurements also placed by its predicate's *form* (the
fields constrained and the operator on each) and by the *family* and
the *selectivity band* the dataset records for it. Run `inventory` to
see whether a dataset publishes families and bands; one that does not
is refused when the scenario is built, as is a predicate set with a
form that has no name (one holding an `OR`).

The phase totals are reported as usual, and under them one line per
combination that occurred:

```text
recall: mean=80.00% p50=80.00% p99=100.00% min=0.00% max=100.00% (n=10)
recall_attainable: mean=100.00% … (n=9)
select_ann_filtered by band, family, form: 7 cells
  band=1e-1 family=topical form=topic_l2.eq: recall=100.00% (n=1) recall_attainable=100.00% (n=1)
  band=1e-2 family=control form=sample_bucket.le_sample_bucket.range: recall=0.00% (n=1) empty_rows=1
  band=1e-2 family=structural form=word_count.eq: recall=70.00% (n=2) recall_attainable=100.00% (n=2)
```

Read each line as the totals are read: `recall` against what its rows
could hold, `recall_attainable` against 1.0, and the counts first. A
narrow band is where short and empty ground-truth rows collect, so a
low `recall` there with a full `recall_attainable` is the dataset's
shape, not the target's.

The same figures are stored as series, with the service time beside
them, each labelled with `op`, `form`, `family` and `band`:

```text
nmbrs metrics query 'recall_mean{op="select_ann_filtered"}'
nmbrs metrics query 'cycles_servicetime{op="select_ann_filtered"}'
```

Selecting on `op` leaves out the phase total, which is stored under
the same name without it.

To place a probe of your own this way, declare the dimensions on the
phase and name an expression for each on the op (`cell:`); see
`docs/metric-dimensions-from-data.md`.
