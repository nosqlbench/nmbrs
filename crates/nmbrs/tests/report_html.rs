// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! SRD-116 §4 and §7 — `stat` items and the HTML document, end to end
//! against the real binary.
//!
//! The workload runs a probe at two depths in two lanes. Its report
//! opens with a row of stats, then a text, a keyed table and a plot,
//! and routes all of it `to: html, sessiondir`. What is held:
//!
//! - a row of stats is one section of the markdown page, a one-line
//!   table, and a stat with no value reads `n/a` and is said;
//! - the run writes `summary.html` beside `summary.md`: one file,
//!   nothing fetched, each item's section in the report's order, stats
//!   as tiles, the table with its numbers marked, the chart as a
//!   drawing with a target and a table row for each point, and steps
//!   for a light page and a dark one;
//! - the same session gives the same bytes, from the run and from
//!   `nmbrs report all --to html`, which leaves the markdown alone;
//! - a render of part of the report leaves the document as it was and
//!   says which command writes it;
//! - a stat is selected by its own name, and renders its row;
//! - a row split by a view is a section for each of the view's values,
//!   in the page and in the document;
//! - `--clean` removes the document of a report that no longer routes
//!   to it;
//! - a palette with one set of steps is refused for the document, and
//!   a stat whose query yields several series is refused, by name.
//!
//! Everything runs in a sandbox under the redirected `TMPDIR`
//! (`target/test-tmp`): the working directory and the session
//! directory both.

use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

/// What every report here is a report of.
const RUN: &str = r#"
scenarios:
  default:
    - for: "depth in 10, 100"
      anchor: sweep
      phases:
        - for: "lane in a, b"
          phases:
            - probe
phases:
  probe:
    adapter: stdout
    cycles: "{depth}"
    rate: 1000
    ops:
      one:
        stmt: "probe"
"#;

const REPORT: &str = r#"
report:
  document:
    title: "Depth & reach"
    subtitle: "two lanes at two depths"
    frame: minimal
    headings: plain
  defaults:
    to: html, sessiondir
  headline: |
    stat most:
      query: max(max_over_time(cycles_total{phase="probe"}[30d]))
      title: Most cycles in one probe
      unit: cycles
      precision: 0
      note: the deepest probe
    stat least:
      query: min(max_over_time(cycles_total{phase="probe"}[30d]))
      title: Fewest cycles in one probe
      unit: cycles
      precision: 0
    stat absent:
      query: max(max_over_time(no_such_series[30d]))
      title: Never recorded
  figures: |
    text intro label "What was run":
      A probe at each **depth**. Raw <b>html</b> is text.
    table tally
      label "Cycles run at each depth"
      group_by: @sweep
      column cycles:
        query: max(max_over_time(cycles_total[30d]))
        title: "probe: cycles run"
        unit: cycles
        note: the most either lane ran
    plot curve
      label "Cycles run at each depth, by lane"
      with-table: true
      series: lane
      x: depth
      y1: max(max_over_time(cycles_total{phase="probe"}[30d])) by (lane, depth)
  detail: |
    defaults split_by=@sweep
    stat at_depth label "At one depth":
      query: max(max_over_time(cycles_total{phase="probe"}[30d]))
      title: Cycles run
      unit: cycles
"#;

/// A plot in a palette chosen for a white background, routed to the
/// document, and a stat whose query yields a series for each probe.
const REFUSED: &str = r#"
report:
  figures: |
    plot curve
      to html, sessiondir
      palette=wong
      series: lane
      x: depth
      y1: max(max_over_time(cycles_total{phase="probe"}[30d])) by (lane, depth)
    stat several:
      query: max_over_time(cycles_total{phase="probe"}[30d])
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
            "nmbrs-report-html-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).expect("create sandbox");
        // The same report, routed to the page alone.
        let plain = REPORT.replace("to: html, sessiondir", "to: sessiondir");
        assert_ne!(plain, REPORT);
        for (file, report) in [
            ("page.yaml", REPORT),
            ("plain.yaml", plain.as_str()),
            ("refused.yaml", REFUSED),
        ] {
            std::fs::write(root.join(file), format!("{RUN}{report}")).unwrap();
        }
        Self { root }
    }

    fn session(&self) -> PathBuf {
        self.root.join("session")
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
            .env_remove("NMBRS_STRICT")
            .stdin(Stdio::null())
            .output()
            .expect("spawn nmbrs")
    }

    /// Run a workload, whose report the run renders when it ends.
    fn run(&self, workload: &str) -> Output {
        let run = self.nmbrs(&["run", &format!("workload={workload}")]);
        assert!(run.status.success(), "{}", stderr(&run));
        run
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

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The part of a page from one of its anchors to the next.
fn section<'a>(page: &'a str, open: &str, next: &str) -> &'a str {
    let from = page
        .find(open)
        .unwrap_or_else(|| panic!("no `{open}` in:\n{page}"));
    let rest = &page[from + open.len()..];
    &rest[..rest.find(next).unwrap_or(rest.len())]
}

/// Where each of `needles` first stands in `text`, which must be in
/// the order given.
fn in_order(text: &str, needles: &[&str]) {
    let mut last = 0usize;
    for needle in needles {
        let at = text.find(needle).unwrap_or_else(|| panic!("no `{needle}`"));
        assert!(at >= last, "`{needle}` is out of order");
        last = at;
    }
}

#[test]
fn a_run_writes_the_page_and_the_document_its_report_routes_to() {
    let sb = Sandbox::new("run");
    let run = sb.run("page.yaml");
    let said = stderr(&run);
    assert!(said.contains("; 0 failure(s)"), "{said}");
    // A run's output is its ops' output: nothing of the report is in
    // it, a plot's companion table included.
    let printed = stdout(&run);
    assert!(
        !printed.contains('|') && !printed.contains("cycles"),
        "the report reached the run's output:\n{printed}"
    );
    assert!(
        said.contains("stat 'absent': its query yielded no series; it reads `n/a`"),
        "{said}"
    );

    // The markdown page: the row of stats is one section, headed by
    // its group, and is the one-line table its stats are as columns.
    let page = sb.read("summary.md");
    let row = section(&page, "<a id=\"most\"></a>", "<a id=");
    assert!(row.contains("## Headline\n"), "{row}");
    let lines: Vec<&str> = row.lines().filter(|l| l.starts_with('|')).collect();
    assert_eq!(lines.len(), 3, "{row}");
    let cells = |line: &str| -> Vec<String> {
        line.trim_matches('|')
            .split('|')
            .map(|c| c.trim().to_string())
            .collect()
    };
    assert_eq!(
        cells(lines[0]),
        [
            "Most cycles in one probe (cycles)<br>the deepest probe",
            "Fewest cycles in one probe (cycles)",
            "Never recorded"
        ]
    );
    assert_eq!(cells(lines[2]), ["100", "10", "n/a"]);
    // A row has no file of its own.
    assert!(!sb.session().join("most_table.md").exists());

    // The document: one file beside the page.
    let doc = sb.read("summary.html");
    assert!(doc.starts_with("<!DOCTYPE html>"));
    assert!(doc.contains("<title>Depth &amp; reach</title>"));
    assert!(doc.contains("<p class=\"subtitle\">two lanes at two depths</p>"));
    in_order(
        &doc,
        &[
            "<section id=\"most\">",
            "<section id=\"intro\">",
            "<section id=\"tally\">",
            "<section id=\"curve_plot\">",
            // A plot's companion table goes where the plot goes.
            "<section id=\"curve_table\">",
            // A row split by a view: once for each of its values.
            "<section id=\"at_depth__depth_10\">",
            "<section id=\"at_depth__depth_100\">",
            // `frame: minimal` puts Run Details last.
            "<section id=\"run_details\">",
        ],
    );
    for fetched in ["<link", "src=", "@import", "url(", "http://", "https://"] {
        // The drawing's own namespace is a name, not a fetch.
        let held = doc.replace("xmlns=\"http://www.w3.org/2000/svg\"", "");
        assert!(!held.contains(fetched), "the document holds `{fetched}`");
    }
    assert!(doc.contains("@media (prefers-color-scheme: dark)"));

    // Stats are tiles: the title, the value with its unit, the note.
    let tiles = section(&doc, "<section id=\"most\">", "</section>");
    assert!(tiles.contains("<h2>Headline</h2>"), "{tiles}");
    assert!(
        tiles.contains(
            "<div class=\"label\">Most cycles in one probe</div><div class=\"value\">100\
             <span class=\"unit\">cycles</span></div><div class=\"note\">the deepest probe</div>"
        ),
        "{tiles}"
    );
    assert!(
        tiles.contains("<div class=\"value\">10<span class=\"unit\">cycles</span></div>"),
        "{tiles}"
    );
    assert!(tiles.contains("<div class=\"value\">n/a</div>"), "{tiles}");

    // A split row is restricted to its value, in both forms.
    for (depth, cycles) in [("10", "10"), ("100", "100")] {
        let anchor = format!("at_depth__depth_{depth}");
        let md = section(&page, &format!("<a id=\"{anchor}\"></a>"), "<a id=");
        assert!(
            md.contains(&format!("## At one depth: depth={depth}\n")),
            "{md}"
        );
        assert!(md.contains(&format!("| {cycles:>19} |")), "{md}");
        let tile = section(&doc, &format!("<section id=\"{anchor}\">"), "</section>");
        assert!(
            tile.contains(&format!("<h2>At one depth: depth={depth}</h2>"))
                && tile.contains(&format!(
                    "<div class=\"value\">{cycles}<span class=\"unit\">cycles</span></div>"
                )),
            "{tile}"
        );
    }

    // Prose is markdown, and its raw HTML is text.
    let intro = section(&doc, "<section id=\"intro\">", "</section>");
    assert!(intro.contains("<strong>depth</strong>"), "{intro}");
    assert!(intro.contains("&lt;b&gt;html&lt;/b&gt;"), "{intro}");

    // The table: a label column, and a value column marked as numbers,
    // its unit and its note in the heading.
    let table = section(&doc, "<section id=\"tally\">", "</section>");
    assert!(
        table.contains(
            "<th>depth</th><th class=\"n\">probe: cycles run <span class=\"unit\">(cycles)</span>\
             <span class=\"note\">the most either lane ran</span></th>"
        ),
        "{table}"
    );
    assert!(
        table.contains("<tr><td>10</td><td class=\"n\">10</td></tr>")
            && table.contains("<tr><td>100</td><td class=\"n\">100</td></tr>"),
        "{table}"
    );

    // The chart: a drawing in the document, named, with a target and
    // a table row for each of its four points.
    let chart = section(&doc, "<section id=\"curve_plot\">", "</section>");
    assert!(
        chart.contains("<svg role=\"img\" aria-label=\"Cycles run at each depth, by lane\""),
        "the chart is not an inline drawing"
    );
    assert_eq!(chart.matches("r=\"12\" tabindex=\"0\" data-s=").count(), 4);
    assert!(
        chart.contains("data-s=\"lane=a\" data-x=\"100\" data-y=\"100\""),
        "no target tells lane a at depth 100"
    );
    assert_eq!(chart.matches("<tr><td><svg class=\"swatch\"").count(), 4);
    // Drawn in the palette that has a step for each theme: the first
    // series is its first light step, which a rule gives the dark one.
    assert!(chart.contains("stroke=\"#257DE0\""));
    assert!(doc.contains(".chart [stroke=\"#257DE0\"]{stroke:var(--s1)}"));
    // The image of the markdown page is still written, on white.
    assert!(sb.session().join("curve_plot.png").exists());
    assert!(page.contains("![curve_plot](curve_plot.png)"));
}

#[test]
fn the_same_session_gives_the_same_document() {
    let sb = Sandbox::new("again");
    sb.run("page.yaml");
    let from_run = sb.read("summary.html");
    let page = sb.read("summary.md");

    // Written again from the session, to the document alone.
    let again = sb.nmbrs(&["report", "all", "--to", "html"]);
    assert!(again.status.success(), "{}", stderr(&again));
    assert_eq!(sb.read("summary.html"), from_run);
    assert_eq!(sb.read("summary.md"), page, "`--to html` rewrote the page");
    assert_eq!(stdout(&again), "", "`--to html` printed a console form");

    // An explicit render of the whole report keeps the document beside
    // the page it rewrites, since the items route there.
    std::fs::write(sb.session().join("summary.html"), "stale").unwrap();
    let whole = sb.nmbrs(&["report", "all"]);
    assert!(whole.status.success(), "{}", stderr(&whole));
    assert_eq!(sb.read("summary.html"), from_run);
}

#[test]
fn a_render_of_part_of_the_report_leaves_the_document_as_it_was() {
    let sb = Sandbox::new("part");
    sb.run("page.yaml");
    let from_run = sb.read("summary.html");

    // A stat is selected by its own name, and its row is rendered.
    let row = sb.nmbrs(&["report", "stat", "least"]);
    let said = stderr(&row);
    assert!(row.status.success(), "{said}");
    let shown = stdout(&row);
    assert!(
        shown.contains("100") && shown.contains("n/a"),
        "the row was not printed:\n{shown}"
    );
    assert!(
        said.contains("The document is as it was")
            && said.contains("`nmbrs report all --to html` writes it again"),
        "{said}"
    );
    assert_eq!(sb.read("summary.html"), from_run);

    // The listing names the row, the stats in it, and what it is not.
    let list = sb.nmbrs(&["report", "list"]);
    let listing = stdout(&list);
    let line = listing
        .lines()
        .find(|l| l.contains(" most "))
        .unwrap_or_else(|| panic!("no row in:\n{listing}"));
    assert!(line.contains("S —") && line.contains("stat"), "{line}");
    assert!(
        line.contains("\"Headline\" — most, least, absent"),
        "{line}"
    );
    assert!(listing.contains("2 figure(s)"), "{listing}");
    assert!(listing.contains("2 row(s) of stats"), "{listing}");
    let split = listing
        .lines()
        .find(|l| l.contains(" at_depth "))
        .unwrap_or_else(|| panic!("no split row in:\n{listing}"));
    assert!(split.contains("one for each depth"), "{split}");
}

#[test]
fn a_clean_render_removes_the_document_of_a_report_that_no_longer_routes_to_it() {
    let sb = Sandbox::new("clean");
    sb.run("page.yaml");
    assert!(sb.session().join("summary.html").exists());

    // Rendered without `--clean`, what the report no longer writes stays.
    let kept = sb.nmbrs(&["report", "all", "workload=plain.yaml"]);
    assert!(kept.status.success(), "{}", stderr(&kept));
    assert!(sb.session().join("summary.html").exists());

    let cleaned = sb.nmbrs(&["report", "all", "workload=plain.yaml", "--clean"]);
    let said = stderr(&cleaned);
    assert!(cleaned.status.success(), "{said}");
    assert!(!sb.session().join("summary.html").exists(), "{said}");
    assert!(
        said.contains("--clean removed") && said.contains("summary.html"),
        "{said}"
    );
    // The page is the report's still.
    assert!(sb.read("summary.md").contains("## Headline\n"));
}

#[test]
fn what_cannot_be_drawn_is_refused_by_name() {
    let sb = Sandbox::new("refused");
    sb.run("refused.yaml");

    let all = sb.nmbrs(&["report", "all"]);
    let said = stderr(&all);
    assert!(!all.status.success(), "{said}");
    // A palette chosen for a white page, on a plot bound for a document
    // that follows its reader's theme.
    assert!(
        said.contains("palette `wong` has one set of steps")
            && said.contains("`palette=light_dark` has a step for each"),
        "{said}"
    );
    // A stat is one number.
    assert!(
        said.contains("stat 'several'")
            && said.contains("yields 4 series, and a stat is one number"),
        "{said}"
    );
    assert!(
        said.contains("lane=\"a\"") && said.contains("depth=\"100\""),
        "{said}"
    );
}
