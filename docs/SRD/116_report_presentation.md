# SRD-116 — Report presentation: a document a reader can be handed

**Status:** DRAFT 2026-12-02, amended 2026-12-29 and 2026-12-30.
Implemented: the document (§1), columns (§2), computed values (§3),
files, `--out` and `--clean` (§6), help (§8), row keys, pivot and
turned tables (§9 to §11), reference values (§12), several sessions
(§13), text bodies (§14), phase times (§15) and plots (§5). Design
only: the `stat` item (§4) and the HTML document (§7). "Staging" has
the list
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
| `title` | text | The document's first-level heading, in every file the report writes. A `file … label '<label>'` label titles that file instead. |
| `subtitle` | text | One line under the title. |
| `frame` | `session` (default) \| `minimal` \| `none` | What nmbrs adds around the author's content. |
| `headings` | `numbered` (default) \| `plain` | `numbered` is SRD-46's `## 3. Latency P99 (plot)`. `plain` is the label alone: `## Latency P99`. |

`frame`:

- `session`: the title, then the Run Details section (session,
  workload, scenario, adapter, start, end, duration, the phases that
  ran against those the workload declares, and how many scenarios it
  declares), then the content.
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

A param that only the report reads is a param the workload uses: the
check that refuses a declared param nothing references counts the
report's title, labels, bodies and queries.

The document is stored with the session, as its items are, so a
render from the session alone titles and frames the files as the run
did.

A file with a label of its own (`file <name> label '<label>'`, §6) is
titled by that label; every other file by the document's title. The
subtitle is on every file. A title or subtitle that cannot be filled
(a value that cannot be computed, a param several sessions disagree
about) keeps its words as declared and is a failure of the render
when a file that shows it was written, and only then: a roll-up file
titled by its own label is not failed by a per-run title it never
draws.

Figure numbers are still assigned under `headings: plain`, so
`nmbrs report figure 3` works; they are only not printed.

Run Details is written from the session's stored facts, so a
re-render produces the same block the run did. Its absence from a
re-rendered file is a defect against SRD-46.

The `Phases` row says what ran (amended 2026-12-30):
`14 of 50 declared, in 26 runs` is fourteen of the workload's fifty
phases, run twenty-six times between them, since a phase inside a
`for` scope runs once for each iteration. The counts are of the
latest execution's stored phase outcomes; a phase that was skipped is
not a run. Outcomes other than a completed run follow in parentheses
with their counts (`1 completed with failures`, `1 failed`,
`3 skipped`). A session that stored no
outcomes says only how many phases are declared. The row beside it is
`Scenarios declared`: the one that ran is named in the `Scenario`
row. Before, both rows gave the workload's declared counts under
headings that read as what ran.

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

An expression too long for a line is written folded: `query: >-`,
then the expression on the lines indented under it, which are joined
by spaces. The one-line form folds the same way
(`query: <name>: >-`). A report's body is a single YAML string, so
this is the report's own folding, written as YAML writes it; the
session stores the expression as one line.

A table of columns is drawn from its directives alone. A line in its
body that is none of them is a parse error that lists them: it is a
misspelt directive or a field written outside its block, and read as
anything else it would change nothing.

A table with no columns is the older form (SRD-46): the names of the
measures to show, separated by commas; `filter=<pattern>`;
`details=hide`; and an aggregate such as
`mean(recall) over profile~label`. A line that is none of those is a
parse error that lists them too (amended 2026-12-30). Before, any
other text was taken for the name of a measure, and since no measure
is named with a space, a colon or an equals sign, the line selected
nothing and the table was drawn as though the line were not there. A
well-formed name that selects no measure the session recorded is not
an error, because one workload may name a measure that one adapter
records and another does not; the table is drawn without it and the
render says which name selected nothing.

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
  conversion), with digit grouping. `5,796`, `232`.

A time in a declared unit (`unit: ms`) takes no prefix, so it is
printed as `none` prints: `1,492` under `p99 (ms)`.
- A prefix: every cell is divided by it and the prefix joins the
  unit in the heading: `Peak QPS (K)`.
- `auto`: a prefix is chosen for the column only when every
  non-zero cell is at least 1 in that prefix. A column holding 232
  and 5796 is not scaled; one holding 12,000 and 480,000 is shown
  in K. This replaces the rule that scaled by the largest value
  alone.

**Headings.** A heading is the title, the unit, and nothing made up
from the column's name. In a markdown file it is one line, `Serial
p99 (ms)`, with the note under it; the short form's default heading
is the name as written, and underscores are not turned into line
breaks. A table too wide for its page is the author's to fix with
titles.

On a terminal a table has to fit the width it is given, so there a
heading still wraps, at spaces and at underscores. The two are the
same table: one model, laid out once, written for the file and for
the terminal.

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
    text summary label "Summary":
     Throughput peaks at
     [[ max(cycles_total_rate{phase="sweep_probe"}) | precision=0 ]]
     queries per second, with serial p99 latency of
     [[ avg(cycles_servicetime_p99{phase="serial_probe"}) | unit=ms precision=2 ]]
     and recall@10 of [[ avg(recall_mean{phase="serial_probe"}) | precision=3 ]].
```

- `[[ <metricsql> ]]` is replaced by the expression's value.
  After an optional `|` come the presentation fields of §2 as
  `key=value` words: `unit`, `stored`, `precision`, `scale`. The
  unit is printed after the number (`6.46 ms`). A quoted value has
  no heading, so `title` and `note` there are an error.
- The expression is evaluated exactly as a table column's is: the
  same evaluator, the same execution scoping (SRD-46), the same
  reference series (§12). It is printed as a column holding that one
  value would print it, so a figure in a sentence is the figure the
  table beside it shows.
- In the label of an item that is split (`split_by:`, SRD-113) the
  value is computed for each rendering's tuple. In the label of an
  item that takes a view in `group_by` or `series` it is computed
  over the whole execution, since the label heads every row.
- A value that cannot be computed fails the item that quotes it, by
  name, and that item is not rendered; the others are, and the render
  exits non-zero. In the document's title it is reported the same
  way and the title keeps its words as declared.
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
  one-value rule of §3: its query yields one value. A query that
  yields several series fails the row, naming the stat and the label
  sets returned. A query that yields none reads `n/a`, with one
  warning naming the stat. A row none of whose stats has a value is
  not drawn, as a table with no rows is not.
- Consecutive `stat` items in a group form one row. In markdown the
  row is a one-line table, titles above values: the table a `table`
  with these columns and no `group_by` draws, laid out by the same
  code. In HTML it is a row of tiles (§7). On a console it is a line
  for each stat: its title, its value and unit, and its note. A
  table's console form wraps a heading to the width of its values,
  and under a title of several words a short number would leave a
  word to a line.
- A row is one section of the page. Its anchor is the name of its
  first stat. Its heading is the `label` of its first stat, and
  without one the name of its group as a heading (`headline` reads
  `Headline`). A `label` on a later stat of the row is an error: it
  would head nothing.
- A `stat` has a canonical name, is persisted, listed, and
  selectable (`nmbrs report stat <glob>`) like any item; selecting
  one stat renders its row. It is not a figure and takes no figure
  number. A row is in the page and has no file of its own.
- A stat takes `to` and `split_by`, and no other style: a row is
  routed and split as its first stat is, and a stat of the row that
  says otherwise is an error.
- Under a view in `split_by:` a stat row is rendered once per
  tuple. A view in `group_by:` on a stat is a report error naming
  `split_by` and a table as the two things that might be meant: a
  stat is one number.

---

## 5. Plots

The paired form plots one metric against another
(`x1:` / `y1:`, or the compact `(x_metric, y_metric){…} by (…)`).
Five additions and three corrections.

**Several y queries against one x.** In paired mode a y query on any
axis, `y1:` … `y4:`, pairs with `x1:`. A plot has one x: there is no
`x2:`. Until 2026-12-30 `y2` beside `x1` found no pairs and was drawn
as a "pending" legend entry; that outcome is removed. A y query whose
series do not pair with any x series is a report error that names the
labels each side carries, since the two `by` lists differ. A y query
that returns no series at all is the plot's ordinary no-data outcome,
as it is for `y1:`.

**Several queries on one axis.** An axis key may be repeated in a
plot's body; each repetition adds its series to that axis:

```yaml
    plot latency_vs_throughput:
      label: "Latency against throughput"
      x1: avg(cycles_total_rate{phase="sweep_probe"}) by (conc)
      y1: avg(cycles_servicetime_p50{phase="sweep_probe"}) by (conc)
      y1: avg(cycles_servicetime_p99{phase="sweep_probe"}) by (conc)
      y-legends: [p50, p99]
      y1-unit: ms
```

The repeated query shares the axis in every way: its range, its side,
its scale and its unit. Its series are drawn as the axis's first
query's are, each in the next colour.

`y-legends` names the queries: axis by axis, and within an axis in
declaration order. With one query to an axis that is one entry to an
axis, as before. This is how two percentiles share an axis; it does
not depend on `label_set` or a MetricsQL union, which stay out of
scope here (SRD-49). With no legend, a repeated query's series are
named by its metric family, so the two can be told apart.

A compact pair on a repeated `y1:` must name the x the plot already
has; another x is an error.

**Arithmetic in the compact form.** Each element of the compact
pair is a full expression:
`(cycles_total_rate, cycles_servicetime_p50 / 1000000){…} by (…)`.
The selector and grouping that follow the parentheses apply to every
metric selector inside them. The element is read by the MetricsQL
parser, and each operand of its arithmetic that reads a series is
aggregated by itself: the example's second element is
`avg(cycles_servicetime_p50{…}) by (…) / 1000000`, and `(a, b / c)`
divides one aggregate by another. In the form whose elements carry
their own aggregation, `(max(a), max(b) / 1000, {…}) by (…)`, each
aggregate takes the grouping and each selector the matchers. An
element with no arithmetic expands as it always has.

**A label as the x axis.** `x: <label>` already projects points
against a label carried by the y series. When the label's values are
all numeric the axis is numeric, as now. When they are not, the axis
is categorical, in natural order of the values, and `x-order:
[a, b, c]` fixes another order: the values listed come first, in the
order listed, and any value not listed follows them in natural
order. A concurrency sweep is then `x: conc` with no helper gauge.
`x-order` on a numeric axis, and `x-ticks`, `x-range` or an
`x-scale` other than `linear` on a categorical one, are report
errors: the categories are the ticks. The plot's first query decides
which kind the axis is, and every query on it then agrees: a later
query whose values of the label are not all numbers, on an axis the
first made numeric, is a report error.

On a categorical axis each series is drawn as on a numeric one: a
line with markers through the categories. `kind: bar` on the plot
draws grouped bars instead, one bar per series at each category,
each from zero. `kind: line` is the default and may be written.
`kind: bar` on a numeric x axis is a report error, and so is
`kind: bar` on a plot whose y axis is logarithmic, which has no zero.
Each axis's bars stand on that axis's own zero, so every axis of a
bar plot shows it. What the plot's own text rules out (bars or an
order beside an `x1:` query, bars beside a scale written `log`) is
refused before any query runs.

**Axis units.** `x-unit:` and `y1-unit:` … `y4-unit:` take the unit
rule of §2: a time unit converts from the stored unit, anything else
is a label, and the unit is printed once, in the axis title.
`y-units: [ms, QPS]` gives them axis by axis, as `y-labels` gives
titles. The stored unit is read from the axis's query as a column's
is from its expression, and `x-stored:` and `y1-stored:` …
`y4-stored:` state it where the query does not, as a column's
`stored:` does. A time unit on an axis whose stored unit is neither
read nor stated is a report error, and so is one on an axis whose
queries do not agree on it. A stored unit with no unit to convert to,
or beside a unit that is a label, is a report error too. Declared
bounds and ticks (`y1-range`, `y1-ticks`) are in the displayed unit.
Axis 1's unit is written `y1-unit:` and not `y-unit:`, as every
per-axis directive is (SRD-65).

Three things follow from showing the unit once:

- On an axis displayed in a time unit, a metric family is named in
  the title without the unit its own name states:
  `phase_duration_ns` in milliseconds is titled
  `phase duration (ms)`, not `phase duration ns (ms)`.
- An axis drawn in another axis's range has no rail and so no title
  (SRD-65: every axis after the first is drawn on the left unless
  its `side` says `right`, and only axis 2 has a right rail). Its
  unit then follows each of its series in the legend. A legend the
  plot writes itself (`y-legends`, `yN-legend`) is the plot's own
  text, and is left as written.
- A categorical x axis takes a label for a unit, and not a time
  unit: its values are names.

The values a plot writes beside its image, `--csv-also` and
`--verbose`, are the stored ones. A unit is the figure's.

**Corrections.**

- *A flat series keeps a readable axis.* When an axis's data span is
  under one part in a thousand of its magnitude, the axis is given a
  span of at least 1% of that magnitude around the data (clamped to
  a declared range, and to [0, 1] for a metric declared a ratio), so
  the ticks differ.
- *An axis title is never a raw expression.* It is, in order: the
  `y-labels` / `x-legend` text; else the single series' legend;
  else the metric family name with underscores as spaces, the
  families of an axis with several queries joined by commas. The
  unit follows in parentheses.
- *A single series takes the palette's first colour.* Black is not a
  default.

---

## 6. Files

- Two groups may write to one file. `file <name>` is a scope
  directive (SRD-46 §"Shared file targets"), not a named item, so
  the same filename in two groups is not a duplicate. Whichever
  group gives the file a label (`label '<label>'`) titles it; two
  groups that give it different labels are a parse error. The file
  is stored with the session once, with that label.
- A re-render writes the files the report declares and removes
  nothing. `nmbrs report … --clean` also removes the report
  artifacts of that session that the current report no longer
  declares, listing each: files, and the sections of report files
  that stay. It never touches the metrics database, logs, or
  anything it did not write. Report artifacts are known by a
  manifest the renderer keeps in the session directory, not by
  filename patterns (SRD-64 §2.0 has the rule).
- `--out <dir>` writes the rendering to another directory, leaving
  the session untouched: every file of the render, its images and
  its index included, goes under `<dir>`, and the session's db is
  not opened where it is. The render reads a copy of it (§13 says
  why a copy). A synthesized report, which otherwise has a `report/`
  directory of its own inside the session, is written straight into
  `<dir>`. `--out` applies to a render (`all`, an item's name, a
  glob, a figure number); with anything else it is a usage error.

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
  inline. The file opens from a mail attachment with no network. It
  is `<report file stem>.html`: `summary.html` beside `summary.md`.
- **The same model.** Each renderer hands the page the thing it
  drew: the text renderer its expanded prose, the table renderer the
  table it laid out, the plot renderer its chart. The HTML document
  is those, in item order, inside the frame `document:` declares.
  There is no HTML-only directive and no item that renders in one
  form and not the other.
- **Written whole.** A markdown page is updated a section at a time;
  an HTML document is one file with nothing beside it to patch from.
  It is written by a render of the whole report (`nmbrs report all`,
  and the render a run makes when it ends). A render of some items
  leaves it as it was and says so, with the command that rewrites
  it.
- **Charts are drawn from the plot model**, as inline SVG, by the
  same layout code that produces the SVG artifact. Each point has a
  hover target larger than its mark, showing its series and its
  values, and under each chart its points are listed as a table the
  reader can open, so no value is reachable by pointer alone. A
  chart of sixty points or fewer also takes keyboard focus point by
  point; past that the table is the keyboard's way in, since a
  reader should not have to tab through hundreds of marks to get
  past a chart. The drawing carries no title of its own: the heading
  of its section says the same words. PNG remains the markdown
  artifact, with its title drawn in it.
- **A plot's companion table goes where the plot goes** (`with-table`,
  SRD-46): into the document when the plot is, as the section after
  it.
- **Tables** have right-aligned numeric columns in tabular figures,
  the heading and unit of §2, and the `note` under the heading.
- **Stats** are a row of tiles: the title, the value with its unit
  beside it, and the note. A tile's value is set in the page's own
  face in proportional figures; nothing on a tile is coloured as a
  series.
- **Prose** is the text body's markdown as HTML (CommonMark with
  tables). Raw HTML in a body is shown as text, not interpreted: a
  report is rendered from sessions other people recorded.
- **Theme.** Light and dark, following the reader's system setting,
  from one stylesheet. Text, axes and grid take the page's inks, not
  black on white.
- **Series colours need steps for both backgrounds.** The palette
  `light_dark` has, for each of its eight series, a step chosen for
  a light page and a step chosen for a dark one; the document draws
  each series with the step for the reader's theme. It is the
  palette of a plot that goes to `html` and names none. A palette
  with one set of steps (every other palette of SRD-46) is refused
  for `html`, with `light_dark` named: its colours were chosen for a
  white background, and several of each are lost on a dark one. A
  colour written on a plot or a series (`color=#RRGGBB`) is drawn as
  written in both themes, except black and white: those are the
  renderer's ink and surface, and take the page's.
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
`text --help` list what that item kind accepts. The per-item directives come from the
vocabulary table the parser and tab completion read (SRD-64 §3). The
forms that are written in a body, and so have no flag, are listed
with one line of meaning each: a table's body, the fields of a
`column` and of a `key` block, a plot's body, what a label or a text
body may hold (`{param}`, `[[ … ]]`), a stat's fields and the lines
of its row, and, under `text`, the report's `document:` keys and its
`reference:` block. Those lines are held to
the parsers by tests: a directive a parser reads and the help does not
list is a test failure, as is a closed set of values the two disagree
about. For a plot's body the test parses a body with each line the
help lists, and holds each per-axis word the parser reads to a line
of help.

The plot help names `docs/guide/plot_reference.yaml`, a workload that
draws a plot for each directive. A test runs it and fails when one of
its plots does not draw, so the reference cannot fall behind the
renderer. (Before 2026-12-30 nothing ran it, and 43 of its 51 plots
did not draw: the run recorded none of the metrics they read.)

---

## 9. Row keys

A table's rows are named by the labels in `group_by`. A label gets
presentation the way a column does, in a `key` block:

```yaml
    table traces:
      group_by: table_state, trace_point
      key trace_point:
        title: When traced
        value 1_before_recall: Before the recall sweep
        value 2_after_recall: After the recall sweep
      key table_state:
        title: Table state
```

| Field | Meaning |
|---|---|
| `title` | The heading of the label's column. Default: the label as written. |
| `unit` | A label for the heading, shown once: `Requests in flight (count)`. |
| `note` | As a column's `note`. |
| `value <as recorded>: <as shown>` | The text shown for one value of the label. Repeatable. A value holding a space or a colon is quoted. |

- The `value` lines also order the label's values: listed values come
  first, in the order listed, and any others follow in natural order.
  With no `value` lines the order is natural order, as now.
- A `key` block names a label of `group_by` or of `pivot` (§10). One
  that names neither is a parse error: it would change nothing.
- A `key` block runs to the next `key`, `column`, `query:`, item
  keyword or other table directive, as a `column` block does.

---

## 10. Columns across a label

`pivot: <label>[, <label>]` lays a label's values across the table
instead of down it:

```yaml
    table recall:
      group_by: rerank_k
      pivot: table_state
      column recall:
        query: avg(recall_mean{phase="recall"}) by (table_state, rerank_k)
        title: "[table_state]: recall@10"
        unit: fraction
```

- Each column is drawn once for every value of the pivot label that
  the table's results carry, in the label's order (§9). The columns
  of one declared column stand together, in declaration order: every
  state's recall, then every state's p50.
- Whether a column is spread is decided by that column's own
  results. A column whose results do not carry the pivot label is
  drawn once.
  That is how a column that is one figure for the row (a reference,
  a ratio of two states) sits beside the ones that are spread.
- The heading of a spread column is its `title` with each
  `[<label>]` replaced by that value's shown text (§9). A title with
  no placeholder gets the value in front: `live: recall@10`. The
  bracket form is the one plot legends already use (SRD-46).
- A pivot label is not also a `group_by` label; naming it in both is
  a parse error. A pivot label that no result carries is reported as
  a missing `group_by` label is: a warning naming the labels the
  session has.

---

## 11. Measures down the side

`transpose: true` draws the table turned: each declared column is a
row, and each row is a column.

```yaml
    table summary:
      group_by: table_state
      transpose: true
      measure_title: Measure
      column recall_400:
        query: avg(recall_mean{phase="recall",rerank_k="400"}) by (table_state)
        title: Recall@10 at re-rank depth 400
        unit: fraction
      column peak_qps:
        query: max(max_over_time(cycles_total_rate{phase="step"}[30d])) by (table_state)
        title: Peak throughput
        unit: QPS
```

- The first column holds each measure's heading: its title and its
  unit, as §2 writes a column heading. `measure_title` heads it;
  default `Measure`.
- Each remaining column is one row of the table as it would have
  been drawn: one per `group_by` tuple, headed by the tuple's shown
  values (§9), several joined by `, `. A table with no `group_by`
  has one, headed by `value_title`; default `Value`.
- Every cell keeps the presentation of its own measure, so a row may
  be in milliseconds and the next a count. Scale and time unit are
  chosen per measure over its row, as they are per column otherwise.
- `transpose` and `pivot` are not combined. A turned table already
  has its labels across the top, and naming both is a parse error
  that says so.

This is the form for a summary: a handful of different measures,
compared across a few rows.

---

## 12. Reference values

A report often stands beside figures it did not measure: an earlier
round, another system, a published result. They are declared as data,
under a third reserved key of `report:`:

```yaml
report:
  reference: |
    # one sample per line, in the Prometheus text format
    published_qps{dataset="example",in_flight="1",state="published"} 148
    published_qps{dataset="example",in_flight="4",state="published"} 847
    published_recall{dataset="example",rerank_k="400",state="published"} 0.9929
```

- Each line is a series of one value: a metric name, labels, a
  number. `#` starts a comment. The author chooses the labels, and
  chooses them to line up with the labels the run's own series carry,
  because that is how a reference lands on the right row
  (`group_by`), in the right column (`pivot`), or beside the right
  measure.
- A reference series is read by any expression of the report, by
  name, exactly as a recorded series is, and holds its value over the
  whole span of the report. So a reference column is a column, a
  ratio to a reference is arithmetic, and a row of references in a
  turned table (§11) is `measured or reference`:

  ```yaml
      column qps:
        query: >-
          max(cycles_total_rate{phase="step"}) by (state, in_flight)
          or max(published_qps{dataset="{dataset}"}) by (state, in_flight)
  ```

- A reference is read at the end of the report's span, which is
  where a rollup (`max_over_time(x[30d])`, `last_over_time(x[30d])`)
  is read too. Arithmetic and `and on (...)` pair two operands where
  their samples are at one time, so a measured operand beside a
  reference is written as a rollup. A bare series is its samples
  where they were recorded, and pairs with a reference nowhere.
  Two bare series pair at every window that recorded them both,
  because a window's samples are at one instant (SRD-40a §2.4): two
  measures of one phase meet, and two phases that ran one after the
  other share no window and are brought together with rollups.
  `or` is not arithmetic: it adds the series the other side lacks,
  whenever they were sampled, which is why `measured or reference`
  needs no rollup.
- Nothing is expanded inside the block. The block holds every
  reference the report might draw on; the expressions choose among
  them, and it is the expressions that take workload params.
- A reference name that is also a metric family of the session is a
  report error naming it. A reference never stands in for a recorded
  value.
- A line that does not parse is a workload load error with its line
  number. A group named `reference` is a parse error that names this
  key.
- The block is stored with the session, so a later render from the
  session alone has it.

There is no table directive for a reference, and no second evaluation
path: MetricsQL is the one way a value is computed (§3).

Two label functions do the rest of the lining up (SRD-49 §1.2).
`label_set` gives a measured value a label its series do not carry,
so that it and a reference stand in two columns of one table:

```yaml
    table load:
      group_by: source
      transpose: true
      column seconds:
        query: >-
          label_set(max(load_seconds), "source", "measured")
          or max(published_load_seconds) by (source)
```

`label_value` reads a label as a figure, which is how a table says
where a peak was and not only how high:

```yaml
      column peak_in_flight:
        query: max(label_value(topk(1, <throughput>) by (state), "in_flight")) by (state)
        title: Requests in flight at the peak
        unit: count
```

---

## 13. A report over several sessions

`--db` or `--session-path` may be given more than once, and `--db`
takes a comma list. The report then reads the sessions together:
every series of every session, each as its session recorded it. This
is SRD-46's multi-session source; this section says what a report
needs from it. The same view is what `nmbrs report table` and
`nmbrs report plot` read when they are given several dbs.

```
nmbrs report all workload=suite.yaml \
    --session-path runs/small --session-path runs/large --out rendered
```

- **Each session's series stay its own** (ruling of 2026-12-31). The
  sessions are read as one store in which every series is one
  session's, with every label that session recorded, `session` among
  them. No series of one session is joined to a series of another,
  whatever labels the workload did or did not give its run. The view
  is the same shape for one session and for several: series itemized
  by their dimensions, of which the session is one.
- **Aggregating over sessions is the query's.** An aggregation that
  leaves `session` out covers every session:
  `avg(recall_mean) by (rerank_k)` is the mean over the passes read.
  One that keeps it gives each session's:
  `avg(recall_mean) by (session, rerank_k)`. The same expression is
  right over one session and over five.
- **A table lays sessions out by any label that tells them apart.**
  `group_by: session` always does. A label the workload gave its run
  does too, and reads by a name the author chose: a workload gives
  its run one with a single-valued loop over a param
  (`for: "dataset in {dataset_name}"`), as it would give a phase one.
  A loop variable may not have a param's name, so the two are named
  apart. Either way a table renders one row from one session and five
  from five, from the same declaration. An expression that keeps
  `session` on its series where the table lays out no label that
  tells the sessions apart puts several series in one cell, and the
  table says so (the crowded-cell warning), as it does for any label
  an expression keeps and the table does not lay out.
- **A session's name in the view is its id**: the value its `session`
  label recorded, which is its directory's name. Sessions that
  recorded the same id (two passes that each kept a session under one
  dataset's name) are still read apart. The first given keeps the id,
  and each later one is `<id>~2`, `<id>~3`, in the order the sessions
  were given: in its series' `session` label, and in its execution
  and phase rows. The render names each session that reads under
  another name than it recorded, with its path, on stderr, and Run
  Details shows the name each session reads under.
- **`--out <dir>` is required.** A render of several sessions writes
  into none of them (§6), and without `--out` it is a usage error.
- **The sessions are read from copies.** Each db is copied, with its
  write-ahead log when it has one, into a working directory that the
  render removes when it ends; the copies are read into the one db
  the renderers read. Each copy is first brought to the store layout
  this build writes, so sessions recorded in the earlier layout and in
  this one are read together
  ([SRD-77](77_working_sessions_and_refine.md) §Invariants, 6); it is
  the copy that is converted. A session is never opened where it is, because
  opening a db that was written in WAL mode creates files beside it
  even for a reader. This is the whole of "read-only": nothing is
  written into a session or beside it.
- **The report is the first session's**, as it stored it, unless
  `workload=<file>` names the report to render.
- **No session's record is written over another's.** Every session's
  key/value rows (its id as it recorded it, the origin of its clock,
  the tables stored in it) are in the view under its name: the table
  is keyed by session and key. What the view does not yet hold for
  every session is the first session's alone: execution metadata,
  which holds the stored report items, and exemplars, phase errors
  and lifecycle events. Open: carrying each of these for every
  session.
- **A param must have one value.** `{name}` in an item is replaced
  when every session recorded the same value for it. When they
  differ, the item that uses it is a report error naming the param
  and each session's value, and is not rendered; the other items are.
  What differs between sessions belongs in a label. A value given on
  the command line (`name=value`) is one value, and settles it.
- **The newest execution of a series is its session's.** A reader
  shows the newest execution of a series (SRD-77): a refined phase
  replaces its earlier run. Each session numbers its own executions,
  and since no series of one session meets another's, two sessions'
  numbers are never compared. Each session's series is read from that
  session's newest execution of it, and `executions: latest` is each
  session's newest execution, whichever series it recorded (SRD-77
  §Invariants, 6). A series of the whole session has no execution,
  and is read for one over that execution's span in its own session
  (SRD-77 §Invariants, 6).
- **The activity table lists each session's activities.** The table
  form that lists a row for each activity (SRD-46) reads each
  session's rows from that session's latest execution, and names the
  session in a row when it reads several.
- **A session-wide series is read over its own session's phases.** A
  series a session records for the whole run (a host measure) is read
  over a phase by the phase's stretch of the clock (SRD-118). Two
  sessions' clocks may overlap, so a phase frames only the series of
  the session it ran in.
- **Run Details lists each session**: a row per session, in the order
  given, with a column for each fact.

---

## 14. Text bodies

Amends SRD-46 §"File scoping", which said indentation is cosmetic
everywhere.

A named text block owns the lines that follow its `text` line and are
indented more deeply than it. They are its body, taken as written
less their common indentation: blank lines, lists, tables, headings
from the third level down, and lines that begin with a word the
report grammar uses elsewhere are all prose there. The block ends at
the first non-blank line that is not indented more deeply than its
`text` line.

A body's own headings start at `###`. A first- or second-level
heading line in a body is a parse error: a report file is its title
and then second-level sections, one per item, and a section is found
again by running to the next second-level heading, so one inside a
body would cut the item's section short on the next render.

- Before, a body lost its blank lines and its indentation, a `#`
  line was dropped as a comment, and a body line beginning with
  `table`, `text`, `plot` or `file` silently began another item.
- The identity lines of the stored form (`label`, `target`, `to`,
  `order`) are read only at the head of a body, before its first line
  of prose.
- A line that follows a text block at the block's own indentation and
  is not the start of an item is a parse error that says a text body
  is indented under its `text` line.
- The single-line form (`text <prose>`) is unchanged; lines indented
  under it continue it.
- A `text` line with nothing after it begins a block with no name,
  and its body is the lines indented under it. Before 2026-12-30
  such a line began nothing: it and its body were read as lines of
  the item before it, so a plot above the block failed on the block's
  prose and a file above it dropped the prose silently. A `plot`,
  `table` or `file` line with nothing after it is a parse error that
  asks for the name.

---

## 15. Phase times

A session stores when each phase started and ended, to the
nanosecond. A report's expressions read those times as series, so an
interval between two phases is the time between them and not the
time between two samples: a phase's first sample is recorded up to a
reporting interval after the phase starts.

| Series | Value |
|---|---|
| `phase_started_ns` | when the phase started, in nanoseconds since the Unix epoch |
| `phase_ended_ns` | when it ended, in the same |
| `phase_duration_ns` | how long it ran, in nanoseconds |

- There is one series of each for every phase that ran, labelled
  `phase` and with the labels of the scopes the phase ran under, the
  ones its metrics carry: a phase run once per `depth` has a series
  per `depth`. A phase that did not run has none.
- Where a phase ran in more than one execution of a session, the
  times are of the newest, as a metric's values are.
- They are read as a reference is (§12): at the end of the report's
  span, so they pair with a rollup, a reference and each other.
- The names end in `_ns`, so a time column reads the unit (§2):
  `unit: s` on a difference of two of them is that many seconds.
- A value is a 64-bit float, as every value an expression reads is.
  A length is exact to the nanosecond. A start or an end, counted
  from 1970, is exact to 256 nanoseconds, and so is a difference of
  two of them.
- A name that is also a metric the session recorded is a report
  error for an expression that reads it, naming the metric to
  rename. A phase time never stands in for a recorded value, nor a
  recorded value for a phase time.
- A report over several sessions (§13) reads the phase times of each.
  A phase-time series carries its session's `session` label, as the
  session's metrics do, so two sessions' phases are told apart the
  way their metrics are.

```yaml
table intervals:
  transpose: true
  column gate_wait:
    query: >-
      max(phase_ended_ns{phase="gate"})
      - max(phase_started_ns{phase="gate"})
    title: Waiting at the gate
    unit: s
  column before_gate:
    query: >-
      max(phase_started_ns{phase="gate"})
      - max(phase_ended_ns{phase="load"})
    title: Last write until the gate began
    unit: s
```

## Errors, in one place

| Situation | Outcome |
|---|---|
| Group named `document` | parse error naming the reserved key |
| `header <col>:` | parse error naming `note` and `title` |
| Time `unit` with no readable stored unit and no `stored:` | report error naming the column |
| `[[ … ]]` or `stat` yielding more than one series | report error with the label sets returned |
| `[[ … ]]` or `stat` yielding none | `n/a`, one warning |
| A y query pairing with no x | report error; when the two are grouped by different labels, it names both label sets |
| A further query on an axis that has no query | report error naming the axis |
| `x-order`, or `kind: bar`, on a numeric x axis | report error saying why the axis is numeric |
| `x-ticks`, `x-range`, or an `x-scale` other than `linear`, on a categorical x axis | report error listing the categories |
| `kind: bar` on a plot with a logarithmic y axis | report error naming the axis |
| A query whose values of the x label are not all numbers, on an axis the plot's first query made numeric | report error naming the query |
| A time unit on an axis whose stored unit is neither read from its queries nor stated with `<axis>-stored:` | report error naming the directive to write |
| An axis whose queries do not agree on the stored unit | report error naming two that differ |
| `<axis>-stored:` with no `<axis>-unit:`, or beside a unit that is a label | report error |
| A time unit on a categorical x axis | report error |
| `y-unit:` or `y-stored:` | parse error naming `y1-unit:` / `y1-stored:` |
| `group_by: @view` on a `stat` | report error |
| A palette with one set of steps on a plot that goes to `html` | report error for the plot, naming `light_dark` |
| `label` on a stat that does not begin its row | parse error: it would head nothing |
| `to` or `split_by` on a stat that differ from its row's | parse error naming the row |
| A row of stats none of which has a value | not drawn; the render says so, as for a table with no rows |
| `key` block for a label in neither `group_by` nor `pivot` | parse error |
| A label in both `group_by` and `pivot` | parse error |
| `transpose` with `pivot` | parse error |
| Group named `reference` | parse error naming the reserved key |
| A `reference:` line that does not parse | workload load error with its line number |
| A reference name that is a metric family of the session | report error naming it |
| A phase-time name (§15) that is a metric family of the session, read by an expression | report error naming it |
| A param with different values across the sessions of one render | report error for the items that use it |
| Several sessions without `--out` | usage error |
| A line after a text block, at its indentation, that starts no item | parse error |
| A `#` or `##` heading line in a text body | parse error naming `###` |
| `as` on the first line of a `text` or a `file` item | parse error giving the `label` form to write (SRD-46) |
| A line in a table of columns that is not a table directive | parse error listing the directives |
| A line in a table with no columns that is no measure name, filter, aggregate or `details=hide` | parse error listing them |
| A measure name in a table with no columns that selects nothing the session recorded | the table is drawn without it; a note names it |
| `title` or `note` on a `[[ … ]]` value | report error for the item |
| A file given two different labels | parse error naming both |
| `--out` with anything but a render | usage error |
| A bare word after a render's selector that no flag takes | usage error naming it |
| A label function called with the wrong arguments, or one that leaves two series with the same labels | report error for the item (SRD-49) |
| Sessions that recorded one series under different executions | usage error naming the series and both sessions |

---

## Staging

Each stage is usable by itself and leaves the bundled suites
rendering.

| Stage | State |
|---|---|
| **Columns** (§2), with `header` removed and the bundled suites and SRD-113 synthesis moved to `column` blocks | built |
| **Row keys, pivot and turned tables** (§9 to §11) | built |
| **Document** (§1) | built |
| **Files** (§6): one file from several groups, `--out` | built |
| **Files** (§6): `--clean` by manifest | built |
| **Computed values** (§3) | built |
| **Text bodies** (§14) | built |
| **Reference values** (§12) and **several sessions** (§13) | built |
| **Phase times** (§15) | built |
| **Help** (§8) | built for what is built |
| **Plots** (§5) | built |
| **`stat`** (§4) and **HTML** (§7) | built; the bundled vector suites do not declare it yet |

Nothing built depends on phase facts being metrics (SRD-76) except
the bundled suites' own reports.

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

## Decided 2026-12-29

These came from one question: how much of a report written for
readers could nmbrs render from a session with no step outside it.
The measured cells already could. What could not was arrangement and
naming (§9 to §11), figures the run did not measure (§12), a table
over several runs (§13), and prose with structure (§14).

- **A reference is data, not a kind of column.** It is declared as
  series and read by MetricsQL (§12), so comparison needs no new
  table concept and no second way to compute a value.
- **Sessions are told apart by labels, not by a session column.**
  The report grammar does not learn about sessions (§13).
- **A pivot spreads each column in place** (§10). There is no option
  to group the spread columns by value instead.
- **A text body is delimited by indentation** (§14), the one place
  in the report grammar where indentation carries meaning.

## Decided 2026-12-30

These were settled while building §1 to §3 and §9 to §14.

- **A heading is one line in a file and wraps on a terminal** (§2).
  One table model is laid out once and written twice.
- **A table of columns refuses a line it does not read** (§2), and so
  does a table with none: the older form takes measure names, a
  filter, an aggregate and `details=hide`, and nothing else.
- **A text body's headings start at the third level** (§14).
- **`stat` was built with HTML** (§4). A table with no `group_by` is
  its markdown form, and the tile is its HTML form.
- **`--out` reads copies, and several sessions are read no other
  way** (§6, §13). A reader that opens a WAL db in place writes
  beside it.
- **Sessions read together stay itemized** (§13). Before
  2026-12-31 the `session` label was dropped when sessions were read
  together, so series of two sessions with otherwise equal labels
  became one series holding both sessions' samples. A value read at
  the end of the run was then the last session's, shown under
  whichever labels the first had, and nothing said so. Sessions that
  recorded one series under different execution numbers were refused
  together for the same reason; that refusal is gone with its cause.
- **A plot is rendered from the resolved item**, as a table is: its
  image is written under the directory the render writes into, and a
  param given on the command line reaches its body and its label.
  Before, the plot renderer looked the plot up again by name, read
  the session's params only, and wrote the image beside the db.
- **Label functions are evaluated** (SRD-49 §1.2): `label_set`,
  `label_del`, `label_keep`, `label_copy`, `label_move` and
  `label_value`. They are what a table needs to say where a peak was
  (`label_value` over `topk`) and to stand a measured figure beside a
  reference in a turned table (`label_set`).
- **A long expression is written folded** (§2): `query: >-` and the
  lines indented under it.
- **A time in a declared unit groups its digits** (§2), as `scale:
  none` does.
- **A title that cannot be filled fails only the files that draw
  it** (§1).
- **A bare word after a render's selector is refused** (SRD-64).
- **A heading is `label` on every kind, and `as` is a file stem
  only** (SRD-46). `text <name> as "…"` and `file <name> as '…'` are
  refused with the line to write.
- **Run Details counts the phases that ran** (§1), against those
  the workload declares, and heads the scenario count as declared.
- **Phase times are series** (§15): `phase_started_ns`,
  `phase_ended_ns` and `phase_duration_ns`, from the times the
  session stores for each phase.
- **A split's heading names each value's label**
  (`Sweep detail: ds=small, tier=1m`, SRD-113). The entry of
  2026-12-02 above wrote the values alone; a value alone, a number
  above all, does not say what it is a value of.
- **An HTML document is written whole** (§7), by a render of the
  whole report, since it has no parts on disk to patch from.
- **`light_dark` is the palette of the HTML document** (§7). No
  palette of SRD-46 before it had steps for a dark page, so the rule
  that a palette must hold on both backgrounds had nothing to name.
  Its sixteen steps are a published set, checked by a test for
  lightness band, chroma, and separation between neighbouring steps
  under protanopia, deuteranopia and normal vision, on each
  background. The eight dark steps also all reach 3:1 contrast
  against the dark surface. Four of the light steps (the second to
  the fifth) do not reach 3:1 against white, which is why every
  chart has its points as a table: no reader depends on telling a
  pale line from the page.
- **A chart is themed by the stylesheet, not redrawn** (§7). The
  drawing is the one the SVG artifact is, in the light steps; the
  page's stylesheet gives each light step its dark step and the
  drawing's black and white the page's ink and surface. One drawing
  serves both themes, and the plot renderer has no HTML path of its
  own.
- **A stat with no value reads `n/a`; a row with none is not drawn**
  (§4), the rule of a `[[ … ]]` value and of a table.
- **A stat's row is stored on the stat** (`row <name>`, SRD-46
  "Persistence"), so a session that stores its stats one at a time
  gives back the rows its workload declared.
- **Explicit rendering keeps the document** (§7, SRD-46): typing
  `nmbrs report all` on a report that routes to `html` writes the
  document with the page.
- **A text item is routed like any other item** (SRD-46). Before, a
  text went to the page whatever its `to` said, `none` included.
- **A report item is stored whether or not the workload has a
  table.** Storage had been inside the branch that renders the run's
  summary tables, so a report of text and plots alone was not stored
  and could not be rendered from its session.

## Open questions

- **Minor grid density of the PNG artifact.** Reported as too dense;
  no rule is drafted for it.
