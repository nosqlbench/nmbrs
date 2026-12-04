# nmbrs-adapter-logfile

The `logfile` adapter for [nmbrs](https://crates.io/crates/nmbrs). It follows a
log, one file or a rotated set of them, and delivers what named rules find in it
as captures, instruments and awaitable events. A workload uses it to wait for a
server to say it is ready, to wait for the log to show that things have settled,
to stop a phase when a fault is logged, or to run one step per logged event.

It is an observer. It writes nothing, starts no process, and does not parse a
log format as a whole: it finds the lines the workload asked for and leaves the
rest unread.

## Using it

This adapter is used through the `nmbrs` CLI, on an op: `adapter: logfile`.

```yaml
phases:
  await_ready:
    cycles: 1
    ops:
      ready:
        adapter: logfile
        log: server
        file: '/var/log/server/system\.log(\.(\d+))?'
        order: descending
        rules:
          started: { contains: "Startup complete" }
          flushed: { pattern: "Flushed <rows:u64> rows in <ms:f64>ms" }
        await: started
        timeout: 5m

  settle:
    cycles: 1
    poll:
      until: "(flushes >= 20) & (last_ms < 50.0)"
      interval_ms: 1000
    ops:
      look:
        adapter: logfile
        log: server
        observe: [flushed]
        capture:
          flushes: "/flushed_count"
          last_ms: "/flushed_ms"
```

Runnable examples, which write their own log and need no server, are under
`crates/nmbrs/examples/workloads/logfile/`:

```bash
nmbrs run workload=crates/nmbrs/examples/workloads/logfile/gate_and_settle.yaml
nmbrs run workload=crates/nmbrs/examples/workloads/logfile/guard.yaml
nmbrs run workload=crates/nmbrs/examples/workloads/logfile/paced_by_events.yaml
```

Four more read fixed logs kept beside them, and show what a self-written log
cannot: `rotated_set.yaml`, `timestamps.yaml`, `per_node.yaml` and
`resume.yaml`.

## The tail

A followed log is a **tail**, named by `log:`. One op defines it with `file:`;
any other op names it with `log:` alone and may add rules. Every op that names
a tail shares one reader thread and one pass over the bytes.

`file:` is a directory followed by a pattern for the file name. The files the
pattern matches are read as one stream. Their order comes from the pattern's
decimal-digit groups, compared as numbers: `order: ascending` (the default)
reads the lowest first, `order: descending` the highest, and a file in which a
digit group took no part, such as the unnumbered live file, is read last.

`file:` can also be written as a mapping, which gives the directory and the
name pattern separately:

```yaml
file: { dir: "{logdir}", name: 'app-(\d\{8\})-(\d+)\.log' }
```

Every text in an op is a template, here and in `rules:`: `{name}` is a bind
point. A brace that belongs to a pattern, such as a quantifier, is written
`\{` and `\}`. A brace group that is neither a name nor an expression is
refused when the workload loads, so an unescaped `\d{8}` is an error and is
never rewritten.

`{workload_dir}` in `dir:` is the directory the workload file is in.

| Field | Default | Meaning |
| --- | --- | --- |
| `order` | `ascending` | which end of the digit groups is read first |
| `timestamp` | `auto` | `auto`, `required`, `none`, or a `strftime`-style format |
| `timezone` | `local` | zone for stamps that carry none: `local`, `UTC`, or an offset |
| `start` | `end` | `end`, `beginning`, `newest`, `session`, `checkpoint` |
| `checkpoint_missing` | `error` | what `start: checkpoint` does with no usable record |
| `watch` | `auto` | `auto` uses inotify or kqueue where present; `poll` polls |
| `on_truncate` | `error` | `error`, or `restart` to read the file again |
| `appear_timeout` | `30s` | how long to wait for a log that is not there yet |
| `max_line` | `64KiB` | a longer line is cut here, matched as cut, and counted |
| `backlog` | `1024` | unconsumed matches kept per awaited rule |

Durations carry a unit (`250ms`, `10s`, `5m`).

When the line timestamps are recognised, the tail checks them against the file
order and refuses a set whose files are out of order.

## Rules

| Form | Matches | Fields |
| --- | --- | --- |
| `contains: "text"` | a line holding the text | none |
| `pattern: "Flushed <rows:u64> rows in <ms:f64>ms"` | literal text with typed fields | `u64`, `i64`, `f64`, `bool`, `str`; `<_>` skips |
| `regex: '…(?P<n>\d+)…'` with `fields: { n: u64 }` | a regular expression | its named groups |

`record: { ms: histogram }` on a rule records a field of every match as an
instrument named `logfile_<rule>_<field>` (`histogram`, `gauge` or `counter`).

Every rule's required literal goes into one multi-pattern search that runs over
each chunk of the log, not over its lines. A line no literal occurs in is never
split out, validated or allocated for. A regex that offers no literal runs on
every line; that is allowed, and the tail warns about it when it starts.

## Ops

- `observe: [rule, …]` or `observe: all` returns at once with, for each rule,
  `<rule>_count`, and from its latest match `<rule>_at` (the line's own time),
  `<rule>_seen_at` (when it was read) and `<rule>_<field>`.
- `await: <rule>` with a required `timeout:` completes when the rule has a
  match the op has not consumed, and returns that match with `<rule>_seq`. Each
  cycle consumes one match, in order, so `cycles: N` handles N events.

## Instruments

`logfile_matches_total{rule, file}`, `logfile_lines_total{file}`,
`logfile_bytes_total{file}`, `logfile_lag_bytes`, `logfile_lag_ns` and others,
all labelled `log=<name>`. They belong to the tail, so any phase can read them,
for example in a `stop_when:`:

```yaml
stop_when:
  - when: "metric('logfile_matches_total, rule=fault', 'count') > 0.0"
```

## Reference

The design, every field and every error name are in
[SRD-117](https://github.com/nosqlbench/nmbrs/blob/main/docs/SRD/117_logfile_adapter.md).
