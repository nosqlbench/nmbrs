# Reports: writing a page for a reader

A workload's `report:` block says what a run's report holds. This
guide is about the part of it that makes the report a finished page:
its title, its prose and the figures quoted in it, what each column
is called and the unit it is shown in, the names and order of the
rows, and the published figures a run is set beside. All of it is
declared in the workload and rendered by nmbrs from the session, so
the page a run wrote can be rendered again later, to the same page,
with no other tool.

The worked example is
`examples/workloads/reports/reader_report.yaml`; it runs as it is.
The authoritative specs are **SRD-46** (the report model) and
**SRD-116** (presentation). `nmbrs report table --help` and
`nmbrs report text --help` list everything below.

---

## The document

`document` is a reserved key of `report:`. It is not a group.

```yaml
report:
  document:
    title: "Probe throughput"
    subtitle: "{probe_cycles} probes a step"
    frame: minimal
    headings: plain
```

| Key | Values | Meaning |
|---|---|---|
| `title` | text | The file's first heading. Default: `nmbrs session report`. |
| `subtitle` | text | A line under the title. |
| `frame` | `session` (default), `minimal`, `none` | Where Run Details goes: first, last, or not at all. |
| `headings` | `numbered` (default), `plain` | `## 2. Recall (table)` or `## Recall`. |

`title` and `subtitle` take `{param}` and `[[ … ]]` (below).

## Prose

A `text` block owns the lines indented under it, kept as written:
paragraphs, lists, tables, and headings from `###` down.

```yaml
  page: |
    text summary as "Summary":
      Each stage ran the probe at two depths.

      - The fastest step ran at
        [[ max(max_over_time(cycles_total_rate[30d])) | precision=0 unit=probes/s ]].
```

`[[ <metricsql> ]]` is one value computed from the session, by the
evaluator a table column uses. After `|` come `unit=`, `stored=`,
`precision=` and `scale=`, as words. The expression must come to one
value; if it comes to none or to several, the item that quotes it
fails by name, the rest of the report still renders, and the command
exits non-zero. Write `\[[` for a literal `[[`.

`{name}` is a workload param, filled with the value the session ran
with. A `name=value` on the `nmbrs report` command line wins.

## Columns

A column is its query and how it is shown:

```yaml
    table by_depth:
      label "Throughput by depth"
      group_by: dataset, depth
      column rate:
        query: max(max_over_time(cycles_total_rate[30d])) by (dataset, depth)
        title: Throughput
        unit: probes/s
        precision: 0
        note: the fastest step at that depth
```

| Field | Meaning |
|---|---|
| `query` | The MetricsQL expression. Required. A long one is written `query: >-` with the expression on the lines indented under it. |
| `title` | The heading. Default: the column's name. |
| `unit` | The unit shown, once, in the heading: `Throughput (probes/s)`. A time unit (`ns`, `us`, `ms`, `s`) also converts the value. |
| `stored` | The unit the value is recorded in, when it is a time and not nanoseconds. |
| `precision` | Decimal places. |
| `scale` | `auto` (default), `none`, `K`, `M`, `G`. `none` prints the whole number with digit grouping. |
| `note` | A line under the heading. |

`query: <name>: <expression>` is the one-line form: a column headed
by its name, with the defaults.

In a table that declares columns, a line that is not a table
directive is an error that lists the directives. It would otherwise
be a misspelling that changed nothing.

## Rows: names and order

A label of `group_by` (or of `pivot`) is presented in a `key` block:

```yaml
      key depth:
        title: Depth
        unit: rows
      key stage:
        value before: Before
        value after: After
```

`value <as recorded>: <as shown>` names one value of the label, and
the `value` lines also order them: listed values first, in the order
listed, then any others in natural order.

## A label across the table

`pivot: <label>` lays a label's values across the table. Each column
whose results carry the label is drawn once per value; a column whose
results do not is drawn once, which is how a reference or a ratio
sits beside the spread columns.

```yaml
      group_by: dataset, depth
      pivot: stage
      column rate:
        query: max(max_over_time(cycles_total_rate[30d])) by (dataset, stage, depth)
        title: "[stage]: throughput"
        unit: probes/s
```

`[stage]` in the title is replaced by each value's shown text:
`Before: throughput (probes/s)`, `After: throughput (probes/s)`.

## Measures down the side

`transpose: true` turns the table: each column becomes a row, each
row a column. It is the form for a summary of a few different
measures. Each measure keeps its own unit and precision.
`measure_title` heads the first column. `transpose` and `pivot` are
not combined.

## Figures the run did not measure

`reference` is the other reserved key. It holds series in the
Prometheus text format, one sample a line:

```yaml
  reference: |
    published_rate{dataset="small",depth="10"} 180
    published_rate{dataset="small",depth="100"} 190
```

Any expression of the report reads them by name, as it reads a
recorded series. Give them the labels the run's own series carry and
they land on the right rows. A reference column is then a column, and
a ratio to a reference is arithmetic:

```yaml
      column published:
        query: max(published_rate) by (dataset, depth)
        title: Published throughput
        unit: probes/s
```

A reference name that is also a metric of the session is an error. A
reference never stands in for a recorded value.

One rule when a reference meets a measured value in arithmetic or in
`and on (...)`: write the measured side as a rollup,
`max_over_time(x[30d])` or `last_over_time(x[30d])`. A reference and
a rollup are both read at the end of the run, and two operands pair
only where their samples are at one time; a bare series sits where it
was recorded and pairs with a reference nowhere. `measured or
reference` needs no rollup: `or` only adds the series the other side
lacks.

Two functions do the rest of the lining up:

- `label_set(q, "label", "value")` gives a measured value a label its
  series do not carry, so that it and a reference stand in two columns
  of one table:
  `label_set(max(load_seconds), "source", "measured") or max(published_load_seconds) by (source)`.
- `label_value(q, "label")` reads a label as a number, which is how a
  table says where a peak was and not only how high:
  `max(label_value(topk(1, <throughput>) by (stage), "depth")) by (stage)`.

## Rendering somewhere else

```
nmbrs report all --session-path runs/small --out rendered
```

`--out <dir>` writes the whole rendering into `<dir>`: the markdown,
the images, the index. The session directory is not written into, and
its db is not opened where it is; the render reads a copy. Use it for
any session you are keeping as a record.

## One report over several sessions

Name each session, and say where the page goes:

```
nmbrs report all --session-path runs/small --session-path runs/large --out rendered
```

The sessions' series are read together and one report is rendered,
the first session's (or the one `workload=<file>` names). What makes
that useful is a label that differs between the runs. A workload
gives its run one with a loop over a param that holds a single value:

```yaml
params:
  dataset_name: "small"

scenarios:
  default:
    - for: "dataset in {dataset_name}"
      phases:
        - probe
```

Every series of the run then carries `dataset`, a table with
`group_by: dataset` has a row for each run, and the same declaration
draws one row from one session and five from five. The loop variable
and the param are named apart: a loop variable may not have a param's
name.

Three rules keep the page honest:

- **`--out` is required.** A page about several sessions belongs to
  none of them.
- **A param has one value.** An item that reads `{name}` when the
  sessions recorded different values for it fails, naming the param
  and each value. What differs between runs belongs in a label.
  `name=value` on the command line settles it for that render.
- **Series that would be confused are refused.** Two sessions that
  recorded the same series, with nothing to tell them apart, under
  different execution numbers cannot be read together: one would
  hide the other. The error names the series; a distinguishing label
  is the fix.

Run Details then has a row for each session.
