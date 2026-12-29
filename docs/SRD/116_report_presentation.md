# SRD-116 — Report presentation: a document a reader can be handed

**Status:** DRAFT 2026-12-02, for review. Implemented so far, as
defect fixes to the existing renderer: the unit shown once in a
heading and the `auto` scale rule (§2), the flat-axis span and the
single-series colour (§5), and a first directive listing in
`nmbrs report <kind> --help` (§8, without the one-line meanings or
the body directives). Everything else is design
**Owner:** nmbrs-workload (report model), nmbrs (renderers)
**Cross-refs:** SRD-46 (reports; this SRD extends its model and
grammar), SRD-64 (report CLI), SRD-65 (plot axes), SRD-113 (anchor
views), SRD-76 (phase facts as metrics), SRD-108 (implementation-side
reports), SRD-49 (MetricsQL scope)

---

## Why

A report can be re-rendered from a session at any time, grouped by
any label the run carried, with one query language throughout. What
it cannot yet be is handed to someone. Rendering a matrix session
into a document for a team showed where:

- the page opens with a fixed heading and a note about how the file
  is maintained, and every heading carries its item kind;
- a table's headings are made from its column names (`serial_p99_ms`
  becomes four stacked lines ending in a second `(ms)`), and its
  numbers are scaled by a rule the author cannot see or change
  (`0.2324 K` beside `5.796 K`);
- the summary paragraph is static text, so the sentence a reader
  reads first is the one part of the report not computed from the
  data;
- there is no way to put three numbers at the top;
- a plot of two latencies against one throughput takes two plots,
  and a flat series draws an axis whose every tick is the same
  number;
- the only output is markdown with PNG files beside it.

This SRD adds what is missing to the report *model* first: document
metadata, column presentation, computed values, a headline item, and
a fuller plot grammar. The self-contained HTML document comes last
and renders that model. Markdown stays, unchanged in role: the form
for diffs, terminals and other tools.

Nothing here adds a second way to say something. Each feature is one
directive with one meaning, and where an older directive overlaps it
is removed, not kept beside it.

---

## 1. The document

`report:` gains a second reserved key beside `defaults`:

```yaml
report:
  document:
    title: "Vector search performance"
    subtitle: "{dataset_tag}, {fknn_profile}"
    frame: minimal
    headings: plain
```

| Key | Values | Meaning |
|---|---|---|
| `title` | text | The document's first-level heading, in every file the report writes. A `file … as '<label>'` label titles that file instead. |
| `subtitle` | text | One line under the title. |
| `frame` | `session` (default) \| `minimal` \| `none` | What nmbrs adds around the author's content. |
| `headings` | `numbered` (default) \| `plain` | `numbered` is SRD-46's `## 3. Latency P99 (plot)`. `plain` is the label alone: `## Latency P99`. |

`frame`:

- `session`: the title, then the Run Details section (session,
  workload, start, end, duration, disposition), then the content.
- `minimal`: the title, the content, and Run Details as the last
  section.
- `none`: the title and the content. Nothing nmbrs wrote.

With no `document:` block the title is `nmbrs session report` and
the frame is `session`, which is today's output less one thing: the
sentence describing how sections are upserted is removed from the
page in every frame. It describes the file's maintenance, not the
run.

`title` and `subtitle` take workload params (`{name}`) and the
computed values of §3. A group named `document` is a parse error
that names this key.

Figure numbers are still assigned under `headings: plain`, so
`nmbrs report figure 3` works; they are only not printed.

Run Details is written from the session's stored facts, so a
re-render produces the same block the run did. Its absence from a
re-rendered file is a defect against SRD-46.

---

## 2. Columns

A table column today is `query: <name>: <metricsql>`. That stays as
the short form. A column that needs presentation is written as a
block:

```yaml
report:
  key_metrics_section: |
    table headline_metrics:
      column serial_p99:
        query: avg(cycles_servicetime_p99{phase="serial_probe"})
        title: Serial p99
        unit: ms
        precision: 2
      column peak_qps:
        query: max(cycles_total_rate{phase="sweep_probe"})
        title: Peak QPS
        scale: none
        precision: 0
      query: recall: avg(recall_mean{phase="serial_probe"})
```

A `column <name>:` line opens the block; it runs to the next
`column`, `query:`, item keyword or other table directive. Columns
appear in declaration order, the two forms interleaved freely.

| Field | Required | Meaning |
|---|---|---|
| `query` | yes | The MetricsQL expression. |
| `title` | no | The heading text, used as written. Default: the column name as written. |
| `unit` | no | The unit the values are displayed in, shown once in the heading: `Serial p99 (ms)`. |
| `stored` | no | The unit the query yields: `ns`, `us`, `ms`, `s`. Needed only when it cannot be read from the expression (below). |
| `precision` | no | Digits after the decimal point, for every cell of the column. It has this one meaning everywhere it appears; there is no significant-digits form. A column of mixed magnitude is handled with `scale` and `unit`. |
| `scale` | no | `auto` (default), `none`, or a prefix: `K`, `M`, `G`, `Ki`, `Mi`, `Gi`. |
| `note` | no | A short definition, rendered under the heading in smaller type (HTML) or as a second heading line (markdown). |

**Units.**

- With no `unit`, the renderer behaves as now for durations: it
  reads the stored unit from the expression (a `_ns`/`_us`/`_ms`/
  `_seconds` name suffix, on the metric or on the family a statistic
  such as `_max` or `_p99` is of; nmbrs's own time instruments; a
  trailing division by a power of 1000) and picks one display unit
  for the column from its largest value.
- With `unit` set to a time unit (`ns`, `µs` or `us`, `ms`, `s`),
  the values are converted from the stored unit to that unit. The
  author no longer divides by 1000000 in the query; a query that
  does is still read correctly. If the stored unit cannot be read
  from the expression, `stored:` supplies it, and a time `unit`
  with neither is a report error naming the column. It is never
  assumed.
- With `unit` set to anything else (`QPS`, `rows`, `%`), it is a
  label. No conversion is implied.
- The unit is printed once. A heading never repeats it: when the
  short form's column name already ends in the display unit
  (`serial_p99_ms` displayed in ms), the unit is not appended.

**Scale.**

- `none`: the value is printed as stored (after any unit
  conversion), with digit grouping. `5796`, `232`.
- A prefix: every cell is divided by it and the prefix joins the
  unit in the heading: `Peak QPS (K)`.
- `auto`: a prefix is chosen for the column only when every
  non-zero cell is at least 1 in that prefix. A column holding 232
  and 5796 is not scaled; one holding 12,000 and 480,000 is shown
  in K. This replaces the rule that scaled by the largest value
  alone.

**Headings.** A heading is the title, the unit, and nothing made up
from the column's name. The short form's default heading is the
name as written, on one line; underscores are no longer turned into
line breaks. A table too wide for its page is the author's to fix
with titles.

**Removed.** `header <col>: <text>` is removed; `note` replaces it,
and `title` does what it was reached for. A `header` line is a parse
error naming both. The synthesized report (SRD-113) emits `column`
blocks for its definitions.

SRD-113's open question on unit hints for designations is answered
by the same fields: a designation may be written as a mapping with
`query`, `title`, `unit`, `precision` and `scale`, and the bare
`name: agg(family)` form stays.

---

## 3. Computed values in text

A `text` body, a `title`, a `subtitle` and a `label` may quote a
value computed from the session:

```yaml
    text summary as "Summary":
     Throughput peaks at
     [[ max(cycles_total_rate{phase="sweep_probe"}) | precision=0 ]]
     queries per second, with serial p99 latency of
     [[ avg(cycles_servicetime_p99{phase="serial_probe"}) | unit=ms precision=2 ]]
     and recall@10 of [[ avg(recall_mean{phase="serial_probe"}) | precision=3 ]].
```

- `[[ <metricsql> ]]` is replaced by the expression's value.
  After an optional `|` come the presentation fields of §2 as
  `key=value` words: `unit`, `stored`, `precision`, `scale`. The
  unit is printed after the number (`6.46 ms`).
- The expression is evaluated exactly as a table column's is: the
  same evaluator, the same execution scoping (SRD-46), the same
  anchor-view handling (SRD-113) when the text sits in an item that
  takes a view.
- It must yield one value. More than one series is a report error
  that names the text item, the expression, and the label sets it
  returned; the author adds the aggregation that says which they
  meant. Nothing is picked for them.
- No series at all renders the word `n/a` and is logged once as a
  warning naming the item and the expression. A report section may
  be about a scenario that did not run, and a table in the same
  position renders an empty cell.
- `[[` in prose that is not a value is written `\[[`.

The delimiter is chosen to stay clear of `{…}`, which in report
grammar is either a workload param or strict JSON (SRD-46), and of
anything MetricsQL itself contains.

There is one evaluation path for computed values, and it is
MetricsQL. A value that is a workload param is already available as
`{name}`.

---

## 4. The `stat` item

A fifth item kind, for the few numbers a reader wants first:

```yaml
  headline: |
    stat peak_qps:
      query: max(cycles_total_rate{phase="sweep_probe"})
      title: Peak QPS
      precision: 0
      note: at the best concurrency level
    stat serial_p99:
      query: avg(cycles_servicetime_p99{phase="serial_probe"})
      title: Serial p99
      unit: ms
      precision: 2
    stat recall:
      query: avg(recall_mean{phase="serial_probe"})
      title: Recall@10
      precision: 3
```

- A `stat` takes exactly the fields of a column (§2) and obeys the
  one-value rule of §3.
- Consecutive `stat` items in a group form one row. In markdown the
  row is a one-line table, titles above values. In HTML it is a row
  of tiles.
- A `stat` has a canonical name, is persisted, listed, and
  selectable (`nmbrs report stat <glob>`) like any item. It is not a
  figure and takes no figure number.
- Under a view in `split_by:` a stat row is rendered once per
  tuple. A view in `group_by:` on a stat is a report error naming
  `split_by` and a table as the two things that might be meant: a
  stat is one number.

---

## 5. Plots

The paired form plots one metric against another
(`x1:` / `y1:`, or the compact `(x_metric, y_metric){…} by (…)`).
Four additions and three corrections.

**Several y queries against one x.** In paired mode, `y1:` … `y4:`
may each pair with `x1:`. An axis query with no `x<n>:` of its own
pairs with `x1`. Today `y2` beside `x1` finds no pairs and is drawn
as a "pending" legend entry; that outcome is removed, and a y query
that pairs with nothing is a report error.

**Several queries on one axis.** An axis key may be repeated; each
repetition adds its series to that axis:

```yaml
    plot latency_vs_throughput:
      label: "Latency against throughput"
      x1: avg(cycles_total_rate{phase="sweep_probe"}) by (conc)
      y1: avg(cycles_servicetime_p50{phase="sweep_probe"}) by (conc)
      y1: avg(cycles_servicetime_p99{phase="sweep_probe"}) by (conc)
      y-legends: [p50, p99]
      y-unit: ms
```

`y-legends` names them in declaration order. This is how two
percentiles share an axis; it does not depend on `label_set` or a
MetricsQL union, which stay out of scope here (SRD-49).

**Arithmetic in the compact form.** Each element of the compact
pair is a full expression:
`(cycles_total_rate, cycles_servicetime_p50 / 1000000){…} by (…)`.
The selector and grouping that follow the parentheses apply to every
metric selector inside them.

**A label as the x axis.** `x: <label>` already projects points
against a label carried by the y series. When the label's values are
all numeric the axis is numeric, as now. When they are not, the axis
is categorical, in natural order of the values, and `x-order:
[a, b, c]` fixes another order. A concurrency sweep is then
`x: conc` with no helper gauge.

On a categorical axis each series is drawn as on a numeric one: a
line with markers through the categories. `kind: bar` on the plot
draws grouped bars instead, one bar per series at each category.
`kind: line` is the default and may be written. `kind: bar` on a
numeric x axis is a report error.

**Axis units.** `y-unit:` / `x-unit:` (and `y2-unit:` …) take the
unit rule of §2: a time unit converts from the stored unit, anything
else is a label, and the unit is printed once, in the axis title.

**Corrections.**

- *A flat series keeps a readable axis.* When an axis's data span is
  under one part in a thousand of its magnitude, the axis is given a
  span of at least 1% of that magnitude around the data (clamped to
  a declared range, and to [0, 1] for a metric declared a ratio), so
  the ticks differ.
- *An axis title is never a raw expression.* It is, in order: the
  `y-labels` / `x-legend` text; else the single series' legend;
  else the metric family name with underscores as spaces. The unit
  follows in parentheses.
- *A single series takes the palette's first colour.* Black is not a
  default.

---

## 6. Files

- Two groups may write to one file. `file <name>` is a scope
  directive (SRD-46 §"Shared file targets"), not a named item, so
  the same filename in two groups is not a duplicate. That it is
  refused today is a defect against SRD-46; this SRD restates the
  rule because a document assembled from an inherited report and an
  added group depends on it.
- A re-render writes the files the report declares and removes
  nothing. `nmbrs report … --clean` first removes the report
  artifacts of that session that the current report no longer
  declares, listing each; it never touches the metrics database,
  logs, or anything it did not write. Report artifacts are known by
  a manifest the renderer keeps in the session directory, not by
  filename patterns.
- `--out <dir>` writes the rendering to another directory, leaving
  the session untouched.

Both flags are specified in SRD-64.

---

## 7. The HTML document

A new destination in the `to` vocabulary (SRD-46):

| destination | effect |
|---|---|
| `html` | one self-contained `.html` file per report file, beside the markdown |

```yaml
report:
  defaults:
    to: sessiondir, html
```

`nmbrs report all --to html` renders it for any session, without
the workload declaring it.

- **One file, nothing fetched.** Styles, scripts and charts are
  inline. The file opens from a mail attachment with no network.
- **The same model.** The HTML renderer consumes the resolved item
  list the markdown renderer consumes: document frame, groups,
  text with computed values, stats, tables, plots. There is no
  HTML-only directive and no item that renders in one form and not
  the other.
- **Charts are drawn from the plot model**, as inline SVG, by the
  same layout code that produces the SVG artifact, with each point's
  values available on hover. PNG remains the markdown artifact.
- **Tables** have right-aligned numeric columns in tabular figures,
  the heading and unit of §2, and the `note` under the heading.
- **Stats** are a row of tiles.
- **Theme.** Light and dark, following the reader's system setting,
  from one stylesheet. Series colours come from the report's palette
  (SRD-46), which must hold its contrast on both backgrounds; a
  palette that does not is refused for `html` with the name of one
  that does.
- **Frame and headings** follow `document:`. With
  `headings: plain` no kind suffix or number appears anywhere.
- **Reproducible.** The same session and report produce the same
  bytes. No render timestamp is written into the page.
- **Theming is the HTML document's.** The PNG artifact stays on a
  white background. Markdown cannot choose an image by theme, so a
  themed PNG would be one fixed choice presented as an option.

PDF is not a destination. A reader who needs one prints the HTML.

---

## 8. Help

`nmbrs report table --help`, `plot --help`, `stat --help` and
`text --help` list the directives that item kind accepts, each with
its values and one line of meaning, from the same vocabulary table
the parser and tab completion read (SRD-64 §3). A directive the
parser accepts and the help does not list is a test failure.

---

## Errors, in one place

| Situation | Outcome |
|---|---|
| Group named `document` | parse error naming the reserved key |
| `header <col>:` | parse error naming `note` and `title` |
| Time `unit` with no readable stored unit and no `stored:` | report error naming the column |
| `[[ … ]]` or `stat` yielding more than one series | report error with the label sets returned |
| `[[ … ]]` or `stat` yielding none | `n/a`, one warning |
| A y query pairing with no x | report error |
| `group_by: @view` on a `stat` | report error |
| Palette without contrast on both themes, `to html` | report error naming a palette that has it |

---

## Staging

Each stage is usable by itself and leaves the bundled suites
rendering.

1. **Columns** (§2), with `header` removed and the bundled suites
   and SRD-113 synthesis moved to `column` blocks.
2. **Document** (§1) and **files** (§6).
3. **Computed values and `stat`** (§3, §4).
4. **Plots** (§5).
5. **HTML** (§7), then the bundled vector suites declare it.
6. **Help** (§8) lands with each stage for the directives that stage
   adds.

Stages 1 to 3 depend on phase facts being metrics (SRD-76) only for
the bundled suites' own reports, not for the mechanism.

---

## Decided 2026-12-02

- **Computed values are written `[[ <metricsql> | fields ]]`.** Text
  holds the query inline; there is no reference-by-name form.
- **`precision` is decimal places only.**
- **A categorical x axis draws lines; `kind: bar` draws grouped
  bars.**
- **PNG artifacts are light only.**
- **A split stays in one file.** Under `split_by:` every rendering
  goes to the item's own file, one section per tuple, the heading
  carrying the tuple's values (`Sweep detail: small, 1m`). A plot's
  image files carry the tuple in their names. A split never creates
  files of its own.

## Open questions

- **Minor grid density of the PNG artifact.** Reported as too dense;
  no rule is drafted for it.
