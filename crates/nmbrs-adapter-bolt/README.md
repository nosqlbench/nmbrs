# nmbrs-adapter-bolt

The `bolt` adapter for [nmbrs](https://crates.io/crates/nmbrs). It runs each
op as a Cypher query over the Bolt protocol (5.0 or 4.4), with typed
parameters, a connection pool that grows to the activity's concurrency, and
results that `verify:` blocks can read. The Bolt client is part of the crate;
[SRD-125](https://github.com/nosqlbench/nmbrs/blob/main/docs/SRD/125_bolt_adapter.md)
says why and what it covers.

## Using it

This adapter is used through the `nmbrs` CLI. Select it with `adapter=bolt`.

### Adapter parameters

| Param | Default | Effect |
|-------|---------|--------|
| `host` | `localhost` | Server host. |
| `port` | `7687` | Server port. |
| `username` | none | With it, HELLO sends `basic` auth; without it, `none`. |
| `password` | none | Secret: never recorded. Refused without `username`. |
| `password_file` | none | Password read from this file, so it never appears on the command line. Give `password` or `password_file`, not both. |
| `database` | server default | The database every op runs against. |
| `max_connections` | unbounded | Cap on open connections; callers past it wait. |
| `timeout` | `30s` | Deadline for one op's RUN and PULL. |
| `connect_timeout` | `10s` | Deadline for the TCP connect and handshake. |

Times take a unit (`5s`, `250ms`); a bare number is seconds. A value that does
not parse fails the run, naming the param. The adapter opens a connection when
it starts, so a server that is down or refuses the credentials fails the run
before any phase.

### Op fields

| Field | Default | Effect |
|-------|---------|--------|
| `cypher` | required | The Cypher statement. |
| `database` | the `database` param | The database for this op. |

Any other op field is rejected when the workload is initialized.

In `cypher`, a `{name}` that holds one value for the whole phase (a param, a
`const`) is written into the text, which is how labels and relationship types
are set. Any other `{name}` becomes the parameter `$name` and is sent typed on
each cycle; quotes around it are dropped. Cypher's own braces are written
`\{` and `\}`:

```yaml
params:
  label: Row
bindings: |
  pk := u64_mod(cycle, 100000)
  payload := format_u64(hash(cycle), 10)
ops:
  write:
    cypher: "MERGE (n:{label} \\{pk: {pk}\\}) SET n.payload = {payload}"
  read:
    cypher: "MATCH (n:{label} \\{pk: {pk}\\}) RETURN n.payload AS payload"
    verify:
      min_rows: 1
```

(In a YAML double-quoted string the backslash is doubled; in a block scalar or
single-quoted string write `\{` once.)

A parameter is sent as the PackStream type of its wire: integers as Integer
(a `u64` above `i64::MAX` is an error, not a wrap), floats as Float, `str`,
`bool` and `bytes` as themselves, `json` as a map or list of the same shape,
and typed vectors as lists. `{name:<type>}` asserts a type, and `{name:str}`
sends any wire's display text. Every parameter is checked against the kernel's
wire types before the first cycle.

### Results and errors

- The result is the records as a JSON array of objects keyed by field name.
  `min_rows` counts records and `verify:` fields read the first one. Nodes,
  relationships and paths become objects (`labels`, `properties`,
  `element_id`, …).
- A server FAILURE is an op error named by its status code, such as
  `Neo.ClientError.Statement.SyntaxError`; `Neo.TransientError.*` codes are
  retryable. The connection is reset and reused.
- `Timeout` (retryable), `BindError`, `BoltConnectError` and
  `BoltConnectionLost` (retryable, adapter scope), `BoltProtocolError` (adapter
  scope). `errors:` policies match on these names.
- The status line shows `bolt_connections_opened` and
  `bolt_connections_discarded`.

### Not supported

TLS, cluster routing, explicit transactions, bookmarks, and fetch-size
streaming (every result is pulled whole).

## Cargo features

None.

## Testing

`cargo test -p nmbrs-adapter-bolt` runs the unit tests and an in-process mock
server. `crates/nmbrs/tests/bolt_live.rs` runs a workload against a real
server and is ignored by default; its header says how to point it at one (a
Neo4j 5 container works).

## Where it sits

- Implements `DriverAdapter` and `OpDispenser` from
  [nmbrs-runtime](https://crates.io/crates/nmbrs-runtime) and registers itself
  under the name `bolt` via `inventory`.
- Reads op templates from
  [nmbrs-workload](https://crates.io/crates/nmbrs-workload).
- Depends on tokio for its sockets.

## Links

- Repository: https://github.com/nosqlbench/nmbrs
- nmbrs CLI: https://crates.io/crates/nmbrs

## License

Apache-2.0
