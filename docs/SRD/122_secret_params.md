# SRD-122 — A secret param's value is never written down

**Status:** IMPLEMENTED 2026-12-09.
**Owner:** nmbrs-runtime (adapter registration, runner, resource pool),
nmbrs-adapter-cql
**Reads with:** [SRD-35](35_driver_resources.md) (resource keys),
[SRD-77](77_working_sessions_and_refine.md) (per-execution metadata),
[SRD-123](123_cql_secure_connect_bundle.md) (the first user whose
password is a long-lived service token)

---

## Why

A run given `password=` keeps the value in its session directory.

Measured on the working tree at `2374231`, with
`username=probeuser password=<sentinel>` against a local node:

| File | Sentinel found |
|------|----------------|
| `metrics.db` | 3 times |
| `session.log`, `transcript.log`, `summary.md`, `checkpoint.jsonl`, `scenario_tree.txt` | 0 |

The three are all written by one block in `runner.rs`:

1. the per-execution metadata row `param.password`, from the loop
   over every merged param;
2. the per-execution metadata row `cli_params`, the command line's
   `key=value` pairs joined as text;
3. the `executions.cli_params_snapshot` column, the same text.

A fourth path was not exercised by the probe but is the same block:
the workload's source text is stored whole (`workload_yaml` and
`executions.workload_yaml_snapshot`), so a password written under a
workload's `params:` is stored too.

The logs are clean only because the resource key redacts by name:
`ResourceKey::fmt_for_log` prints `***` for a field called `password`
or one whose name starts with `_secret_`. Nothing else knows which
params are secret.

A session directory is something people copy, attach and publish. For
a managed service the password is an account token.

## Axioms

- **S1 — The owner of a param says it is secret.** Not its name. The
  adapter or driver that declares a param declares whether it is
  secret, in the same place.
- **S2 — One question, one answer.** Every site that writes params
  down asks the same function. There is no second list and no name
  pattern.
- **S3 — A secret's value is not stored in any form.** Not hashed,
  not truncated. What is stored is that it was given.
- **S4 — A secret has a way in that is not a command line.** A file
  path can be stored, logged and repeated; the secret cannot.

## Declaration

`AdapterRegistration` and `DriverImpl` each gain one field beside
`known_params`:

```rust
/// The params among `known_params` whose values are secrets.
pub secret_params: fn() -> &'static [&'static str],
```

Every registration states it; an adapter with none returns `&[]`.
A name in `secret_params` that is not in `known_params` is refused
when the vocabulary is assembled.

The runtime has one function over inventory:

```rust
/// Whether `name` is declared secret by any linked adapter or driver.
pub fn is_secret_param(name: &str) -> bool
```

Secrecy is by name across all linked adapters, not per selected
adapter: the recording block runs before a phase has chosen its
adapter, and a name that is secret to one adapter is cheap to hide
for all.

## What is stored

One function produces the stored form of a param map:

```rust
/// `params` as it may be written down: a secret param's value is
/// replaced by `<secret>`.
pub fn recordable(params: &HashMap<String, String>) -> HashMap<String, String>
```

The recording block in `runner.rs` passes both `merged_params` and
the command line's params through it before any of the three writes.
`param.password` is stored as `<secret>`, so a reader of the session
sees that a password was given.

`nmbrs report` reads `param.*` back to expand `{name}` in report
text. A report that names a secret param prints `<secret>`.

A stored session no longer re-creates an authenticated run by itself;
the secret is supplied again, or the run used `password_file`.
Resume is unaffected: `checkpoint.jsonl` never held params.

### The workload's own text

The workload source is stored verbatim and is not rewritten. Instead
a secret param may not be given a value in a workload file: a
`params:` entry (root or block) whose name is secret and whose value
is not empty is refused at load, naming the param and pointing at the
command line and `password_file`. Declaring it with an empty default
is allowed, and so is `env:<VARIABLE>`, which holds a variable's name
and not its value. The refusal does not repeat the value.

The parser keeps what the file said in `Workload::param_defaults`,
apart from `params`, where command-line values have already replaced
it.

## The resource key

`ResourceKey` stops matching names. It gains

```rust
pub fn with_secret(self, key: impl Into<String>, value: impl Into<String>) -> Self
```

which records the field as secret. `fmt_for_log` prints `***` for
those fields and no others; the `k == "password"` test and the
`_secret_` prefix convention leave. The fingerprint rendering is
unchanged: a secret still takes part in identity, so two passwords do
not share a session.

`CqlConfig::to_resource_key` uses `with_secret` for the password.

## `password_file`

The `cql`, `pg` and `bolt` adapters take `password_file=<path>`. All three
read it through one function, `secret_params::password_from_params`, so the
rules below hold for each and every message starts with the adapter's name:

- the file's content, with one trailing line ending removed, is the
  password;
- `password` and `password_file` together are refused;
- a missing, unreadable or empty file is refused when the config is
  parsed, naming the path;
- the path is an ordinary param, stored and logged. The resource
  key holds the password the file yields, as a secret field, so the
  same password reached either way is the same session.

The password it yields goes into `CqlConfig::password` and from there
only to the driver.

`prompush_apikeyfile` already follows this shape for the metrics
push token and is not changed.

## What leaves

- `fmt_for_log`'s name test and the `_secret_` prefix.
- The comment in `runner.rs` that calls the stored CLI params
  "verbatim".

## Tests

1. `recordable` replaces a declared secret and nothing else.
2. A registration whose `secret_params` names an undeclared param is
   refused.
3. A workload with `params: { password: x }` is refused; with an
   empty value it loads.
4. `ResourceKey`: a `with_secret` field prints `***`; a field merely
   named `password` added with `with` prints its value (the name is
   no longer the rule); two keys differing only in a secret have
   different fingerprints.
5. `CqlConfig::from_params`: `password_file` yields the password;
   both params refused; missing and empty files refused with the
   path.
6. `cql_live.rs` (ignored, needs a node): a run with a sentinel
   password, then every file under the session directory is searched
   for the sentinel as bytes. None may hold it. The same run with
   `password_file` must also store the path and not the content.

## Open

1. **`username`.** Not treated as secret. For token auth it is the
   literal word `token`; elsewhere it is an account name that
   already appears in logs.
2. **Other adapters.** `http` has no credential param today; a
   bearer token written into an op's headers is workload text, which
   this record does not reach. Noted in SRD-98 when this is built.
3. **The process list.** `password=` on a command line is visible to
   other users of the host while the run lasts. `password_file` is
   the answer; `password=` is not removed.

## Settled while building

1. **An empty value is a param not given.** A workload declares a
   secret param with an empty default, and that default reaches every
   run. `password: ""` beside `password_file` is therefore not a
   conflict, and an empty `password` is no password.
2. **Half a credential is refused.** `username` without a password,
   or a password without `username`, used to open an unauthenticated
   session and say nothing. Both are now refused when the config is
   parsed.
3. **The fingerprint.** `ResourceKey::render_key` puts a truncated
   SHA-256 of a secret field in the in-memory accessor key, as before,
   now for `with_secret` fields. It is not written to the session: the
   live test searches every session file for the secret, and a probe
   found no `sha256:` text in one. S3 is about what is written down.
4. **Measured after.** The probe of §Why, repeated: `metrics.db`
   holds `param.password` as `<secret>` and the sentinel nowhere; with
   `password_file`, the path is stored and the content nowhere.

## Tests as built

- `nmbrs-runtime::secret_params::tests` (1–3), `resource_pool::tests`
  (4), `nmbrs-adapter-cql` `common/config/tests.rs` (5).
- `crates/nmbrs/tests/cql_secrets_live.rs` (6): two ignored tests
  against a database, and one that needs none (a workload holding a
  password is refused, and the refusal does not repeat it).
