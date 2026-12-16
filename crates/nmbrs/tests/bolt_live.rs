// SPDX-License-Identifier: Apache-2.0

//! The Bolt adapter against a server (SRD-125).
//!
//! Ignored by default: it needs a Bolt 5.0 or 4.4 server on
//! `localhost:7687`, or the one `local/bolt_live.conf` names
//! (`host`, `port`, `database`, `username`, `password`; see
//! `live_target/mod.rs`). A local Neo4j 5 container serves:
//!
//! ```text
//! podman run -d --rm -p 7687:7687 -e NEO4J_AUTH=neo4j/nmbrs-live-pw neo4j:5
//! printf 'username=neo4j\npassword=nmbrs-live-pw\n' > local/bolt_live.conf
//! cargo test -p nmbrs --test bolt_live -- --ignored
//! ```
//!
//! The workload writes rows, links each to the next, reads every row
//! back with a server-side check of its payload, walks one hop, and
//! deletes what it wrote. A second run reads with the wrong payload
//! and must fail, which shows the `verify:` rule is not vacuous.

use std::path::PathBuf;
use std::process::{Command, Output};

mod live_target;

const ROWS: u64 = 50;

fn workload(payload_offset: u64) -> String {
    format!(
        r#"description: |
  Live check for the bolt adapter: write, link, read back with a
  server-side payload check, one hop, and delete.

params:
  adapter: bolt
  label: NmbrsBoltLive

scenarios:
  default:
    - clear
    - write
    - link
    - read
    - hop
    - clear

phases:
  clear:
    concurrency: 1
    cycles: 1
    ops:
      delete_all:
        cypher: "MATCH (n:{{label}}) DETACH DELETE n"

  write:
    concurrency: 4
    cycles: {ROWS}
    bindings: |
      pk := cycle
      payload := format_u64(hash(cycle), 10)
    ops:
      merge_row:
        cypher: |
          MERGE (n:{{label}} \{{pk: {{pk}}\}}) SET n.payload = {{payload}}

  link:
    concurrency: 4
    cycles: {links}
    bindings: |
      pk := cycle
      next := add(cycle, 1)
    ops:
      link_next:
        cypher: |
          MATCH (a:{{label}} \{{pk: {{pk}}\}}), (b:{{label}} \{{pk: {{next}}\}})
          MERGE (a)-[:NEXT]->(b)

  read:
    concurrency: 4
    cycles: {ROWS}
    bindings: |
      pk := cycle
      payload := format_u64(hash(add(cycle, {payload_offset})), 10)
    ops:
      read_row:
        cypher: |
          MATCH (n:{{label}} \{{pk: {{pk}}\}}) WHERE n.payload = {{payload}}
          RETURN n.pk AS pk, n.payload AS payload
        verify:
          min_rows: 1
        strict: true

  hop:
    concurrency: 4
    cycles: {links}
    bindings: |
      pk := cycle
    ops:
      one_hop:
        cypher: |
          MATCH (a:{{label}} \{{pk: {{pk}}\}})-[:NEXT]->(b)
          RETURN b.pk AS next
        verify:
          min_rows: 1
        strict: true
"#,
        links = ROWS - 1,
    )
}

fn sandbox(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nmbrs-bolt-live-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    std::fs::create_dir_all(&dir).expect("create sandbox");
    dir
}

/// `nmbrs run` of the workload against the configured server.
fn run(label: &str, payload_offset: u64) -> (Output, String) {
    let target = live_target::LiveTarget::named("bolt_live.conf", &[("host", "localhost")]);
    let dir = sandbox(label);
    let path = dir.join("bolt_live.yaml");
    std::fs::write(&path, workload(payload_offset)).expect("write workload");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nmbrs"));
    cmd.current_dir(&dir)
        .env("HOME", "/nonexistent")
        .env_remove("CARGO_MANIFEST_DIR")
        .arg("run")
        .arg(format!("workload={}", path.display()));
    for param in ["host", "port", "database", "username", "password"] {
        if let Some(value) = target.get(param) {
            cmd.arg(format!("{param}={value}"));
        }
    }
    let output = cmd.output().expect("nmbrs failed to start");
    let host = target.get("host").unwrap_or("localhost").to_string();
    (output, host)
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
#[ignore = "needs a Bolt server on localhost:7687 (or local/bolt_live.conf)"]
fn writes_read_back_and_traverse() {
    let (output, host) = run("pass", 0);
    assert!(
        output.status.success(),
        "bolt against {host}:\n{}",
        text(&output)
    );
}

#[test]
#[ignore = "needs a Bolt server on localhost:7687 (or local/bolt_live.conf)"]
fn a_read_that_finds_nothing_fails_verify() {
    // Every read looks for another row's payload, so no row matches.
    let (output, host) = run("fail", 1);
    let out = text(&output);
    // The run must fail in the read phase's verify, not earlier (a
    // workload that does not parse also exits non-zero).
    assert!(
        !output.status.success() && out.contains("validation_failed") && out.contains("read_row"),
        "a read with the wrong payload must fail verify against {host}:\n{out}"
    );
}
