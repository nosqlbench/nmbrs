# Releasing nmbrs

A release versions every crate together, publishes them to crates.io, and
pushes a `v<version>` tag; the tag is what makes CI build the per-platform
binaries, the container image and the GitHub Release
(`.github/workflows/build.yml`). One command does it, and it publishes
nothing until the tree has passed every check on this page:

```sh
cargo ws-check              # the checks alone, against the tree as it stands
cargo ws-check --quick      # the same, without building the packed crates
cargo ws-release            # clean main -> checks -> version, tag, publish
```

Both are cargo aliases (`.cargo/config.toml`) for the `xtask` crate at the
workspace root. `xtask/src/main.rs` holds the list of checks; this page
describes them.

## What you need installed

| Tool | For |
| --- | --- |
| `cargo-nextest` | the test checks |
| `cargo-deny` | the dependency policy check |
| `cargo-workspaces` | versioning and publishing (`cargo ws-release` only) |
| the C++ driver sysroot | every `--all-features` check; build it once with `bash crates/nmbrs-adapter-cql/build.sh driver` |

A check whose tool is missing fails by name; nothing is skipped.

## The release gate

`cargo ws-check` and `cargo ws-release` run the same checks, in this order,
and stop at the first that fails.

The workspace has two feature sets. `--all-features` is what the released
binaries and image are built from: both CQL engines. Clippy, rustdoc and
the tests run once, with it, since it is a superset of the default set.
The default set is what crates.io builds: the pure-Rust CQL engine. It is
compiled by the packaging check alone, so only the full gate compiles it;
`--quick` does not. There is no `--no-default-features` set, because
`nmbrs-adapter-cql` refuses to compile without an engine.

1. **rustfmt** — `cargo fmt --all --check`.
2. **clippy** —
   `cargo clippy --workspace --all-features --all-targets -- -D warnings`.
3. **rustdoc** — `cargo doc --workspace --no-deps --all-features` with
   `RUSTDOCFLAGS=-D warnings`, so a broken intra-doc link fails the
   release.
4. **dependency policy** — `cargo deny check`, under `deny.toml`: every
   vulnerability advisory is an error, a yanked crate is an error, every
   license must be on the allow-list, every crate must come from crates.io,
   and no requirement may be a wildcard. An advisory the project has
   accepted is listed in `deny.toml` with the reason and what would retire
   it. When this check fails on a new advisory, update the crate
   (`cargo update -p <crate>`); add it to the accepted list only when no
   fixed version can be reached.
5. **tests** — `cargo nextest run --workspace --all-features`, which
   includes the bundled example
   workloads, the dependency-rule gate (`architecture_rules`) and the PTY
   display suites. No test needs a database server.
6. **doc examples** — `cargo test --doc --workspace --all-features`, which
   nextest does not run.
7. **release build** —
   `cargo check --release --workspace --all-features --all-targets`.
8. **packaging** — `cargo package --workspace`: each publishable crate is
   packed as crates.io will receive it and built from that package alone,
   with its own default features. This is the only check that catches a
   file missing from a package (a bundled workload, a README), a feature
   that compiles only because another workspace member turned it on, and a
   requirement on a crate version that is not on crates.io.
   The check gives cargo its home directory with symlinks resolved:
   `nmbrs-web`'s template macro cannot find its templates when the
   unpacked crate is reached through a symlinked path. Because that can
   change the path dependencies are read from, the check builds in its
   own directory, `target/packaging-gate`, and leaves the ordinary build
   cache alone.

`cargo ws-check --quick` runs every check but shortens the last: it packs
the crates, which still checks each manifest, each package's file list and
that every requirement resolves, and does not build them from their
packages. That build shares nothing with the other checks and is about half
the gate's time. `cargo ws-release` always runs the full gate.

CI runs the gate on every push and pull request (the `gate` job of
`.github/workflows/build.yml`): `--quick` everywhere but a `v*` tag, which
gets the full gate, and the GitHub Release of a tag waits on it.

`cargo ws-check` runs the gate on whatever is on disk, so it is the way to
find out whether work in progress is releasable. `cargo ws-release` first
requires that the branch is `main` and that nothing is uncommitted, so that
what was checked is exactly what is tagged.

## Steps

1. **Publish the vendored driver fork first, if it changed.**
   `vendor/cassandra-cpp` is the crate `nmbrs-cassandra-cpp`. It is not a
   workspace member, so the release does not version or publish it. When
   its source changed, raise its version, raise the requirement on it in
   `crates/nmbrs-adapter-cql/Cargo.toml` and `crates/nmbrs/Cargo.toml`,
   and run `cargo publish` from `vendor/cassandra-cpp`. The packaging
   check fails if the version the workspace requires is not published.
2. **Release.** From a clean `main`, run `cargo ws-release`. Once the gate
   passes it asks for the version, offering the next patch, minor and major
   versions. `cargo ws-release minor`, `patch` or `custom X.Y.Z` names it
   instead; add `--dry-run` to rehearse it. After the gate it runs
   `cargo ws publish --force '*' --all --exact --no-individual-tags --allow-branch main` with
   the options given, which:
   - versions every crate together, at the version the workspace inherits
     (`[workspace.package] version`);
   - raises every internal requirement under `[workspace.dependencies]` to
     that version, exactly (`--exact`), so a host that updates one nmbrs
     crate gets the others it was built and tested with;
   - commits `Release <version>`, tags it `v<version>`, and pushes both.
     That is the only tag: no tag is made per crate. GitHub creates no
     push event for any tag when more than three are pushed at once, so
     a release that also pushed one tag per crate started no build for
     `v<version>`;
   - publishes the crates in dependency order. `xtask` is versioned with
     them and never published.

   When the publish reports success, the task asks crates.io's index
   whether every crate under `crates/` is listed at the new version, and
   fails naming the ones that are not. The publish itself runs with
   colour off (`NO_COLOR=1`): `cargo ws publish` does not read
   `cargo publish`'s exit status and looks for the text `error:` in its
   output, which a colour terminal breaks up, so with colour an upload
   that failed was reported as published and the run went on.
3. **If a publish stops, or the check finds a crate missing,** the
   version commit and its tag are already pushed. Do not run
   `cargo ws-release` again: it would make another version. Publish what
   crates.io lacks from the same tree, a crate after the crates it
   depends on:

   ```sh
   CARGO_TARGET_DIR=target/packaging-gate cargo publish -p <crate>
   ```

   A stop on `failed to select a version for the requirement` means a
   crate this one depends on is not on crates.io at the new version.
   Either the index has not caught up with a crate published a moment
   before (wait a minute), or that crate's own upload failed: look for
   its error above, and publish it first.
4. **Watch the tag build.** A release starts two runs of the `build`
   workflow: one for the push to `main`, and one for the tag. Only the
   tag's run publishes. If `gh run list` shows no run whose branch is
   `v<version>`, the tag started none; start it by hand with
   `gh workflow run build.yml --ref v<version>`.
   The pushed tag starts the `build` workflow,
   which attaches the binaries to the GitHub Release and pushes the image
   to GHCR. The crates are already published at this point; a failed
   platform build is fixed forward with a patch release.
