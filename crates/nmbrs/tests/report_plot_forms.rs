// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! SRD-116 §5 — the plot forms, end to end against the real binary.
//!
//! One run renders a report whose plots use each form: a label as a
//! categorical x axis in a written order, bars at each category, an
//! axis displayed in a time unit, several queries on one axis, and a
//! phase time read beside the session's own series. The images are
//! written as SVG, so the text a reader sees (the titles, the ticks,
//! the legend) is text this test reads.
//!
//! A second report holds plots that are refused, each for what it
//! writes for the other kind of axis.
//!
//! Everything runs in a sandbox under the redirected `TMPDIR`
//! (`target/test-tmp`): the working directory and the session
//! directory both.

use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

/// Three tiers, each run at two sizes.
const RUN: &str = r#"
scenarios:
  default:
    - for: "tier in small, medium, large"
      phases:
        - for: "size in 100, 300"
          phases:
            - probe
phases:
  probe:
    adapter: stdout
    cycles: "{size}"
    rate: 600
    ops:
      one:
        stmt: "probe"
"#;

const DRAWN: &str = r#"
report:
  figures: |
    plot by_tier
      as by_tier.svg
      label "A label as the x axis"
      x: tier
      y1: max(max_over_time(cycles_total{phase="probe"}[30d])) by (tier, size)
      x-order: [small, medium]
    plot bars
      as bars.svg
      label "Bars at each category"
      kind: bar
      x: tier
      y1: max(phase_duration_ns{phase="probe"}) by (tier, size)
      y1-unit: ms
    plot lines
      as lines.svg
      label "Several queries on one axis"
      x1: max(max_over_time(cycles_total{phase="probe"}[30d])) by (tier, size)
      y1: max(max_over_time(stanzas_total{phase="probe"}[30d])) by (tier, size)
      y1: max(max_over_time(cycles_total{phase="probe"}[30d])) by (tier, size) / 2
      y2: max(phase_duration_ns{phase="probe"}) by (tier, size)
      y2-unit: s
      y2-side: right
      y-legends: ["stanzas [tier]", "half the cycles [tier]", "phase time [tier]"]
      series: tier
    plot no_rail
      as no_rail.svg
      label "An axis drawn in another's range"
      x: tier
      y1: max(max_over_time(cycles_total{phase="probe"}[30d])) by (tier)
      y2: max(phase_duration_ns{phase="probe"}) by (tier)
      y2-unit: ms
"#;

const REFUSED: &str = r#"
report:
  figures: |
    plot bars_on_numbers
      kind: bar
      x: size
      y1: max(max_over_time(cycles_total{phase="probe"}[30d])) by (size)
    plot order_for_numbers
      x: size
      y1: max(max_over_time(cycles_total{phase="probe"}[30d])) by (size)
      x-order: [300, 100]
    plot ticks_on_categories
      x: tier
      y1: max(max_over_time(cycles_total{phase="probe"}[30d])) by (tier)
      x-ticks: 1, 2, 3
    plot bars_on_a_log_axis
      kind: bar
      x: tier
      y1: max(max_over_time(cycles_total{phase="probe"}[30d])) by (tier)
      y1-scale: log
    plot a_time_unit_on_a_count
      x: tier
      y1: max(max_over_time(cycles_total{phase="probe"}[30d])) by (tier)
      y1-unit: ms
    plot grouped_differently
      x1: max(max_over_time(cycles_total{phase="probe"}[30d])) by (tier, size)
      y1: max(max_over_time(stanzas_total{phase="probe"}[30d])) by (tier, size)
      y2: max(max_over_time(stanzas_total{phase="probe"}[30d])) by (phase)
"#;

/// A directory of this test's own, removed on drop.
struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "nmbrs-report-plot-forms-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).expect("create sandbox");
        std::fs::write(root.join("drawn.yaml"), format!("{RUN}{DRAWN}")).unwrap();
        std::fs::write(root.join("refused.yaml"), format!("{RUN}{REFUSED}")).unwrap();
        Self { root }
    }

    fn session(&self) -> PathBuf {
        self.root.join("session")
    }

    /// The text of an image the report wrote.
    fn svg(&self, name: &str) -> String {
        let path = self.session().join(name);
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
    }

    fn nmbrs(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_nmbrs"))
            .args(args)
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

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// The text of each `<text>` element of an SVG image, in the order
/// the image holds them.
fn texts(svg: &str) -> Vec<String> {
    svg.split("<text")
        .skip(1)
        .filter_map(|rest| {
            let body = rest.split_once('>')?.1;
            Some(body.split_once("</text>")?.0.trim().to_string())
        })
        .collect()
}

/// Where `word` stands among `texts`.
fn place(texts: &[String], word: &str) -> usize {
    texts
        .iter()
        .position(|t| t == word)
        .unwrap_or_else(|| panic!("the image does not say `{word}`: {texts:?}"))
}

#[test]
fn the_plot_forms_draw_what_they_declare() {
    let sb = Sandbox::new();
    let run = sb.nmbrs(&["run", "workload=drawn.yaml"]);
    let said = stderr(&run);
    assert!(run.status.success(), "{said}");
    assert!(said.contains("rendered 4 item(s); 0 failure(s)"), "{said}");

    // A label as the x axis: the values listed come first, in the
    // order listed, and the rest follow. Natural order alone would
    // put `large` first.
    let by_tier = texts(&sb.svg("by_tier.svg"));
    let (small, medium, large) = (
        place(&by_tier, "small"),
        place(&by_tier, "medium"),
        place(&by_tier, "large"),
    );
    assert!(small < medium && medium < large, "{by_tier:?}");
    // The axis is titled by the label and by the family the query
    // reads, never by the expression.
    place(&by_tier, "tier");
    place(&by_tier, "cycles total");
    assert!(
        by_tier.iter().all(|t| !t.contains("max_over_time")),
        "{by_tier:?}"
    );

    // Bars: no order written, so the categories stand in natural
    // order; the axis is in milliseconds and says so once, without the
    // unit the family's name states.
    let bars_svg = sb.svg("bars.svg");
    let bars = texts(&bars_svg);
    assert!(
        place(&bars, "large") < place(&bars, "medium")
            && place(&bars, "medium") < place(&bars, "small"),
        "{bars:?}"
    );
    place(&bars, "phase duration (ms)");
    // Each bar stands on zero, which the axis therefore shows.
    place(&bars, "0");
    // Six bars and two legend swatches more than a line plot's frame.
    let frame = sb.svg("by_tier.svg").matches("<rect").count();
    assert_eq!(bars_svg.matches("<rect").count(), frame + 8, "{bars:?}");
    assert_eq!(
        bars_svg.matches("<circle").count(),
        0,
        "bars carry no markers"
    );
    // A phase of a few hundred cycles at 600 a second lasts under a
    // second: in milliseconds no tick reaches the millions that
    // nanoseconds would.
    let ticks: Vec<f64> = bars.iter().filter_map(|t| t.parse::<f64>().ok()).collect();
    assert!(
        ticks.iter().all(|t| *t < 10_000.0) && ticks.iter().any(|t| *t >= 100.0),
        "{bars:?}"
    );

    // Several queries against one x: two on axis 1, and a phase time,
    // which the session's own store does not hold, on axis 2.
    let lines = texts(&sb.svg("lines.svg"));
    for legend in [
        "stanzas small",
        "half the cycles medium",
        "phase time large",
    ] {
        place(&lines, legend);
    }
    // Axis 2 is on the right rail, whose title states its unit.
    place(&lines, "phase duration (s)");
    assert!(
        said.contains("lines.svg (3 series, 6 points)"),
        "the plot is of axis 1's first query, and says so: {said}"
    );

    // An axis with no rail of its own has no title to state its unit
    // in, so the unit follows its series in the legend.
    let no_rail = texts(&sb.svg("no_rail.svg"));
    assert!(
        no_rail.iter().any(|t| t.starts_with("phase duration (ms)")),
        "{no_rail:?}"
    );
    assert!(
        no_rail.iter().all(|t| !t.contains(" ns")),
        "the stored unit is not what the figure shows: {no_rail:?}"
    );
}

#[test]
fn a_plot_written_for_the_other_kind_of_axis_is_refused() {
    let sb = Sandbox::new();
    let run = sb.nmbrs(&["run", "workload=refused.yaml"]);
    let said = stderr(&run);
    assert!(said.contains("rendered 6 item(s); 6 failure(s)"), "{said}");
    for (plot, reason) in [
        (
            "bars_on_numbers",
            "this plot's x axis is numeric: every value of `size` is a number",
        ),
        (
            "order_for_numbers",
            "`x-order:` orders the values of a categorical x axis",
        ),
        (
            "ticks_on_categories",
            "`x-ticks:` is for a numeric x axis, and this plot's is categorical",
        ),
        (
            "bars_on_a_log_axis",
            "the y1 axis is logarithmic, which has no zero",
        ),
        (
            "a_time_unit_on_a_count",
            "say which with `y1-stored:` (ns, us, ms or s)",
        ),
        (
            "grouped_differently",
            "x1's series carry the labels [size, tier] and y2's carry [phase]",
        ),
    ] {
        let refusal = said
            .lines()
            .find(|line| line.contains(&format!("plot '{plot}' failed")))
            .unwrap_or_else(|| panic!("no refusal of `{plot}`: {said}"));
        assert!(refusal.contains(reason), "{plot}: {refusal}");
    }
    // Nothing was drawn for a plot that was refused.
    for plot in [
        "bars_on_numbers",
        "ticks_on_categories",
        "grouped_differently",
    ] {
        assert!(
            !sb.session().join(format!("{plot}_plot.png")).exists(),
            "{plot}"
        );
    }
}
