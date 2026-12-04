# 117: Logfile Adapter

**Status:** IMPLEMENTED 2026-12-03, except `records: timestamp`
(§5.3), which is reserved. The kqueue change source is type-checked
for macOS and has not been run there. §12 lists where the build
settled something the draft left open or had wrong.

**Owner:** `nmbrs-adapter-logfile` (layer L5, always linked). Small
additions to `nmbrs-runtime` (§9.1, §9.6). No change to
`nmbrs-workload`.

The logfile adapter turns a log, one file or a rotated set of them,
into signals a workload
can act on. A test that starts a server, loads it and waits for it to
settle often has no better evidence of what the server is doing than
the lines it writes. This adapter follows such a file, recognises the
lines the workload names, and delivers what it finds through the three
surfaces nmbrs already has: captures, metrics and op completion. It
adds no fourth.

---

## Contract

The adapter exports nothing. It implements `DriverAdapter` and
`OpDispenser` ([SRD-30](30_adapter_interface.md)) and registers a
shared driver resource ([SRD-35](35_driver_resources.md)), the
**tail**: one reader per followed log.

A workload sees:

- op fields `log:`, `file:`, `order:`, `timestamp:`, `start:`,
  `rules:`, `observe:`, `await:` and the tuning fields of §3.7;
- a result body per op, flat, whose members are captured with the
  ordinary `capture:` map ([SRD-34](34_capture_points.md),
  [SRD-70](70_capture_paths.md));
- the instruments of §6.

Allowed dependency edges: `nmbrs-runtime`, `nmbrs-workload`,
`nmbrs-metrics`, and the external crates `memchr`, `aho-corasick`,
`regex` and `regex-syntax` (rules and the file-name pattern),
`arc-swap` and `tokio` (publishing and waiting without a lock), and
`libc` (the change notification of §9.5, and `mktime` for stamps
with no zone).

## Axioms

- **LF1. The log is read once.** Every op, in every phase, that
  names the same tail shares one reader, one position and one pass
  over the bytes. Adding an op or a phase adds no read.
- **LF2. A line that matches nothing costs a scan and nothing else.**
  No allocation, no UTF-8 validation, no regex execution and no line
  split is spent on bytes no rule's literal occurs in (§5).
- **LF3. Reading never runs on an async worker.** The reader is a
  dedicated OS thread ([SRD-02](02_concurrency_model.md) "No Blocking
  Primitives in Async Contexts"). Ops only read state the reader has
  published, or wait on a notification.
- **LF4. Polydat holds the state.** What a rule found reaches a
  predicate, a binding or another op only as a capture written to a
  wire or as an instrument read through the metric nodes. There is no
  adapter-side variable store and no new predicate vocabulary
  ([SRD-83](83_stop_conditions.md) "The predicate vocabulary IS the
  instrument namespace").
- **LF5. Nothing is dropped quietly.** A line too long to hold, a
  field that fails to parse, a file that was truncated and an event
  queue that overflowed are each counted in a named instrument, and
  each is an error unless the workload says otherwise.
- **LF6. Rules are fixed when the tail starts.** A rule is a constant
  of the workload: it may read params, and may not vary by cycle. Every
  rule sees every line from the tail's starting position. An op that
  would give a running tail a new rule, or await a rule it keeps no
  matches of, is refused.
- **LF7. A file set is one stream, in a proven order.** The files a
  pattern matches are read end to end in the order their names give,
  and that order is checked against the lines' own timestamps wherever
  it can be. Files found out of order are an error, never a reading.

---

## 1. What it is for

| Need | How it is written |
|---|---|
| Wait until the server logs that it is ready | a phase with one `await:` op (§4.2) |
| Wait until a count is reached, or a value settles | `observe:` under a phase `poll:` ([SRD-75](75_phase_poll.md)) |
| Run one step per logged event | `await:` with `cycles: N`: one cycle per match, in order |
| Stop the run when the log shows a fault | a rule, and `stop_when:` over its match counter |
| Report how long the server said each flush took | a rule field recorded as a histogram (§6) |
| Skip a phase unless the log shows a condition | `observe:` then `if:` on later ops |

It is an observer. It writes nothing to the file, starts no process,
and does not parse a log format as a whole: it finds the lines the
workload asked for and leaves the rest unread.

## 2. Example

```yaml
params:
  logdir: "/var/log/server"

phases:
  await_ready:
    cycles: 1
    ops:
      ready:
        adapter: logfile
        log: server
        file: '{logdir}/system\.log(\.(\d+))?'
        order: descending
        start: session
        rules:
          started:   { contains: "Startup complete" }
          flushed:   { pattern: "Flushed <rows:u64> rows in <ms:f64>ms" }
          compacted:
            regex: 'Compacted (?P<inputs>\d+) sstables .* (?P<bytes>\d+) bytes'
            fields: { inputs: u64, bytes: u64 }
          fault:     { contains: " ERROR " }
        await: started
        timeout: 5m

  load:
    cycles: 1M
    stop_when:
      - when: "metric('logfile_matches_total, rule=fault', 'count') > 0.0"
    ops:
      write: { adapter: stdout, stmt: "..." }

  settle:
    cycles: 1
    poll:
      until: "(flushes >= 20) & (last_flush_ms < 50.0)"
      interval_ms: 1000
      timeout_ms: 600000
    ops:
      look:
        adapter: logfile
        log: server
        observe: [flushed]
        capture:
          flushes:       "/flushed_count"
          last_flush_ms: "/flushed_ms"
```

The pattern takes `system.log` and its rotated copies `system.log.1`,
`system.log.2`, and so on. `order: descending` reads the highest
number first, since that is the oldest, and the unnumbered live file
last. `start: session` skips everything stamped before this session
began.

`await_ready` finishes when the line appears. `load` stops if the
server logs an error while it runs. `settle` finishes when twenty
flushes have been logged and the latest took under 50 ms. The log is
read once across all three.

## 3. The tail

### 3.1 Identity

A tail is named by `log:`. The first op that names it in workload
order **defines** it with `file:`, and optionally `order:`,
`timestamp:`, `start:`, `rules:` and the fields of §3.7. Any other op
may name it with `log:` alone, or add rules of its own. Two ops that
give one tail different defining fields, or two definitions of one
rule name that differ, are a load error naming both ops.

`log:` may be omitted when `file:` is given; the tail is then named by
the `file:` text.

The tail's rule set is the union of the rules of every op that names
it, in every phase the scenario reaches. The adapter collects them
before the run starts (§9.1), so LF6 holds without the workload
repeating its rules in each op.

### 3.2 The file pattern and the reading order

`file:` is a directory path followed by a **pattern for the file
name**. The directory part is literal text (it may hold bind points).
The last path component is a regular expression, in the `regex`
crate's syntax, that must match a whole file name. A name with no
special characters is a pattern for exactly one file, with the usual
caveat that `.` matches any character and is written `\.` to mean a
dot.

`file:` has a second form, a mapping:

```yaml
file: { dir: "{logdir}", name: 'app-(\d\{8\})-(\d+)\.log' }
```

`{workload_dir}` in `dir:` is the directory the workload file is in
([SRD-21](21_parameters.md)), for a log kept beside the workload.

The mapping form gives the directory and the name pattern separately.
It changes nothing about braces. Every text in an op is a template
([SRD-21](21_parameters.md) §"Braces in op text"), in `file:` in
either form and in `rules:`: `{name}` is a bind point, and a brace
that belongs to a pattern is written `\{` and `\}`, so a quantifier
is `\d\{8\}`. A brace group that is neither a name nor an expression
is refused when the workload loads; an unescaped `\d{8}` is an error,
never a rewrite.

The files the pattern matches are the tail's **file set**. They are
one log, cut into pieces by rotation, and they are read as one stream.

**The order comes from the pattern's decimal-digit groups.** Every
capture group whose own expression can match only decimal digits
(`(\d+)`, `(\d{8})`, `([0-9]+)`; in a workload the second is written
`(\d\{8\})`) is an ordering key. Each file's keys
are read as integers and compared left to right. Other groups are
grouping syntax and play no part.

| `order:` | First file read |
|---|---|
| `ascending` (default) | the lowest keys: right for names stamped with a date or a sequence, where the oldest has the lowest number |
| `descending` | the highest keys: right for numbered rotation, where `.1` is the newest rotated copy |

A file in which a digit group did not take part (the unnumbered
`system.log` beside `system.log.1`) sorts **last** under either
order. It is the live file.

Refused when the tail opens: a pattern that matches several files and
has no digit group; two files whose keys are equal; a pattern that is
not a valid expression. A pattern that matches no file is §3.5's
missing-file case.

Only the last file in the order is followed for growth. The others
are read to their end once.

### 3.3 Line timestamps

The tail works out how the log stamps its lines, for three uses: the
order check (§3.4), the time-based starting points (§3.5) and the
time a match carries (§4).

| `timestamp:` | Meaning |
|---|---|
| `auto` (default) | infer the format; go on without one if none is recognised |
| `required` | infer the format; a tail whose format is not recognised is an error |
| `none` | the log has no timestamps; nothing is inferred or checked |
| a format string | `strftime`-style, for a format the catalogue lacks; implies `required` |

**Inference.** The tail reads up to the first 32 lines of the first
non-empty file and tries a fixed catalogue of formats against the
first 64 bytes of each line. The format taken is the first in
catalogue order that at least three quarters of those lines carry at
one position. The same format must then parse the last line of each
file in the set, or the format is not recognised. The catalogue:

| Format | Example |
|---|---|
| ISO 8601 / RFC 3339, `T` or space, fraction after `.` or `,`, optional zone | `2026-12-03 14:07:55,123` |
| The same, inside brackets | `[2026-12-03T14:07:55.123Z]` |
| Common log format | `03/Dec/2026:14:07:55 +0000` |
| Epoch seconds or milliseconds as the line's first token | `1796306875.123` |

A stamp with no zone is read in `timezone:` (default: the host's
zone). Formats without a year are not in the catalogue, since the
year would be a guess; such a log states a format or `none`.

Timestamps are parsed at file boundaries, at the last line of each
chunk, and on matching lines. They are never parsed on a line no
rule's literal occurs in, so LF2 stands.

### 3.4 The order check

When the tail opens, and again whenever a file joins the set, the
tail reads the first and last timestamp of each file and checks them
against the reading order: no file may start before the file read
before it ends.

- **The check fails.** The tail does not open. The error
  `logfile_order` names the two files, their bounding timestamps and
  the `order:` in force. Reading on would put history in the wrong
  order under every count, every `await:` and every latest value.
- **The check cannot run** because no format was recognised, or a
  file is empty. The tail opens on the order the names give, logs a
  warning saying so, and sets `logfile_order_unverified` to 1.
  `timestamp: required` turns this into an error.

While reading, a matching line stamped earlier than the match before
it adds to `logfile_time_regressions_total`. It is counted and not
refused, since writers with several threads stamp slightly out of
order as a matter of course.

### 3.5 Where reading starts

| `start:` | First byte read |
|---|---|
| `end` (default) | the end of the live file when the tail opens: only lines written afterwards |
| `beginning` | byte 0 of the first file in the order: the whole set |
| `newest` | byte 0 of the last file in the order, ignoring rotated copies |
| `session` | the first line stamped at or after this session's start |
| `checkpoint` | just past the last line a previous tail of this log read (§3.6) |

`session` needs a recognised timestamp format and is a load error
without one. The position is found without scanning: by the files'
first timestamps, then by bisecting one file on byte offsets, each
probe reading forward to the next line start.

A pattern that matches no file when the tail opens is waited for, up
to `appear_timeout:` (default `30s`), then is the error
`logfile_missing`. `end` on a file that appears later means byte 0,
since everything in it is new.

`dryrun=` opens no file. The pattern and the rules are compiled and
checked, and the ops return an empty observation.

### 3.6 The last-seen checkpoint

Every tail records where it has read to, so a later one can go on
from there.

**What is recorded.** The position is the file's identity (device and
inode), its name when read, the byte offset just past the last
complete line, that line's timestamp when a format is known, and a
64-bit hash of the 256 bytes before the offset. Identity finds the file
after rotation has renamed it. The hash catches a file that was
rewritten or replaced by another at the same identity, so a stale
position is detected and not trusted.

**Where.** In two places, each for its own use:

- the session's `checkpoint.jsonl`
  ([SRD-44a](44a_checkpoint_jsonl.md)), so a **resumed** session
  continues from its own position;
- a state file per tail under the sessions root,
  `<sessions-root>/.logfile/<tail-key>.json`, so a **new** session can
  continue from the last one. The key is a digest of the tail's name,
  directory and pattern.

Both are written at most once per `checkpoint_interval` (default
`5s`) and when the tail closes. The state file is replaced by rename,
so a reader never sees half of one. Two sessions following one log at
once each write it, and the later write stands; a resumed session
reads its own checkpoint log first, so it is not misled by another's.

**Using it.** `start: checkpoint` finds the recorded file by identity
within the file set, confirms the hash, and reads from the offset,
going on through the later files in order. When there is no record,
the file is gone, or the hash differs:

| `checkpoint_missing:` | Then |
|---|---|
| `error` (default) | the tail does not open: `logfile_checkpoint_missing`, saying which of the three it was |
| `beginning`, `newest`, `session`, `end` | start there instead, and log that it did |

Rule counts are per tail opening and begin at zero under every
`start:`, including this one.

### 3.7 Tuning fields

Given on the defining op.

| Field | Default | Meaning |
|---|---|---|
| `watch` | `auto` | how the reader learns the log may have changed (§3.8): `auto` or `poll` |
| `idle_interval` | `250ms` | polling: longest wait between checks of an unchanged log |
| `busy_interval` | `10ms` | polling: wait between checks while the live file is growing |
| `guard_interval` | `1s` | notification: longest wait between checks when no change is reported |
| `chunk` | `256KiB` | read buffer size |
| `max_line` | `64KiB` | a longer line is cut at this length, matched as cut, and counted |
| `appear_timeout` | `30s` | how long to wait for a pattern that matches nothing |
| `on_truncate` | `error` | `error`, or `restart` to read the file again from byte 0 |
| `timezone` | `local` | zone for stamps that carry none: `local` (the host's, with its daylight-saving rules), `UTC`, or an offset such as `+05:30` |
| `checkpoint_interval` | `5s` | longest time between position records |
| `checkpoint_missing` | `error` | §3.6 |
| `backlog` | `1024` | matches kept per awaited rule for ops that have not consumed them (§4.2) |
| `records` | `line` | reserved, §5.3 |

A duration is written with its unit. A bare number is refused, since
elsewhere in nmbrs a bare number in a time field means seconds and
these values are mostly sub-second.

### 3.8 Following the log

The reader works in rounds. Each round it **checks** the log, reads
whatever the check found, and then **waits** for a reason to check
again.

**The check** is the same every round and is the only thing the
reader believes: one `fstat` of the live file, and a listing of the
directory when one is due, to see whether the file set has changed.

**The wait** ends on a hint that the log may have changed, or on a
time limit, whichever comes first. Where the hint comes from is the
one part that differs by platform (§9.5):

| `watch:` | The wait ends when |
|---|---|
| `auto` (default) | the kernel reports a change to the live file or its directory (inotify on Linux, kqueue on macOS), or `guard_interval` passes. Where no notification is available it is `poll` |
| `poll` | the polling interval passes: `busy_interval` after a check that found new bytes, doubling up to `idle_interval` while nothing changes |

Notification is an optimisation of the wait and nothing more. It
shortens the delay between a write and the check, and removes the
idle checks. It never tells the reader what changed, the reader never
acts on it without checking, and every statement this document makes
about what is read, in what order, holds identically under either
value. A notification that never arrives costs delay, bounded by
`guard_interval`, and never a missed line.

Notification is not delivered on some network and container-mounted
filesystems. The tail guards against that itself: a guard check that
finds a change no notification announced adds to
`logfile_missed_notifications_total`, and after three in a row the
tail goes over to polling for the rest of its life and logs that it
did. `logfile_watch` reports which mechanism is in force.

Files are known by identity, not by name, so a rename is not a new
file.

- **Growth.** Bytes from the kept offset to the new length are read
  and scanned.
- **Rotation.** The set has a file it did not have. The reader
  finishes the file it was following to its end, places the new file
  by its keys, runs the order check on it (§3.4), and follows the
  file that is now last. A new file that sorts **before** the reader's
  position, and is not one it has already read under another name, is
  the error `logfile_order`: it holds lines that should have been
  read earlier.
- **Removal.** A file already read to its end may disappear. The file
  being read disappearing is finished from the open handle, then
  treated as rotation.
- **Truncation.** A file's length is below the kept offset. Handled
  by `on_truncate`, and counted.

A final line with no newline is held until its newline arrives. When
the tail closes, a held partial line is matched as it stands and
counted in `logfile_partial_lines_total`.

### 3.9 Lifetime

A tail lives in the session's resource pool, as an extension of it
(§9.1). It starts when the session starts, before the first phase,
and stops when the session ends (§11, D1). A tail that started at its
first use would miss every line written during earlier phases, and
"did the server log an error while the load ran" is the question most
tests ask.

One kind of tail cannot start then: one whose `log:` or `file:` reads
a name only a phase binds, such as an iteration variable
(`log: "node_{node}"`). It is not known until its phase maps its ops,
and starts at its first use. Its rules are those of the ops mapped by
then, which in practice is every op of that phase.

## 4. Ops

An op names exactly one of `observe:` and `await:`. An op that only
defines the tail and its rules, with neither, is a load error: it
would do nothing each cycle.

### 4.1 `observe:` — what the rules have found so far

`observe: [rule, …]`, or `observe: all`. The op returns at once with a
flat result body. For a rule `flushed` with fields `rows` and `ms`:

| Member | Type | Value |
|---|---|---|
| `flushed_count` | u64 | matches since the tail opened |
| `flushed_at` | u64 | the latest matching line's own timestamp, in nanoseconds since the epoch; absent before the first match and when no timestamp format is known |
| `flushed_seen_at` | u64 | wall-clock nanoseconds when the reader read that line; absent before the first match |
| `flushed_rows`, `flushed_ms` | per field | the latest match's fields; absent before the first |
| `flushed_line` | str | the latest matching line, only when the rule sets `keep_line: true` |
| `lines`, `bytes` | u64 | lines and bytes the tail has read |

A member that is absent captures as `None`, which a predicate reads as
not-true ([SRD-74](74_none_propagation.md)), so `until: "flushed_ms <
50.0"` waits for a first match without saying so.

Each member is consistent on its own. `flushed_count` and the
`flushed_*` fields are published together after each chunk, so the
fields always belong to a match the count includes. Members of
different rules may differ by one chunk.

`observe:` is the op to put under a phase `poll:`, to follow with
`if:` on later ops, or to feed an op-level `metrics:` gauge.

### 4.2 `await:` — complete when a rule matches

`await: <rule>`. The op completes when the rule has a match the op
has not yet consumed, and returns that match:

| Member | Value |
|---|---|
| `<rule>_seq` | the match's ordinal for this rule, from 1 |
| `<rule>_at` | the line's own timestamp, in nanoseconds since the epoch; absent when no format is known |
| `<rule>_seen_at` | wall-clock nanoseconds when the reader read it |
| `<rule>_<field>` | the match's fields |
| `<rule>_line` | the line, when `keep_line: true` |

Each completion consumes one match, in stream order. The matches are
consumed per op template, shared by its fibers, so `cycles: 100` with
any concurrency handles one hundred distinct matches and no match
twice. This is how a log drives a phase one event at a time.

| Field | Default | Meaning |
|---|---|---|
| `from` | `phase` | which matches count: `phase` is those read after this phase started; `open` is all since the tail opened |
| `timeout` | none (required) | how long one cycle waits; expiry is the op error `logfile_await_timeout`, routed by `errors:` like any other |

`timeout:` is required. An `await:` with no limit would hang a run
whose server never logs the line, and the right limit is the
workload's to state.

Matches of an awaited rule are kept in a ring of `backlog` entries.
A match that arrives when the ring is full overwrites the oldest. An
op whose next match has been overwritten fails with
`logfile_backlog_overrun` rather than skipping it unseen, the lost
matches are added to `logfile_backlog_dropped_total`, and the op goes
on from the oldest match still held. Rules no op awaits keep no ring.

The wait is an async wait on a notification from the reader thread.
No fiber polls and no worker blocks.

## 5. Rules

```yaml
rules:
  <name>:
    contains: "<literal>"        # one of contains / pattern / regex
    pattern:  "<literal and <field:type> text>"
    regex:    '<regular expression>'
    fields:   { <group>: <type> }   # regex only
    record:   { <field>: histogram | gauge | counter }
    keep_line: false
```

A rule name is an identifier. It becomes a prefix of result members
and a label value, so two rules of one tail cannot share a name, and a
name ending in `_count`, `_at`, `_seen_at`, `_seq` or `_line` is
refused.

### 5.1 The three forms

**`contains:`** matches a line holding the literal. It has no fields.
It is the cheapest form and the right one for "this happened".

**`pattern:`** is literal text with typed fields in angle brackets:
`Flushed <rows:u64> rows in <ms:f64>ms`. Braces are not used, because
`{name}` in an op field is a bind point ([SRD-21](21_parameters.md))
and a pattern may hold one, resolved when the workload loads.

| Field | Reads |
|---|---|
| `<name:u64>` `<name:i64>` | decimal digits, with a sign for `i64` |
| `<name:f64>` | a decimal number, optional fraction and exponent |
| `<name:bool>` | `true` or `false` |
| `<name:str>` | the shortest run of bytes up to the literal that follows, or to end of line |
| `<_>` | as `str`, kept nowhere |

A literal `<` is written `\<`. Two fields with no literal between
them are refused, since nothing says where the first ends. A pattern
matches anywhere in the line unless it begins with `^` or ends with
`$`. It compiles to its literals and a field parser per gap. No regex
engine runs for it.

**`regex:`** is a regular expression in the `regex` crate's syntax,
matched against bytes. Named groups are the fields, and `fields:`
gives each a type (`str` when unlisted). It is for lines the pattern
form cannot describe.

Numbers are parsed from the line's bytes with no intermediate string.
A field that does not parse as its type (an overflowing `u64`, text in
a `str` field that is not UTF-8) makes that line a non-match for that
rule and adds to `logfile_field_errors_total{rule, field}`.

### 5.2 How a chunk is scanned

This is what LF2 rests on.

1. **Literals.** When the tail opens, each rule yields the literals a
   matching line must hold: the `contains:` text, a pattern's longest
   literal run, and the literals the regex compiler proves are
   required. All of them go into one multi-pattern searcher
   (`aho-corasick`, which uses a vectorised prefilter for small
   literal sets).
2. **One pass per chunk.** The searcher runs over the whole chunk, not
   line by line. Bytes between hits are never visited again.
3. **Lines only around hits.** For each hit, the enclosing line is
   found with a backward and a forward `memchr` for the newline. Only
   then does the hit's rule run its field parser or regex, on that
   line alone. Other rules whose literals also occur in the line are
   tried on it too.
4. **Line count.** The newline count of the chunk comes from one
   vectorised count, for the `lines` member.
5. **Rules with no required literal.** A regex such as `^\d+ \w+$`
   offers no literal. Such a rule forces a line split and a regex
   execution on every line. It is allowed, and it is named in a
   warning when the tail starts, so the cost is a choice the author
   can see.

A match does the work its rule asked for and no more: a counter
increment always; a field parse when the rule has fields; an
instrument record per `record:` entry; a ring entry only when some op
awaits the rule; a copy of the line only with `keep_line`. The latest
match of each rule is published once per chunk, not once per match,
so a rule that matches every line allocates nothing per line but that line's field
values. A pattern may name at most 16 fields, which is what lets its
matching stay off the heap.

### 5.3 Records that span lines (reserved)

This version matches one line at a time. A stack trace after an error
line is so many unmatched lines.

`records:` on the tail is reserved for the next step. `records: line`
is the default and the only value accepted now. `records: timestamp`
will mean that a line which does not begin with the tail's timestamp
continues the record before it, so a rule matches within a whole
record and `keep_line` returns all of it, up to a `max_record` size.
It needs no work on the no-match path, since a record's extent only
has to be found around a hit. It is staged last (§10) and changes no
workload written before it.

### 5.4 What is not in this version

Compressed files, character encodings other than byte-transparent
ones such as UTF-8 and Latin-1, files on another host, and several
independent logs under one tail. A log per node is one tail per node,
written with a `for:` loop over the nodes.

## 6. Instruments

Published by the tail's own component, which sits under the
session's and is labelled `adapter=logfile` and `log=<name>`. They
are captured on every reporting interval whether or not a phase that
uses the tail is running. Counters are cumulative from the tail's
opening. Those marked `file` are also
labelled with the file name the bytes came from, so a report can
split a rotated set by file.

| Instrument | Kind | Labels | Meaning |
|---|---|---|---|
| `logfile_matches_total` | counter | `rule`, `file` | matches of a rule |
| `logfile_lines_total` | counter | `file` | lines read |
| `logfile_bytes_total` | counter | `file` | bytes read |
| `logfile_lag_bytes` | gauge | | unread bytes in the file set at the last check |
| `logfile_lag_ns` | gauge | | the reader's clock minus the timestamp of the last line read, in nanoseconds; absent when no format is known |
| `logfile_files` | gauge | | files in the set |
| `logfile_rotations_total` | counter | | files that joined the set while reading |
| `logfile_order_unverified` | gauge | | 1 when the order rests on the names alone (§3.4) |
| `logfile_time_regressions_total` | counter | `rule` | matches stamped earlier than the match before |
| `logfile_field_errors_total` | counter | `rule`, `field` | fields that failed to parse |
| `logfile_oversize_lines_total` | counter | | lines cut at `max_line` |
| `logfile_partial_lines_total` | counter | | unterminated lines matched at close |
| `logfile_truncations_total` | counter | | truncations (§3.8) |
| `logfile_watch` | gauge | `kind` | 1 for the mechanism in force: `inotify`, `kqueue` or `poll` |
| `logfile_missed_notifications_total` | counter | | guard checks that found a change no notification announced |
| `logfile_backlog_dropped_total` | counter | `rule` | awaited matches dropped unconsumed |
| `logfile_await_wait_ns` | histogram | `rule` | time each `await:` cycle waited, in nanoseconds |

A rule's `record:` adds one instrument per entry, named
`logfile_<rule>_<field>` and recorded on **every** match by the reader
thread:

| `record:` kind | Requires | Records |
|---|---|---|
| `histogram` | numeric field | each value, rounded to a whole number; a negative value as 0 |
| `gauge` | numeric field | the latest value |
| `counter` | `u64` field | the sum of the values |

`record:` exists because an op sees only the latest match when it
runs. A distribution over all matches has to be taken where the
matches are, and an op-level `metrics:` gauge
([SRD-40b](40b_synthetic_metrics_from_polydat.md)) fed from
`observe:` would sample it at the op's cadence instead.

These are ordinary instruments: they reach `metrics.db`, reports
([SRD-46](46_reports.md)), the status line and the `metric(...)`
nodes with no further wiring. `default_status_metrics()` offers
`logfile_matches_total` and `logfile_lag_bytes`.

The workload lint warns when a predicate's `metric(…)` names a family
nothing registers, since such a family reads 0.0 with no error. The
adapter declares that it publishes every family under `logfile_`, so
reading one is not taken for a misspelling.

## 7. Governing other phases

Nothing in this section is new mechanism. It is the catalogue of how
the three surfaces are used.

- **Gate.** A phase holding one `await:` op, placed before the phases
  that depend on it. The scenario does not go on until it completes;
  its timeout fails the phase, and a failed phase stops the run.
- **Settle.** `observe:` under `poll: until:`, as in §2.
- **Guard.** `stop_when:` on any phase or scenario node, reading
  `metric('logfile_matches_total, rule=<r>', 'count')`. The metric
  nodes read the cadence pipeline's frames, so a guard reacts within
  one reporting interval of the line, not within the reader's
  interval. A guard that must react faster is a daemon phase holding
  an `await:` on the fault rule, whose completion is routed to a stop
  by its `errors:` policy.
- **Branch.** `observe:` with `capture:`, then `if:` on later ops of
  the phase.
- **Pace.** `await:` with `cycles: N` and further ops in the same
  stanza: each logged event runs the stanza once, with the event's
  fields available to those ops as captures.
- **Watch alongside.** A `daemon: true` phase
  ([SRD-82](82_uniform_execution_shells.md) Part 6) of `observe:` ops
  with op-level `metrics:`, for a derived gauge sampled through a
  foreground phase.

## 8. Errors

| Error name | Scope | When |
|---|---|---|
| `logfile_missing` | adapter | the pattern matched no file within `appear_timeout` |
| `logfile_unreadable` | adapter | open, list or read failed; the message carries the OS error |
| `logfile_pattern` | adapter | several files and no digit group, or two files with equal keys |
| `logfile_order` | adapter | the timestamp check found files out of order, or a file joined the set behind the reader (§3.4, §3.8) |
| `logfile_timestamp` | adapter | no format recognised under `timestamp: required`, a stated format, or a time-based `start:` |
| `logfile_checkpoint_missing` | adapter | `start: checkpoint` with no usable record and `checkpoint_missing: error` |
| `logfile_truncated` | adapter | truncation with `on_truncate: error` |
| `logfile_await_timeout` | op, not retryable | no match within `timeout:` |
| `logfile_backlog_overrun` | op, not retryable | an awaited match was dropped before this op could consume it |

Adapter-scoped errors fail every op on the tail from then on with the
same error, since the log is no longer being followed and an
`observe:` that kept answering with stale counts would be a lie.

Refused when the workload loads:

- an op with neither or both of `observe:` and `await:`;
- `await:` without `timeout:`;
- a `log:` no op defines, or defined twice differently;
- a rule named in `observe:` or `await:` that the tail does not have;
- a rule with none or more than one of `contains:`, `pattern:`,
  `regex:`; an empty literal; a regex that does not compile; a
  `fields:` or `record:` entry naming a field the rule lacks; a
  `record:` kind its field's type does not allow;
- a `file:` pattern that is not a valid expression; an `order:`,
  `timestamp:`, `start:` or `records:` value outside its table;
- a rule, pattern or tuning field that varies by cycle;
- an unknown field ([SRD-30](30_adapter_interface.md) AD1).

## 9. Mechanism

### 9.1 Collecting rules before the run

SRD-35's pre-map walk already visits every phase the scenario will
reach to count each shared resource's uses. `nmbrs-runtime` gains
three general things, and the adapter uses each:

- **`PreMapHook`.** An adapter that submits one is shown every op
  that resolves to it, in walk order, and is called once more when
  the walk ends. The logfile adapter reads each op with only the
  session's params in scope and declares it to the registry. An op
  that reads a name only a phase binds cannot be read yet and is
  passed over; `map_op` sees it later with that scope.
- **Pool extensions.** `ResourcePool::extension::<T>()` gives the
  session's one value of a type, closed at session shutdown off the
  async workers. The pool's ordinary entries are adapters, keyed by
  adapter params and closed when their last phase detaches. A tail is
  keyed by an op field and must outlive the phases that use it, so
  the session's `TailRegistry` is an extension.
- **`AdapterMetricFamilies`.** The families an adapter publishes on a
  component of its own, for the workload lint (§6).

When the walk ends the registry checks what it gathered (a tail no
op defines, a rule an op names that its tail lacks) and starts every
tail, unless the run is a dry one.

### 9.2 The reader thread

One thread per tail, named `logfile:<log>`.

```text
loop:
    changes.wait(limit)                 # §9.5; woken early on close
    fstat live file; list directory when due   # growth / rotation / truncation
    while bytes remain in the set, in order:
        read up to `chunk` into the buffer after any carried partial line
        scan (§5.2), updating counters and instruments as matches occur
        parse the timestamp of the chunk's last line (for logfile_lag)
        publish: per-rule latest match, lines, bytes; notify awaiters
        carry the trailing partial line to the buffer's start
    record the position when `checkpoint_interval` has passed
```

One buffer of `chunk + max_line` bytes is allocated when the tail
opens and reused for the tail's life.

### 9.3 What ops read

| State | Form | Written | Read |
|---|---|---|---|
| per-rule match count, lines, bytes | atomics | per match, per chunk | `observe:` |
| per-rule latest match | one swapped pointer per rule | once per chunk | `observe:` |
| per-rule event ring | bounded lock-free queue | per match of an awaited rule | `await:` |
| wake-up | one async notification per awaited rule | per chunk with new matches | `await:` |
| instruments | the metrics crate's own lock-free recording | per match | the cadence reporter |

No lock is taken on the reader's path or the op's path.

### 9.4 Cost model

For a chunk of `B` bytes with `h` literal hits and `m` matches:

- one read system call;
- one multi-pattern pass over `B` bytes and one newline count over `B`
  bytes, both vectorised;
- `2h` short newline searches and `h` rule executions on single lines;
- `m` counter increments and `m` timestamp parses when a format is
  known, plus per match only what its rule asked for;
- one timestamp parse for the chunk's last line.

Nothing scales with the number of lines, ops, fibers or phases. The
crate carries a benchmark over generated logs at three hit rates
(none, one line in a thousand, every line) reporting bytes per second
and allocations per megabyte, and the zero-hit case asserts no
allocation. Throughput numbers are the benchmark's to state, not this
document's.

### 9.5 The change source

The wait of §3.8 is behind one trait, so the reader loop is written
once and no platform's interface reaches it.

```rust
/// Why a wait ended.
enum Wake {
    /// The log may have changed. A hint, never a fact.
    Hint,
    /// The time limit passed with no hint.
    Elapsed,
    /// The tail is closing.
    Closed,
}

/// Where the reader's wait gets its reason to check again.
trait ChangeSource: Send {
    /// The mechanism's name, for `logfile_watch` and the log.
    fn kind(&self) -> &'static str;
    /// Watch this directory and this live file from now on, in place
    /// of whatever was watched before. Called when the tail opens and
    /// after each rotation.
    fn watch(&mut self, dir: &Path, live: &File) -> io::Result<()>;
    /// Wait until the log may have changed, the limit passes, or the
    /// tail closes.
    fn wait(&mut self, limit: Duration) -> Wake;
    /// What the previous check found, so a source that paces itself
    /// can choose its next limit.
    fn observed(&mut self, new_bytes: bool);
}
```

Three implementations:

| Source | `wait` | Built on |
|---|---|---|
| `PollSource` | sleeps for the polling interval, which `observed` shortens to `busy_interval` after new bytes and doubles toward `idle_interval` otherwise | every platform |
| `InotifySource` | blocks on the inotify descriptor for modify, create, move and delete events on the directory and the live file | Linux |
| `KqueueSource` | blocks on a kqueue with vnode filters for write, extend, rename and delete on the same two | macOS |

The contract every source keeps, and the reason they are
interchangeable:

- `wait` returns no later than `limit`. The reader passes
  `guard_interval` to a notifying source, so a source that never
  hints still yields a check on time.
- `Hint` promises nothing. A source may hint when nothing changed.
  The reader checks either way.
- `wait` returns `Closed` promptly when the tail closes, through a
  wake-up descriptor the source owns.
- A source reads and discards the kernel's event payload. Which file
  an event named is not passed on, because the reader does not use
  it: the check establishes what changed.

**Selection.** `watch: auto` constructs the platform's notifying
source and calls `watch`. If either fails (no support on this
platform, no descriptors left, a filesystem that refuses the watch),
the tail uses `PollSource` and logs the reason once. `watch: poll`
constructs `PollSource` directly. The demotion of §3.8 swaps the
source for `PollSource` in place. The notifying sources are compiled
only for their platform and call the kernel through `libc`, with no
further dependency.

**Tests.** The reader's tests run against a scripted source that
returns a chosen sequence of wakes, including one that never hints
and one that hints constantly, and assert the same lines are read in
the same order under each. Each real source has a test on its own
platform that a write, a rename and a create each end a wait.

### 9.6 Recording the position

The session checkpoint log gains one event kind, an adapter position
record: the tail's key and the position of §3.6, tagged with the
execution like every other event. `nmbrs checkpoint show` prints it
as it prints the rest. The runtime offers a shared resource a handle
for writing such records and for reading back the latest one with its
key on resume. This is the second change to `nmbrs-runtime`. The
state file under the sessions root is the adapter's own.

## 10. Tests and staging

**Stage 1 — one file, `observe:`.** The reader, `contains:` and
`pattern:` rules, the result body, the counters, growth and
partial-line handling, `start: end | beginning`, `dryrun`. Tests
write a file from the test and assert on captured values; none needs
a server.

**Stage 2 — `await:`.** Rings, notification, `from:`, timeout,
backlog overrun. A concurrency test runs many fibers on one `await:`
op and asserts each match is consumed exactly once.

**Stage 3 — file sets.** The name pattern, digit-group keys and
`order:`, rotation by rename and by new name while reading,
`start: newest`. Tests cover both naming conventions, a file joining
behind the reader, equal keys, and a rename of a file already read
(no line is read twice).

**Stage 4 — timestamps.** The format catalogue and inference, the
order check and its two outcomes, `_at` and `logfile_lag`,
`start: session` with its bisection. Each catalogue format has a
generated log; the order check has a set that overlaps and one that
runs backwards.

**Stage 5 — checkpoint.** The position record in both places,
`start: checkpoint` across rotation, each `checkpoint_missing:`
outcome, a rewritten file caught by the hash, and resume of a
session.

**Stage 6 — `regex:` and `record:`.** The literal extraction from
regexes, the no-literal tier and its warning, per-match instruments.

**Stage 7 — the pre-map hook (§9.1).**

**Stage 8 — notifying change sources:** `InotifySource` and
`KqueueSource`, `watch: auto`, the guard check and the demotion.

All eight are built. **Not built:** `records: timestamp` (§5.3).

Where the tests are: the adapter crate's unit tests (patterns, rules,
the scan, timestamps, file sets, change sources, the registry); its
`tests/following.rs`, `tests/rotation.rs` and `tests/resume.rs`,
which drive a real tail over files the test writes; its
`tests/scan_cost.rs`, which counts allocations and prints
throughput; and `crates/nmbrs/tests/logfile_adapter.rs`, through the
binary.

Bundled examples run with no arguments
(`crates/nmbrs/examples/workloads/logfile/`). Three write their own
log with the stdout adapter's `filename=` and follow it: gate and
settle, guard, and pace. Four read the fixed logs in `fixtures/`,
since a workload cannot rotate a file or stamp a line: a rotated set
in order and a mis-ordered one refused, line timestamps with a regex
rule and a branch, a tail per node, and resuming from a checkpoint.

## 11. Decisions

Mine, open to being overruled:

**D1. A tail opens at session start**, not at first use (§3.9).

**D2. Rules live on ops**, gathered by the pre-map walk, with no
top-level workload block. An adapter is a field mapper and a driver,
not a workload-schema participant (SRD-30), and a top-level `logs:`
block would make the workload model know one adapter.

**D3. No adapter-side fail-on-match.** A fault line stops a run
through `stop_when:` or a daemon `await:` (§7), which already carry
the policy for what a stop means.

**D4. `await:` requires a timeout.**

Decided with the project owner, 2026-12-03:

**D5. The file is a pattern, and its decimal-digit groups give the
reading order.** The direction is declared (`order:`), ascending by
default, and guarded by checks: the timestamp format is inferred and
the files' bounding timestamps are checked against the order (§3.2 to
§3.4). A failed check is an error. A check that cannot run is a
warning, and `timestamp: required` makes it an error.

**D6. A file set is one ordered stream per tail.** Only the last file
is followed. Instruments carry a `file` label. Independent logs are
separate tails.

**D7. A match carries both times:** the line's own (`_at`) and the
reader's (`_seen_at`).

**D8. Starting points are `end`, `beginning`, `newest`, `session` and
`checkpoint`.** The checkpoint is kept in the session's checkpoint
log and in a state file across sessions (§3.6).

**D9. Records that span lines are deferred, with `records:`
reserved** (§5.3).

**D10. Polling is the baseline, and kernel notification optimises
the wait where it is present:** inotify on Linux, kqueue on macOS,
behind one `ChangeSource` trait (§3.8, §9.5). Notification is a hint
to check sooner. It changes nothing about what is read, it is guarded
by a timed check, and a tail whose notifications prove unreliable
goes over to polling on its own.

Still open:

- **O1. Formats without a year** (the classic syslog stamp). Left out
  of the catalogue because the year would be a guess. Taking the year
  from the file's modification time is the usual answer and is wrong
  across a new year.
- **O2. Named non-digit groups as partitions.** A group such as
  `(?P<node>\w+)` could split one pattern into an ordered stream per
  node. Declined for now in favour of one tail per node (D6).
- **O3. Remote files.** Out of scope. A log on another host is
  followed by running nmbrs there, or by a future adapter.

## 12. What the build settled

- **Braces in patterns.** As first built, the core read every brace
  group in a text op field as a bind point, so a brace quantifier in
  a name pattern written as text was silently rewritten (`\d{8}`
  became `\d8`), and `file:` gained its mapping form to carry such a
  pattern. The core has since been given one rule for braces
  ([SRD-21](21_parameters.md) §"Braces in op text"): `\{` and `\}`
  are literal in every op text, nested ones included, and a group
  that is neither a name nor an expression is refused. Patterns are
  written with escaped braces in both forms of `file:` and in
  `rules:`; the mapping form stays as a way to give the directory and
  the name separately.
- **Always linked, not a feature.** The adapter is small and has no
  system dependency, like `stdout` and `http`.
- **A tail stops at session end**, not when its last phase finishes.
  An idle reader costs a check a second, and a tail that outlived its
  last op harms nothing.
- **Iteration-scoped tails start at first use** (§3.9).
- **`nmbrs describe` does not show rule tiers.** The warning when the
  tail starts names the rules that run on every line.
- **Backlog overrun is detected by the consumer** (§4.2), which keeps
  the reader's path free of any knowledge of who is consuming.
- **Instrument names carry their unit:** `logfile_lag_ns`,
  `logfile_await_wait_ns`.
- **A nested op field counts as a reference to a param.** The
  unused-param check looked only at text fields and refused a param
  used inside `file:` or `rules:`.
- **An adapter position is a checkpoint event of its own kind**,
  `adapter_position`, shown by `nmbrs checkpoint show`.

## See also

- [SRD-30](30_adapter_interface.md) adapter interface, AD1 to AD3.
- [SRD-35](35_driver_resources.md) shared resources and the pre-map walk.
- [SRD-34](34_capture_points.md), [SRD-70](70_capture_paths.md) captures.
- [SRD-75](75_phase_poll.md) phase poll.
- [SRD-83](83_stop_conditions.md) stop conditions and the metric nodes.
- [SRD-44a](44a_checkpoint_jsonl.md) the session checkpoint log.
- [SRD-45](45_sessions.md) the sessions root.
- [SRD-82](82_uniform_execution_shells.md) Part 6, daemon phases.
- [SRD-02](02_concurrency_model.md) no blocking in async; dedicated threads.
- [SRD-61](61_single_binary.md) feature-gated adapters.
