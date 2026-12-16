# 124: PostgreSQL Adapter

**Status:** IMPLEMENTED 2026-12-11.

The `pg` adapter (`adapter=pg`, crate `nmbrs-adapter-pg`) runs workload
ops against a server that speaks the PostgreSQL frontend/backend
protocol (version 3). It is in the default `nmbrs` binary.

---

## 1. Driver

`tokio-postgres`, the pure-Rust client:

- async on tokio, the runtime nmbrs runs on, with no C library to link;
- the extended protocol, whose `ParameterDescription` reports each
  parameter's type when a statement is prepared, which is what binder
  verification (SRD-30, `DriverAdapter::map_op`) reads;
- the simple-query protocol, which returns every cell as the server's
  text and runs statements that cannot be prepared.

`copy:` ops send `COPY` as a simple `Query` by default, as `psql` and
most bulk loaders do, on connections of their own built on
`postgres-protocol` (the message codec and authentication
`tokio-postgres` itself uses). `copy_protocol=extended` sends it
through the extended protocol on the pool's connections instead, as
the `tokio-postgres` client does; see §3.3.

Authentication: trust, cleartext password, MD5 and SCRAM-SHA-256
(without channel binding, as the connection has no TLS).

The adapter connects without TLS (`sslmode=disable` only). A TLS
connector is a dependency of its own and a follow-up when a workload
needs it.

## 2. Connection

```yaml
params:
  adapter: pg
  host: localhost        # one server
  port: 5432
  dbname: postgres
  username: postgres
  password_file: /path   # or password=; neither for trust auth
  connections: 8         # default: a numeric `concurrency`, else 1
  connect_timeout: 10s
  request_timeout: 60s   # default: none
  results_file: /path/results.jsonl
```

| Param | Default | Notes |
|---|---|---|
| `host` | `localhost` | one server; a list is refused |
| `port` | `5432` | |
| `dbname` | `postgres` | |
| `username` | `postgres` | |
| `password`, `password_file` | none | at most one. `password` is a secret param (SRD-122) |
| `connections` | `concurrency` when it is a number, else 1 | pool size |
| `connect_timeout` | `10s` | timeval |
| `request_timeout` | none | timeval; see §5 |
| `application_name` | `nmbrs` | |
| `sslmode` | `disable` | any other value is refused |
| `results_file` | none | §6 |
| `copy_protocol` | `simple` | `simple` or `extended`; §3.3 |

A PostgreSQL connection runs one statement at a time, so the adapter
opens `connections` of them when it is created and an op borrows one
for its execution. The pool is shared (SRD-35) by every phase whose
params name the same server, database, user, pool size and results file.

A connection goes back to the pool only when the statement its op sent
has ended, with a result or an error. One whose statement was abandoned
(a timeout, §5) is closed, and so is one the server closed; a new
connection is opened in its place when an op next needs one. Without
this, a server that does not act on a cancel request would make the
next op on that connection wait for the abandoned statement and charge
it the wait. A connection the server closes is written to the session
log when it happens; a connection that cannot be reopened fails the op
with the adapter-level error `ConnectionClosed`.

## 3. Op modes

One statement field selects the mode. Two statement fields on one op
are refused, as is any op field the adapter does not read (SRD-30 AD1).

| Field | Mode |
|---|---|
| `simple:`, `raw:` | §3.1 |
| `prepared:`, `stmt:` | §3.2 |
| `copy:` | §3.3 |

| Other op field | Applies to | Meaning |
|---|---|---|
| `columns` | `copy:` | the column wires, in order, as bind points: `"{a}, {b}"` (§3.3) |
| `request_timeout` | all | this op's budget, overriding the param |
| `record_rows` | all | write each result's columns and rows to `results_file` |

### 3.1 Simple

Each cycle, every placeholder is rendered to text from its wire
(`substitute_via_wires`, the same rendering the CQL adapter's `raw:`
uses) and the text is sent through the simple-query protocol. The
workload quotes what needs quoting. Several statements separated by `;`
run as one op; the rows of all of them are the result, under the
first row description's column names.

Cells are the server's text: a string, or `null`. The protocol returns
no types, so `count(*)` is `"42"`. A consumer that compares values
parses them.

Use it for DDL, for statements that take no parameters, and for
measuring a query as a client that sends text would.

### 3.2 Prepared

The statement text is composed as the CQL adapter's is (SRD-50
§"Statement text"): a placeholder holding a phase constant is written
into the text, and any other placeholder becomes a parameter marker. A
name used twice is one parameter (`$1` both times). A quoted
placeholder (`'{id}'`) loses its quotes. A coordinate is never
structural.

`map_op` prepares the statement once on a pooled connection, which
both checks it (a statement the server refuses fails before the first
cycle) and reads its parameter types. Each connection prepares its own
copy on first use with those types.

**Binder verification.** The server's types map to polydat lvalue types:

| PostgreSQL | lvalue | Sent as |
|---|---|---|
| `boolean` | `Bool` | binary |
| `smallint`, `integer` | `I32` | binary, range-checked |
| `bigint` | `I64` | binary |
| `real` | `F32` | binary, range-checked |
| `double precision` | `F64` | binary |
| `text`, `varchar`, `char`, `name`, `unknown` | `Str` (fusion allowed) | binary |
| `bytea` | `Bytes` | binary |
| `vector` (pgvector, matched by name) | `Str` (fusion allowed) | text `[a,b,c]` from a `vec_f32` / `vec_f64` wire, or a string as written |
| any other type | `Str` (fusion allowed) | text, parsed by the server |

A `{name:*}` or `{name:<type>}` assertion overrides the server's type
for the check, as in SRD-50.

A value is converted strictly: an exact value or a bind error that
names it, never a wrapped, truncated or zeroed one. The integer,
float and boolean rules are the CQL adapter's (`common::bind_scalar`).
A type sent as text (a timestamp, a numeric, a uuid) is the value's
display string; a value the server cannot parse fails that cycle with
the server's message. `None` binds `NULL` (SRD-74).

A `prepared:` op takes no `batch`: it is refused with a pointer to
`copy:`. Op params inherit the workload's params, so a workload-level
param named `batch` reaches every op; name the copy size something else
(`rows_per_copy`) and pass it as the `copy:` op's `batch: "{rows_per_copy}"`.

**Result cells.** Rows arrive in the binary format and are decoded per
column type:

| Type | JSON |
|---|---|
| `boolean` | bool |
| `smallint`, `integer`, `bigint`, `oid` | number |
| `real`, `double precision` | number; `"NaN"`, `"Infinity"`, `"-Infinity"` |
| `numeric` | exact string (`"12.50"`) |
| text types | string |
| `bytea` | `"\x…"` |
| `json`, `jsonb` | the value |
| `uuid` | string |
| `date` | `"YYYY-MM-DD"` |
| `timestamp`, `timestamptz` | `"YYYY-MM-DD HH:MM:SS[.ffffff]"`, `+00` for `timestamptz` |
| `vector` (pgvector) | array of numbers |
| any other | `{"type": <name>, "hex": <bytes>}` |

### 3.3 Copy

```yaml
load:
  copy: "COPY {table} (id, name, score) FROM STDIN"
  columns: "{id}, {name}, {score}"
  params:
    batch: 1000
```

One invocation sends `batch` rows (default 1000) in one `COPY`. Its
`rows_per_op` is `batch` (SRD-22 cover-once), and it reads each row by
moving its own cursor and pulling the column wires, as a CQL batch does
(SRD-68). A batched op that binds a value its phase supplies one cycle
at a time is refused when it is built (AGENTS.md, "What this means in
nmbrs").

With `copy_protocol=simple` (the default) it goes through the
simple-query protocol: `Query("COPY …")`, the server's
`CopyInResponse`, the rows as `CopyData`, `CopyDone`, then
`CommandComplete("COPY n")`. These connections are opened when first
needed, at most `connections` of them, apart from the pool of §2.

With `copy_protocol=extended` the statement is prepared and executed
(`Parse`/`Bind`/`Execute`) on a connection of the pool, and the rows
stream as `CopyData`. A server that prepares only queries and DML
refuses it.

The column wires are `columns:`, in order, each written as a bind point
(`"{id}, {name}"`). The workload compiler keeps only the bindings an op
names as bind points, and the statement takes phase constants only, so
`columns:` is where the wires are named. A plain name (`id`) is read as
the same wire, but is compiled only if another op names it. Without
`columns:`, the statement's own column list names the wires, with the
same limit. A wire that was not compiled is refused when the op is
built, with this advice. In a list (`["{id}", "{name}"]`) the compiler
does not see the bind points; use the string form.

Values are written in the text format: `\N` for `None`, `t`/`f`,
decimal integers, the shortest round-trip decimal for an `F64`
(`NaN`, `Infinity`, `-Infinity`), `\\x`+hex for `Bytes`, and the display
string of anything else, with backslash, tab, newline and carriage
return escaped. The server's count of copied rows must equal the rows
sent, or the op fails as `CopyCount`. `batch:` is a positive integer
or one `{name}` holding a phase constant.

The `rows_inserted` status counter is the rows copied.

## 4. Results

The body is `PgResultBody`: `columns`, `rows` (one array per row), and
`affected` (rows a write affected). `to_json` is an array of objects
keyed by column name, as the CQL bodies are; where two columns share a
name, the object keeps the later one. `element_count` is the rows
returned, else the rows affected.

## 5. Errors

| `error_name` | Scope | When |
|---|---|---|
| `SqlState<code>` | op | the server reported an error (`SqlState42P01`); retryable for classes 40 and 53 |
| `Timeout` | op | a statement ran past `request_timeout` |
| `ConnectionClosed` | adapter | the connection is gone |
| `ClientError` | op | the client failed outside the server |
| `bind_error` | op | a value could not be converted, or a bind point has no value in the op's scope |
| `decode_error` | op | a result cell could not be read |
| `CopyCount` | op | the server copied a different number of rows than were sent |
| `ResultsFile` | adapter | a `results_file` line could not be written |

A statement past `request_timeout` is cancelled on the server with a
cancel request, so it stops using the server's resources, and the
message says whether the cancel request was delivered. The connection
it ran on is closed (§2).

## 6. The results file

With `results_file` set, every execution appends one JSON line as it
ends, flushed, so a run that stops keeps every line written before it:

```json
{"op":"q1","cycle":0,"start_unix_ns":"…","elapsed_ns":"…","status":"ok","rows":10,"affected":0}
{"op":"q2","cycle":0,"start_unix_ns":"…","elapsed_ns":"…","status":"error","error_name":"SqlState0A000","message":"…"}
```

`elapsed_ns` is measured around the statement on the borrowed
connection, including result decoding, and excludes waiting for (or
opening) a connection. An op with `record_rows: true` adds `columns` and `data`
(its rows); `record_rows` without `results_file` is refused.

The file is the per-execution record a comparison needs: the answer
each statement gave and how long it took, alongside the run's metrics.
The nanosecond fields are strings so a JSON reader keeps their
precision.

## 7. Tests

Unit tests cover the configuration, statement composition, value
binding, cell decoding, COPY encoding and the results file. The tests
in `tests/live.rs` need a server and are ignored by default:

```text
NMBRS_PG_TEST_PORT=5432 cargo test -p nmbrs-adapter-pg --test live -- --ignored
```

`NMBRS_PG_TEST_HOST` (default `127.0.0.1`), `NMBRS_PG_TEST_PORT`
(required), `NMBRS_PG_TEST_USER` (default `postgres`) and
`NMBRS_PG_TEST_DB` (default `postgres`) name it, and
`NMBRS_PG_TEST_PASSWORD_FILE` is passed as `password_file` when set
(trust authentication otherwise). A test run with `--ignored` and no
port fails, naming the variable.

The bundled example `examples/workloads/pg/analytics.yaml` loads a
table with `copy:`, reads it with `prepared:` and `simple:` ops, and
carries cases that need no server.

## 8. Follow-ups

- TLS (`sslmode=require`/`verify-full`), for both the pool and the
  COPY connections.
- A shared home for the statement-text composition and the
  rows-follow-the-cursor check, which this adapter copies from the CQL
  adapter because one adapter may not depend on another (SRD-05 D4).
