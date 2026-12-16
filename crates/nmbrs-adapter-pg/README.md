# nmbrs-adapter-pg

The `pg` adapter for nmbrs: workload ops against any server that speaks
the PostgreSQL frontend/backend protocol, through `tokio-postgres`.

```yaml
params:
  adapter: pg
  host: localhost
  port: 5432
  dbname: postgres
  username: postgres
ops:
  ddl:
    simple: "CREATE TABLE IF NOT EXISTS kv (k bigint PRIMARY KEY, v text)"
  load:
    copy: "COPY kv (k, v) FROM STDIN"
    params: { batch: 1000 }
  read:
    prepared: "SELECT v FROM kv WHERE k = {k}"
```

| Op field | Mode |
|---|---|
| `simple:` / `raw:` | text with placeholders rendered, simple-query protocol |
| `prepared:` / `stmt:` | prepared per connection, `$n` bound by server-reported type |
| `copy:` | `COPY … FROM STDIN` in the text format, `batch` rows per invocation, sent through the simple-query protocol |

The adapter currently uses plain TCP (`sslmode=disable`). Use a trusted
network or a secure tunnel. Set `password_file` to a file readable only by
the account running nmbrs to keep passwords out of command lines.

The design, params, type mappings and error names are in
[SRD-124](../../docs/SRD/124_pg_adapter.md).
