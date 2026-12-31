// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! SRD-64 §2.0 and SRD-116 §6 — `nmbrs report … --clean`, end to end
//! against the real binary.
//!
//! A run renders a report of two tables and a plot. The report is then
//! changed: one table is dropped, and the plot is written `as` another
//! stem. A re-render with `--clean` leaves the directory holding what
//! the report now declares: the dropped table's files and section are
//! gone, the plot's old image and section are gone, and nothing nmbrs
//! did not render is touched.
//!
//! Everything runs in a sandbox under the redirected `TMPDIR`
//! (`target/test-tmp`): the working directory and the session
//! directory both.

use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

/// What both reports are a report of.
const RUN: &str = r#"
scenarios:
  default:
    - for: "depth in 10, 100"
      phases:
        - probe
phases:
  probe:
    adapter: stdout
    cycles: 200
    rate: 400
    ops:
      one:
        stmt: "probe"
"#;

/// Two tables and a plot.
const FIRST_REPORT: &str = r#"
report:
  figures: |
    table tally
      column cycles:
        query: max(max_over_time(cycles_total{phase="probe"}[30d])) by (depth)
        title: "probe: cycles run (count)"
    table stanzas
      column stanzas:
        query: max(max_over_time(stanzas_total{phase="probe"}[30d])) by (depth)
        title: "probe: stanzas run (count)"
    plot progress
      x1: max(max_over_time(stanzas_total{phase="probe"}[30d])) by (depth)
      y1: max(max_over_time(cycles_total{phase="probe"}[30d])) by (depth)
      label "Cycles run at each depth"
"#;

/// `stanzas` is gone, and `progress` is written under another stem.
const SECOND_REPORT: &str = r#"
report:
  figures: |
    table tally
      column cycles:
        query: max(max_over_time(cycles_total{phase="probe"}[30d])) by (depth)
        title: "probe: cycles run (count)"
    plot progress
      as depth_sweep
      x1: max(max_over_time(stanzas_total{phase="probe"}[30d])) by (depth)
      y1: max(max_over_time(cycles_total{phase="probe"}[30d])) by (depth)
      label "Cycles run at each depth"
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
            "nmbrs-report-clean-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).expect("create sandbox");
        std::fs::write(root.join("first.yaml"), format!("{RUN}{FIRST_REPORT}")).unwrap();
        std::fs::write(root.join("second.yaml"), format!("{RUN}{SECOND_REPORT}")).unwrap();
        Self { root }
    }

    fn session(&self) -> PathBuf {
        self.root.join("session")
    }

    fn has(&self, name: &str) -> bool {
        self.session().join(name).exists()
    }

    fn nmbrs(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_nmbrs"))
            .args(args)
            .arg("--session-path")
            .arg(self.session())
            .current_dir(&self.root)
            .env_remove("NMBRS_SESSION_PATH")
            .env_remove("NMBRS_REPORT_CLEAN")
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

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn clean_leaves_what_the_report_now_declares() {
    let sb = Sandbox::new("declares");
    let run = sb.nmbrs(&["run", "workload=first.yaml"]);
    assert!(run.status.success(), "{}", stderr(&run));
    for written in [
        "report_manifest.json",
        "tally_table.md",
        "stanzas_table.md",
        "stanzas_summary.md",
        "progress_plot.png",
    ] {
        assert!(sb.has(written), "the run's render wrote {written}");
    }
    // Something a person put beside the report.
    std::fs::write(sb.session().join("notes.md"), "mine").unwrap();
    let db_before = std::fs::metadata(sb.session().join("metrics.db"))
        .unwrap()
        .len();

    let render = sb.nmbrs(&["report", "all", "workload=second.yaml", "--clean"]);
    let said = stderr(&render);
    assert!(render.status.success(), "{said}");

    // The dropped table: its file, the run's summary of it, its section.
    assert!(!sb.has("stanzas_table.md"), "{said}");
    assert!(!sb.has("stanzas_summary.md"), "{said}");
    // The plot's image under its new stem, and not under the old one.
    assert!(sb.has("depth_sweep.png"), "{said}");
    assert!(!sb.has("progress_plot.png"), "{said}");
    // Each removal is listed.
    for listed in ["stanzas_table.md", "progress_plot.png", "section 'stanzas'"] {
        assert!(said.contains(listed), "missing `{listed}` in:\n{said}");
    }
    // What the report still declares, and what the run wrote for it.
    assert!(sb.has("tally_table.md") && sb.has("tally_summary.md"));

    let page = std::fs::read_to_string(sb.session().join("summary.md")).unwrap();
    assert!(page.contains("depth_sweep.png"), "{page}");
    assert!(!page.contains("progress_plot.png"), "{page}");
    assert!(!page.contains("stanzas run"), "{page}");
    assert!(page.contains("## Run Details"), "{page}");

    // Nothing nmbrs did not render.
    assert_eq!(
        std::fs::read_to_string(sb.session().join("notes.md")).unwrap(),
        "mine"
    );
    assert!(sb.has("session.log"));
    assert_eq!(
        std::fs::metadata(sb.session().join("metrics.db"))
            .unwrap()
            .len(),
        db_before
    );
}

#[test]
fn clean_is_refused_where_nothing_is_rendered() {
    let sb = Sandbox::new("listing");
    let run = sb.nmbrs(&["run", "workload=first.yaml"]);
    assert!(run.status.success(), "{}", stderr(&run));
    let listing = sb.nmbrs(&["report", "list", "--clean"]);
    assert_eq!(listing.status.code(), Some(2), "{}", stderr(&listing));
    assert!(
        stderr(&listing).contains("--clean applies to rendering"),
        "{}",
        stderr(&listing)
    );
    assert!(sb.has("stanzas_table.md"));
}
