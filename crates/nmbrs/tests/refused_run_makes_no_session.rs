// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! SRD-45, "A run that is refused before it starts makes no session",
//! end to end against the real binary.
//!
//! A single run loads its workload before it creates its session. A
//! workload refused there leaves no directory behind, so the session
//! path it named is free for the mended workload under the default
//! reuse policy. What the load logged is in the session's log all the
//! same, ahead of the session's own first line.
//!
//! Everything runs in a sandbox under the redirected `TMPDIR`
//! (`target/test-tmp`): the working directory and the session
//! directory both.

use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

/// An op reads `{nothere}`, which nothing binds.
const REFUSED: &str = r#"
bindings: |
  input turn: u64
  twice := turn * 2
ops:
  one:
    stmt: "v={twice} w={nothere}"
"#;

/// The same workload with the stray name removed.
const MENDED: &str = r#"
bindings: |
  input turn: u64
  twice := turn * 2
ops:
  one:
    stmt: "v={twice}"
"#;

/// A directory of this test's own, removed on drop.
struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "nmbrs-refused-run-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).expect("create sandbox");
        Self { root }
    }

    fn session(&self) -> PathBuf {
        self.root.join("session")
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.root.join(name), text).expect("write workload");
    }

    /// Run `nmbrs run` on `workload` at this sandbox's session path.
    fn run(&self, workload: &str, more: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_nmbrs"))
            .arg("run")
            .arg(format!("workload={workload}"))
            .arg("cycles=3")
            .args(more)
            .arg("--session-path")
            .arg(self.session())
            .current_dir(&self.root)
            .env_remove("NMBRS_SESSION_PATH")
            .stdin(Stdio::null())
            .output()
            .expect("spawn nmbrs")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn a_workload_refused_when_it_loads_leaves_no_session_directory() {
    let sb = Sandbox::new("refused");
    sb.write("refused.yaml", REFUSED);
    sb.write("mended.yaml", MENDED);

    let refused = sb.run("refused.yaml", &[]);
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success(), "the run must be refused");
    assert!(stderr.contains("`{nothere}`"), "{stderr}");
    assert!(
        stderr.contains("refused before its session was made"),
        "the closing lines must not name a directory that does not exist:\n{stderr}"
    );
    assert!(
        !sb.session().exists(),
        "a refused workload must leave no session directory"
    );

    // The same path, under the default reuse policy, with no cleanup between.
    let mended = sb.run("mended.yaml", &[]);
    let stderr = String::from_utf8_lossy(&mended.stderr);
    assert!(mended.status.success(), "{stderr}");
    assert!(sb.session().join("metrics.db").exists());
}

#[test]
fn what_the_load_logged_is_first_in_the_sessions_log() {
    let sb = Sandbox::new("held");
    sb.write("mended.yaml", MENDED);

    let out = sb.run("mended.yaml", &["force_retry_failed=true"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let log = std::fs::read_to_string(sb.session().join("session.log")).expect("session.log");
    let from_the_load = log
        .lines()
        .position(|l| l.contains("--force-retry-failed"))
        .expect("the line the load logged is in session.log");
    let the_sessions_own = log
        .lines()
        .position(|l| l.contains("INF session: "))
        .expect("the session's first line");
    assert!(from_the_load < the_sessions_own, "{log}");
}
