# SRD-125 — The Bolt adapter

**Status:** IMPLEMENTED 2026-12-11.
**Owner:** nmbrs-adapter-bolt
**Reads with:** [SRD-121](121_bound_op.md) (what `map_op` may read),
[SRD-122](122_secret_params.md) (secret params),
[SRD-35](35_driver_resources.md) (resource keys),
[SRD-32](32_wrappers.md) (`verify:`)

---

## Why

Property-graph databases serve Cypher over Bolt. nmbrs had no way to
drive one except through a vendor's HTTP endpoint, which measures a
different path than the one applications use. `adapter=bolt` runs
Cypher ops over Bolt with typed parameters, a connection pool sized by
the activity, and results a `verify:` block can read.

## The client

The adapter carries its own Bolt client (`connection.rs`,
`message.rs`, `packstream.rs`, about 900 lines with tests), not a
crate from the ecosystem. When this was written:

- `neo4rs` 0.8 proposes Bolt 4.0 and 4.1 only; 0.9 release candidates
  propose 4.0 to 4.4, with newer protocol work behind `unstable-*`
  features. A server that speaks only Bolt 5 refuses both.
- `bolt-client` / `bolt-proto` had no release since 2022 and no Bolt 5.

A benchmark needs little of the protocol: auto-commit queries, typed
parameters, whole results. That subset is small enough to own, and
owning it keeps the hot path free of a driver's routing, retry and
transaction machinery, whose costs would be measured as the server's.

### What it speaks

- Handshake proposing **Bolt 5.0, then 4.4**. Both carry the auth token
  in HELLO and stream with `PULL {n: -1}`, so one code path serves
  both. 5.1+ (LOGON/LOGOFF) is not proposed; a server that supports
  5.1 also supports 5.0.
- `HELLO` with `scheme: basic` (`username`, `password`) or `none`.
- `RUN` + `PULL {n: -1}` written together and read in order.
- After `FAILURE`: read the `IGNORED` for the pipelined PULL, send
  `RESET`, and keep the connection.
- `GOODBYE` on idle connections when the adapter is dropped.
- PackStream: all core types and structures. Nodes, relationships and
  paths decode in both their 4.4 and 5.x shapes.

### What it does not speak

Explicit transactions (`BEGIN`/`COMMIT`), bookmarks, routing (`ROUTE`,
`neo4j://` cluster discovery), TLS, streaming with a fetch size, and
notification filters. Each is a refusal at the point it would matter,
not a silent difference: the adapter has no param for any of them.

## Params

| Param | Default | Meaning |
|---|---|---|
| `host` | `localhost` | Server host |
| `port` | `7687` | Server port |
| `username` | none | With it, `basic` auth; without, `none` |
| `password` | none | Secret (SRD-122). Refused without `username` |
| `password_file` | none | Reads the password from a file (one trailing newline dropped); at most one of `password` / `password_file`; an unreadable or empty file is refused, naming the path |
| `database` | server default | Database every op runs against (RUN's `db`) |
| `max_connections` | unbounded | Cap on open connections |
| `timeout` | `30s` | Deadline for one op's RUN + PULL |
| `connect_timeout` | `10s` | Deadline for TCP connect and handshake |

Times use the shared duration parser (`5s`, `250ms`, a bare number is
seconds). A value that does not parse fails the run, naming the param.

The adapter opens one connection when it is created. A server that is
down, speaks no common version, or refuses the credentials fails the
run there, before any phase.

## Ops

```yaml
ops:
  read:
    cypher: "MATCH (n:Row \{pk: {pk}\}) RETURN n.payload AS payload"
  hop:
    database: other      # optional; overrides the param
    cypher: "MATCH (a:Row \{pk: {pk}\})-[:NEXT]->(b) RETURN b.pk AS pk"
```

Fields: `cypher` (required), `database`. The unknown-field guard is on.

### Placeholders

A `{name}` is decided against the kernel the op is bound against when
it is mapped:

- **phase constant** (a param, a `const`): its value is written into
  the text. This is how a label or relationship type, which Cypher
  cannot parameterize, is set.
- **per cycle**: becomes the parameter `$name`, and each cycle's value
  is sent in RUN's parameter map. Quotes around it (`'{name}'`) are
  dropped. A name used twice is one parameter.

Cypher's own braces are written `\{` and `\}`, as in every nmbrs op
field. An unescaped map literal is refused with the escape to write.

### Types

Each parameter is a named binder slot, verified against the kernel
before the first cycle (the `map_op` contract). Its PackStream type
follows the wire's type:

| Wire | Sent as | At cycle time |
|---|---|---|
| `i8`..`i64`, `u8`..`u32` | Integer | exact |
| `u64` | Integer | above `i64::MAX` is a bind error |
| `f64`, `f32` | Float | exact |
| `bool`, `str`, `bytes` | Boolean, String, Bytes | exact |
| `json` | Map / List / scalar of the same shape | integer above `i64::MAX` is an error |
| `vec_f32`, `vec_f64` | List of Float | |
| `vec_i8`..`vec_i64` | List of Integer | |
| `ext` | String (display text) | |

`{name:<type>}` asserts the type instead; a wire that does not satisfy
it fails `map_op`. `{name:str}` and `{name:*}` send any wire's display
text. Any other wire type (`handle`, `dataset`, …) fails `map_op`.
The absent value (`None`) is sent as null.

## Results

The body is the result's records, a JSON array of objects keyed by
field name, so `verify:` reads `field: payload` from the first record
and `min_rows` counts records. `element_count` is the number of
records (0 for a write with no `RETURN`); `byte_count` is the size of
the RECORD messages.

Graph values are objects: a node is `{id, labels, properties,
element_id}`, a relationship `{id, start, end, type, properties,
element_id, start_element_id, end_element_id}` (no element ids under
4.4), a path `{nodes, relationships}` in walk order with `forward` on
each relationship. Temporal and spatial values are `{"$type": "Date",
"fields": [...]}`. A structure whose fields do not match its tag is an
error, not a guess.

## Errors

| Failure | `error_name` | Scope | Retryable |
|---|---|---|---|
| Server FAILURE | its code, e.g. `Neo.ClientError.Statement.SyntaxError` | op | when the code is `Neo.TransientError.*` |
| No reply within `timeout` | `Timeout` | op | yes |
| Bind conversion | `BindError` | op | no |
| Connect, handshake | `BoltConnectError` | adapter | yes |
| Connection lost mid-request | `BoltConnectionLost` | adapter | yes |
| Protocol violation | `BoltProtocolError` | adapter | no |
| Authentication refused | the server's code | adapter | no |

## Connections

A Bolt connection carries one request at a time. The pool keeps idle
connections on a stack and opens one when none is idle, so it settles
at the number of ops in flight, which is the activity's concurrency.
`max_connections` caps it; a caller past the cap waits.

A connection returns to the stack only when its exchange finished and
the protocol was followed. One whose op timed out or was cancelled
mid-reply, or whose server broke protocol, is closed. The status line
shows `bolt_connections_opened` and `bolt_connections_discarded`.

The adapter is shared (SRD-35) across phases with the same host, port,
user, password (by hash), database, cap and timeouts.

## Tests

- Unit: PackStream encoding against the specification's byte
  sequences, malformed input, message framing, statement composition,
  binder planning against compiled kernels, value conversion, graph
  value decoding, error classification, params.
- `tests/mock_server.rs`: the client against an in-process server
  that follows a script (records, FAILURE + RESET, refused auth,
  refused version, a protocol violation, pool growth and its cap).
- `crates/nmbrs/tests/bolt_live.rs` (`#[ignore]`, needs a server):
  `nmbrs check` runs a write/read/verify workload against the target in
  `local/bolt_live.conf` (`host`, `port`, `database`, `username`,
  `password`). Tested against a Neo4j 5 container and a Bolt 5 server
  that takes HELLO credentials.

## Open

1. TLS (`bolt+s://`) and routing are not implemented.
2. Explicit transactions, for multi-statement ops.
