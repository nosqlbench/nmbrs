// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! SRD-113 §"Anchor views in explicit reports" — a report whose items
//! take the workload's views, end to end against the real binary.
//!
//! The workload sweeps two `for` nodes, each an anchor, and runs one
//! phase outside both. Its report keys a table and a plot by a view,
//! splits a table and a plot by one, and sets both at each level of
//! the cascade. What is held:
//!
//! - a keyed table has a row for each value of the view, and the phase
//!   outside it under an empty key, which the report says;
//! - a split item has a section and files for each tuple, a heading
//!   that names the tuple, and a value in its label computed for it;
//! - the page a session renders is the page its workload renders;
//! - a stored item rendered by name is keyed by its view, and a split
//!   one is refused with the command that renders it;
//! - a view no scenario node declares refuses the run before a
//!   session exists;
//! - `--clean` removes the renderings of a split that is gone.
//!
//! Everything runs in a sandbox under the redirected `TMPDIR`
//! (`target/test-tmp`): the working directory and the session
//! directory both.

use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

/// What every report here is a report of: `warm` once, then `probe`
/// for each depth and lane.
const RUN: &str = r#"
scenarios:
  default:
    - warm
    - for: "depth in 10, 100"
      anchor: sweep
      phases:
        - for: "lane in a, b"
          anchor: lanes
          phases:
            - probe
phases:
  warm:
    adapter: stdout
    cycles: 50
    rate: 400
    ops:
      one:
        stmt: "warm"
  probe:
    adapter: stdout
    cycles: "{depth}"
    rate: 400
    ops:
      one:
        stmt: "probe"
"#;

/// Views at each level: the workload's `group_by`, an item's `series`
/// and `split_by`, and a group's `split_by`.
const REPORT: &str = r#"
report:
  defaults:
    group_by: "@sweep"
  figures: |
    table tally
      label "Cycles run at each depth"
      column cycles:
        query: max(max_over_time(cycles_total[30d]))
        title: "all phases: cycles run (count)"
    plot curve
      label "Cycles run in each lane"
      series: @sweep
      with-table: true
      x: lane
      y1: max(max_over_time(cycles_total{phase="probe"}[30d])) by (lane)
    plot each
      label "Stanzas against cycles"
      split_by: @lanes
      x1: max(max_over_time(stanzas_total[30d])) by (depth)
      y1: max(max_over_time(cycles_total[30d])) by (depth)
  detail: |
    defaults split_by=@sweep
    text note label "About the detail":
      One table for each depth of the sweep.
    table by_lane
      label "Cycles run in each lane ([[ max(max_over_time(cycles_total{phase="probe"}[30d])) ]] at most)"
      group_by: lane
      column cycles:
        query: max(max_over_time(cycles_total{phase="probe"}[30d])) by (lane)
        title: "probe: cycles run (count)"
"#;

/// The same report with the `detail` group no longer split.
const UNSPLIT: &str = r#"
report:
  defaults:
    group_by: "@sweep"
  figures: |
    table tally
      label "Cycles run at each depth"
      column cycles:
        query: max(max_over_time(cycles_total[30d]))
        title: "all phases: cycles run (count)"
  detail: |
    table by_lane
      label "Cycles run in each lane"
      group_by: lane
      column cycles:
        query: max(max_over_time(cycles_total{phase="probe"}[30d])) by (lane)
        title: "probe: cycles run (count)"
"#;

/// A report that names a view no scenario node declares.
const UNKNOWN: &str = r#"
report:
  figures: |
    table tally
      group_by: @nowhere
      column cycles:
        query: max(max_over_time(cycles_total[30d]))
        title: "all phases: cycles run (count)"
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
            "nmbrs-report-views-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).expect("create sandbox");
        for (file, report) in [
            ("views.yaml", REPORT),
            ("unsplit.yaml", UNSPLIT),
            ("unknown.yaml", UNKNOWN),
        ] {
            std::fs::write(root.join(file), format!("{RUN}{report}")).unwrap();
        }
        Self { root }
    }

    fn session(&self) -> PathBuf {
        self.root.join("session")
    }

    fn has(&self, name: &str) -> bool {
        self.session().join(name).exists()
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.session().join(name))
            .unwrap_or_else(|e| panic!("read {name}: {e}"))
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

    /// Run the workload, whose report the run renders from the session
    /// when it ends.
    fn run(&self) -> String {
        let run = self.nmbrs(&["run", "workload=views.yaml"]);
        let said = stderr(&run);
        assert!(run.status.success(), "{said}");
        assert!(said.contains("; 0 failure(s)"), "{said}");
        said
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

/// The cells of a markdown table's body rows.
fn rows(table: &str) -> Vec<Vec<String>> {
    table
        .lines()
        .filter(|l| l.starts_with('|'))
        .skip(2)
        .map(|l| {
            l.trim_matches('|')
                .split('|')
                .map(|c| c.trim().to_string())
                .collect()
        })
        .collect()
}

/// The heading row of a markdown table.
fn heading(table: &str) -> Vec<String> {
    table
        .lines()
        .find(|l| l.starts_with('|'))
        .map(|l| {
            l.trim_matches('|')
                .split('|')
                .map(|c| c.trim().to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn cells(of: &[&[&str]]) -> Vec<Vec<String>> {
    of.iter()
        .map(|row| row.iter().map(|c| c.to_string()).collect())
        .collect()
}

#[test]
fn items_under_views_are_keyed_and_split() {
    let sb = Sandbox::new("render");
    let said = sb.run();

    // Keyed by the workload's `group_by`: a row for each depth, and
    // the phase outside the sweep under an empty key.
    let tally = sb.read("tally_table.md");
    assert_eq!(heading(&tally)[0], "depth", "{tally}");
    assert_eq!(
        rows(&tally),
        cells(&[&["", "50"], &["10", "10"], &["100", "100"]]),
        "{tally}"
    );
    assert!(
        said.contains("table 'tally' is keyed by `depth`, and phase `warm` ran outside the view"),
        "{said}"
    );

    // A plot's `series` view keys its companion table as it keys its
    // series.
    assert!(sb.has("curve_plot.png"));
    assert_eq!(
        rows(&sb.read("curve_table.md")),
        cells(&[
            &["10", "a", "10"],
            &["10", "b", "10"],
            &["100", "a", "100"],
            &["100", "b", "100"],
        ])
    );

    // Split by the group's `split_by`: a file for each depth and none
    // for the item unsplit. The depth is one value in each, and is not
    // a column, though the workload keys every table by it.
    assert!(!sb.has("by_lane_table.md"));
    for (depth, cycles) in [("10", "10"), ("100", "100")] {
        let table = sb.read(&format!("by_lane__depth_{depth}_table.md"));
        assert_eq!(heading(&table)[0], "lane", "{table}");
        assert_eq!(
            rows(&table),
            cells(&[&["a", cycles], &["b", cycles]]),
            "{table}"
        );
    }

    // A plot split by its own `split_by`: an image for each lane, and
    // one under the item's own name for the phase outside the view.
    for image in [
        "each_plot.png",
        "each__lane_a_plot.png",
        "each__lane_b_plot.png",
    ] {
        assert!(sb.has(image), "{image}\n{said}");
    }
    assert!(
        said.contains("plot 'each' is split by `lane`, and phase `warm` ran outside the view"),
        "{said}"
    );

    // The page: a section for each rendering, headed with its tuple,
    // the value in the label computed for it.
    let page = sb.read("summary.md");
    for wanted in [
        "<a id=\"by_lane__depth_10\"></a>",
        "Cycles run in each lane (10 at most): depth=10 (table)",
        "Cycles run in each lane (100 at most): depth=100 (table)",
        "Stanzas against cycles (plot)",
        "Stanzas against cycles: lane=a (plot)",
        "Stanzas against cycles: lane=b (plot)",
        "![each__lane_b_plot](each__lane_b_plot.png)",
    ] {
        assert!(page.contains(wanted), "missing `{wanted}` in:\n{page}");
    }
    // A text block takes no view: it is there once.
    assert_eq!(page.matches("About the detail").count(), 1, "{page}");
    assert_eq!(
        page.matches("One table for each depth of the sweep.")
            .count(),
        1
    );

    // The same report rendered from the workload is the same page and
    // the same tables.
    let from_session = [
        page,
        sb.read("tally_table.md"),
        sb.read("by_lane__depth_100_table.md"),
    ];
    let again = sb.nmbrs(&["report", "all", "workload=views.yaml"]);
    assert!(again.status.success(), "{}", stderr(&again));
    assert_eq!(
        from_session,
        [
            sb.read("summary.md"),
            sb.read("tally_table.md"),
            sb.read("by_lane__depth_100_table.md"),
        ]
    );
}

#[test]
fn a_stored_item_by_name_is_keyed_and_a_split_one_is_refused() {
    let sb = Sandbox::new("by-name");
    sb.run();

    // The session alone knows what `@sweep` stands for.
    let list = sb.nmbrs(&["report", "list"]);
    let listed = String::from_utf8_lossy(&list.stdout).into_owned();
    assert!(listed.contains("keyed by depth"), "{listed}");
    assert!(listed.contains("one for each depth"), "{listed}");
    assert!(listed.contains("by_lane__depth_*_table.md"), "{listed}");

    // By name, the table is keyed as the report keys it. The command
    // writes it beside the session, as it writes any table by name.
    let tally = sb.nmbrs(&["report", "table", "--name", "tally"]);
    assert!(tally.status.success(), "{}", stderr(&tally));
    let written = sb.read("tally_summary.md");
    assert_eq!(heading(&written)[0], "depth", "{written}");
    assert_eq!(
        rows(&written),
        cells(&[&["", "50"], &["10", "10"], &["100", "100"]]),
        "{written}"
    );

    let curve = sb.nmbrs(&["report", "plot", "--name", "curve"]);
    let said = stderr(&curve);
    assert!(curve.status.success(), "{said}");
    assert!(said.contains("(2 series, 4 points)"), "{said}");

    for (kind, name) in [("table", "by_lane"), ("plot", "each")] {
        let refused = sb.nmbrs(&["report", kind, "--name", name]);
        let said = stderr(&refused);
        assert!(!refused.status.success(), "{said}");
        assert!(
            said.contains(&format!("`nmbrs report {name}` renders them")),
            "{said}"
        );
    }

    // And `nmbrs report <name>` does.
    let each = sb.nmbrs(&["report", "each"]);
    let said = stderr(&each);
    assert!(each.status.success(), "{said}");
    assert!(said.contains("each__lane_a_plot.png"), "{said}");
}

#[test]
fn a_view_no_node_declares_refuses_the_run_before_a_session_exists() {
    let sb = Sandbox::new("unknown");
    let run = sb.nmbrs(&["run", "workload=unknown.yaml"]);
    let said = stderr(&run);
    assert!(!run.status.success(), "{said}");
    assert!(said.contains("@nowhere"), "{said}");
    // The views there are.
    assert!(said.contains("sweep") && said.contains("lanes"), "{said}");
    assert!(!sb.session().exists(), "a refused run made a session");
}

#[test]
fn clean_removes_the_renderings_of_a_split_that_is_gone() {
    let sb = Sandbox::new("clean");
    sb.run();
    assert!(sb.has("by_lane__depth_10_table.md"));

    let render = sb.nmbrs(&["report", "all", "workload=unsplit.yaml", "--clean"]);
    let said = stderr(&render);
    assert!(render.status.success(), "{said}");

    // The table unsplit, keyed by the depth it was split by.
    let table = sb.read("by_lane_table.md");
    assert_eq!(heading(&table)[..2], ["depth", "lane"], "{table}");
    assert_eq!(rows(&table).len(), 4, "{table}");
    // Its renderings, and the items the report no longer declares.
    for gone in [
        "by_lane__depth_10_table.md",
        "by_lane__depth_100_table.md",
        "curve_plot.png",
        "curve_table.md",
        "each_plot.png",
        "each__lane_a_plot.png",
        "each__lane_b_plot.png",
    ] {
        assert!(!sb.has(gone), "{gone} is still there\n{said}");
    }
    let page = sb.read("summary.md");
    for gone in ["by_lane__depth_10", "each__lane_a_plot", "depth=10"] {
        assert!(!page.contains(gone), "`{gone}` is still in:\n{page}");
    }
    assert!(page.contains("<a id=\"by_lane\"></a>"), "{page}");
    assert!(page.contains("Cycles run at each depth"), "{page}");
}
