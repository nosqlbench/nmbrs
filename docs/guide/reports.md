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
**SRD-116** (presentation). `nmbrs report table --help`,
`nmbrs report plot --help`, `nmbrs report stat --help` and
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
    text summary label "Summary":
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

## The numbers a reader wants first

A `stat` is one number with its name. The stats that stand together
in a group are one row:

```yaml
  headline: |
    stat deepest label "At a glance":
      query: max(max_over_time(cycles_total{phase="probe"}[30d]))
      title: Deepest probe
      unit: cycles
      scale: none
      note: the most one probe ran
    stat depths:
      query: count(max_over_time(cycles_total{phase="probe"}[30d]))
      title: Depths probed
      unit: depths
```

In the markdown page the row is a table of one line, a column for
each stat. In the HTML document (below) it is a row of tiles.

| Line | Meaning |
|---|---|
| `query`, `title`, `unit`, `stored`, `precision`, `scale`, `note` | The fields of a table's `column` block (next section), said of one value. |
| `label "…"` | The row's heading, on the stat that begins the row. Without it the row is headed by its group's name. |
| `to …`, `split_by: …` | Where the row goes, and the row once for each value of a view. On the stat that begins the row. |

A stat's query must come to one value. If it comes to several the row
fails and names the stat and the series it found. If it comes to none
the stat reads `n/a` and the render says which stat that was. Any
other item between two stats ends the row; the next stat begins
another.

`nmbrs report stat <name>` renders the row a stat is in, and
`nmbrs report list` shows each row with the stats in it. A row is in
the page and has no file of its own. A stat is one number, so
`group_by:` on a stat is refused: write a `table` for a row for each
value, or `split_by:` for the stat row once for each.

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

Two measures of the same phase need no rollup either. Everything one
reporting window records is stamped with one instant, so
`errors_total / cycles_total` within a phase pairs at every window.
Two phases that ran one after the other share no window, and a ratio
across them is written with rollups, as above. A session recorded
with nmbrs 0.16.0 or earlier stamped each value as it was written, a
few milliseconds apart, so over such a session use rollups on both
sides.

Two functions do the rest of the lining up:

- `label_set(q, "label", "value")` gives a measured value a label its
  series do not carry, so that it and a reference stand in two columns
  of one table:
  `label_set(max(load_seconds), "source", "measured") or max(published_load_seconds) by (source)`.
- `label_value(q, "label")` reads a label as a number, which is how a
  table says where a peak was and not only how high:
  `max(label_value(topk(1, <throughput>) by (stage), "depth")) by (stage)`.

## When each phase began and ended

A session stores when each of its phases started and ended, and a
report reads those times as three series, in nanoseconds:
`phase_started_ns`, `phase_ended_ns` and `phase_duration_ns`. There is
one of each for every phase that ran, labelled `phase` and with the
labels of the scopes the phase ran in (the `for` variables). They are
the session's own record, so they are exact where the time of a
series' first or last sample is not: samples are written on a cadence,
and a phase can be over before its first one.

```yaml
    table waits
      label "Waits"
      column wait:
        query: >-
          max(phase_started_ns{phase="measure"})
          - max(phase_ended_ns{phase="load"})
        title: From the end of the load to the first measured step
        unit: s
        precision: 0
      column length:
        query: max(phase_duration_ns) by (phase)
        title: Length of the phase
        unit: s
```

The names end in `_ns`, so a column with a time `unit:` needs no
`stored:`. Like a reference, a phase time is read at the end of the
run and pairs with another phase time, a reference or a rollup. A
session that recorded a metric by one of the three names is refused
for the expression that reads it.

## Plots

A plot's data and axes are the lines under its `plot` line.
`docs/guide/plot_reference.yaml` is a workload that draws one plot for
each of them; what follows is the part a reader's page most often
needs.

**What the x axis is.** `x: <label>` takes x positions from a label of
the y series. When the label's values are numbers the axis is numeric.
When they are names it is categorical: one place for each value, in
natural order, or in the order `x-order:` lists. `kind: bar` then
draws a bar for each series at each category, from zero. `x1: <query>`
takes the x positions from a query instead, which is how one metric is
drawn against another; every y query is paired with it by their
labels, so both are grouped by the same ones.

**Several queries.** `y2:` to `y4:` are further axes, each with a range
of its own. A `yN:` line written again adds a query to that axis.
`y-legends` names the queries: axis by axis, then in the order an
axis's queries are written.

```yaml
    plot load_steps
      label "Latency and throughput at each step"
      x: conc
      y1: avg(read_p50_ns{phase="steps"}) by (conc)
      y1: avg(read_p99_ns{phase="steps"}) by (conc)
      y2: avg(cycles_total_rate{phase="steps"}) by (conc)
      y2-side: right
      y-legends: ["p50", "p99", "throughput"]
      y-labels: ["Read latency", "Throughput"]
      y-units: [ms, QPS]
```

**Units.** An axis states its unit once, in its title. `y1-unit: ms`
is a time unit, so it converts the axis from the unit its queries
yield, read from their names as a column's is; `y1-stored:` says which
where the names do not. Any other unit is a label. The x axis takes
`x-unit:` and `x-stored:`, and `y-units: [..]` gives the y axes' units
axis by axis. A title is never an expression: it is the text the plot
gives, else the legend of the axis's one series, else the metric
families the axis reads.

**Arithmetic in the compact pair.** `y1: (x, y){filter} by (labels)`
writes `x1:` and `y1:` in one line, and either element may be
arithmetic: `(cycles_total_rate, read_p99_ns / 1000000){…} by (conc)`
gives the filter and the grouping to each operand that reads a series,
and leaves the number alone.

What a plot writes for the other kind of axis is refused with the
reason: `x-order` or `kind: bar` on a numeric axis, `x-ticks` or
`x-range` on categories, bars on a logarithmic axis, a time unit on an
axis whose stored unit nothing states.

A plot reads the report's `reference` series and the phase times as a
table does, so a published curve and a measured one can share an axis.

A style written on a plot, in its group's `defaults` line or in
`report.defaults` (`palette`, `line`, `marker`, `color`,
`figure_width`, a `style` for one series) is stored with the session,
so the render a run makes when it ends and a later `nmbrs report`
with no workload file draw the same figure as a render from the
workload.

## Following the workload's sweeps

A scenario `for` node that says `anchor: <view>` names a view, and
the view has that node's labels:

```yaml
scenarios:
  default:
    - prime
    - for: "depth in 10, 100"
      anchor: sweep
      phases:
        - for: "lane in a, b"
          anchor: lanes
          phases:
            - probe
```

A report refers to a view as `@<view>` in three lines, so its items
follow the sweep without naming its labels in every query:

| Line | On | What it does |
|---|---|---|
| `group_by: @sweep` | a table | a row for each value of the view; its own keys may follow (`@sweep, lane`) |
| `series: @sweep` | a plot | a series for each value, ahead of the labels the plot names |
| `split_by: @sweep` | a table or a plot | one rendering for each value, each with its own section and files; a plain label may be listed too |

The view's labels are added to the `by (…)` list of every aggregation
in the item's queries, so a query needs no `by` of its own for them:

```yaml
    table tally
      group_by: @sweep
      column cycles:
        query: max(max_over_time(cycles_total[30d]))
        title: "all phases: cycles run (count)"
```

Each line can also be written for many items at once, and the levels
add up from the outside in:

```yaml
report:
  defaults:
    group_by: "@sweep"          # every table of the report
  detail: |
    defaults split_by=@sweep    # every table and plot of this group
    table by_lane
      group_by: lane
      ...
```

In `defaults`, `group_by` and `series` take views only; a plain label
belongs on the item whose queries carry it. A text block takes no
view.

A split item is rendered once for each tuple of its split labels that
its own queries yield:

- each rendering is headed with the item's label and its tuple,
  `Lanes at one depth: depth=10`, and a `[[ … ]]` value in the label
  is computed for that tuple;
- its files carry the tuple after the name or the `as` stem:
  `by_lane__depth_10_table.md`, `each__lane_a_plot.png`;
- the renderings share the item's figure number;
- a label the item is split by is one value in each rendering, so it
  is not also a key there, even where a `defaults` keys every table
  by it.

A phase that ran outside the view has no value for its labels. In a
keyed table it is a row with an empty key; in a split it is one more
rendering, under the item's own label and file names. The render says
which phase it was. To leave it out, select the phases you mean in
the query (`{phase="probe"}`).

The session stores what each view stands for, so `nmbrs report all`
renders the same page later with no workload file. `nmbrs report
list` shows what each item takes. `nmbrs report table --name` and
`nmbrs report plot --name` render one stored item keyed by its view;
an item that is split is rendered by `nmbrs report <name>`.

A view the workload does not declare is an error when the workload is
loaded, before a session is made.
`examples/workloads/reports/views_report.yaml` is a worked example;
it runs as it is.

## An HTML document

`html` is a destination, like `sessiondir`:

```yaml
report:
  defaults:
    to: sessiondir, html
```

The report is then also written as `summary.html` beside
`summary.md`: one file, with its styles, its charts and its tables
inside it. It opens from a mail attachment with no network, and it
follows the reader's light or dark setting.

```
nmbrs report all --to html
```

writes it for any session, whether or not the workload routes there.

What each item is in the document:

| Item | In the document |
|---|---|
| `text` | Its markdown as HTML. Raw HTML in a body is shown as text. |
| `table` | A table, numbers aligned to the right, the unit and the note in the heading. |
| `stat` row | Tiles: the title, the value with its unit beside it, the note. |
| `plot` | The chart as a drawing. Each point shows its series and values under the pointer, and "The points of this chart" under it lists them all. |

A plot in the document is drawn in the palette `light_dark`, which
has a colour for each series on a light page and another on a dark
one. A plot that names a palette chosen for a white page
(`palette=wong` and the rest) and goes to `html` is refused, with
`light_dark` named; a colour you write yourself (`color=#RRGGBB`) is
drawn as written. The image a plot writes for the markdown page is
unchanged: on white, in the palette the plot names.

The document is written whole, by a render of the whole report: a
run's own render when it ends, and `nmbrs report all`. Rendering one
item updates the markdown page and leaves the document as it was, and
says so.

`examples/workloads/reports/page_report.yaml` is a worked example of
a row of stats and a document; it runs as it is.

## Rendering somewhere else

```
nmbrs report all --session-path runs/small --out rendered
```

`--out <dir>` writes the whole rendering into `<dir>`: the markdown,
the images, the index. The session directory is not written into, and
its db is not opened where it is; the render reads a copy. Use it for
any session you are keeping as a record.

## After the report changes

A render writes what the report declares and removes nothing, so a
table you have since deleted from the report is still in the page.
Render with `--clean` to take away what the report no longer has:

```
nmbrs report all workload=mine.yaml --clean
```

It removes the files and the page sections of items that are gone,
and lists each. It goes by `report_manifest.json`, the record each
render keeps of what it wrote, so the database, the logs and any file
of your own in that directory are never candidates.

A plot is written as `<name>_plot.png` and a table as
`<name>_table.md`. `as <stem>` under an item names its files yourself:

```yaml
    plot latency_vs_throughput
      as fig2
```

writes `fig2.png`.

## One report over several sessions

Name each session, and say where the page goes:

```
nmbrs report all --session-path runs/small --session-path runs/large --out rendered
```

The sessions are read as one store and one report is rendered, the
first session's (or the one `workload=<file>` names). Every series in
that store is one session's, and carries the `session` label that
session recorded, whose value is the session directory's name. So a
query treats the session as it treats any other dimension:

```
avg(recall_mean) by (session, k)     a figure for each session at each k
avg(recall_mean) by (k)              one figure at each k, over every session
```

The first keeps `session`, so a table with `group_by: session` has a
row for each run. The second leaves it out, so it is the mean over
every run that was read. Both are right over one session and over
five: nothing about the expressions says how many there are.

Two sessions kept under the same directory name (`pass1/small` and
`pass2/small`) are still two sessions. The first keeps the name and
the next reads as `small~2`, in the order they were given; the render
says so, and Run Details shows the name each one reads under.

A name of your own reads better than a directory's. A workload gives
its run a label with a loop over a param that holds a single value:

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
- **A cell shows one series.** An expression that keeps `session`
  (or any label that differs between the runs) in a table that lays
  out none of them puts several series in one cell, and the render
  says so. Aggregate the label away, or name it in `group_by` or
  `pivot`.

Run Details then has a row for each session.
