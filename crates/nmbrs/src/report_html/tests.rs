// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The HTML document: what it holds, in what order, and what it never
//! does with the text it is given.

use nmbrs_workload::report::document::Frame;

use super::{Mark, Section, chart, document, escape, palette_css, prose};

fn section(anchor: &str, heading: &str, body: &str) -> Section {
    Section {
        file: "summary.md".to_string(),
        anchor: anchor.to_string(),
        heading: heading.to_string(),
        body: body.to_string(),
    }
}

const DETAILS: &str = "| Field | Value |\n| --- | --- |\n| Session | `s1` |\n";

#[test]
fn a_document_is_its_title_then_its_sections_in_order() {
    let (a, b) = (
        section("intro", "Intro", "<p>one</p>"),
        section("tally", "1. Tally (table)", "<table></table>"),
    );
    let text = document(
        "Depth & reach",
        Some("a <small> run"),
        Frame::Session,
        Some(DETAILS),
        &[&a, &b],
    );
    assert!(text.starts_with("<!DOCTYPE html>\n<html lang=\"en\">"));
    assert!(text.contains("<title>Depth &amp; reach</title>"));
    assert!(text.contains("<h1>Depth &amp; reach</h1>"));
    assert!(text.contains("<p class=\"subtitle\">a &lt;small&gt; run</p>"));
    // `frame: session` puts Run Details first.
    let at = |needle: &str| text.find(needle).unwrap_or_else(|| panic!("no `{needle}`"));
    assert!(at("<section id=\"run_details\">") < at("<section id=\"intro\">"));
    assert!(at("<section id=\"intro\">") < at("<section id=\"tally\">"));
    assert!(text.contains("<h2>1. Tally (table)</h2>"));
    assert!(text.contains("<code>s1</code>"));
    // Nothing is fetched: no link to a stylesheet, a script or an image.
    for fetched in ["<link", "src=", "@import", "url(", "http://", "https://"] {
        assert!(!text.contains(fetched), "the document holds `{fetched}`");
    }
    assert!(text.ends_with("</script>\n</body>\n</html>\n"));
}

#[test]
fn the_frame_places_run_details_or_leaves_it_out() {
    let a = section("intro", "Intro", "<p>one</p>");
    let last = document("T", None, Frame::Minimal, Some(DETAILS), &[&a]);
    assert!(last.find("id=\"intro\"").unwrap() < last.find("id=\"run_details\"").unwrap());
    let none = document("T", None, Frame::None, Some(DETAILS), &[&a]);
    assert!(!none.contains("run_details"));
    assert!(!none.contains("class=\"subtitle\""));
}

#[test]
fn the_same_sections_give_the_same_bytes() {
    let a = section("intro", "Intro", "<p>one</p>");
    let once = document("T", Some("s"), Frame::Session, Some(DETAILS), &[&a]);
    let again = document("T", Some("s"), Frame::Session, Some(DETAILS), &[&a]);
    assert_eq!(once, again);
}

#[test]
fn prose_is_markdown_and_its_raw_html_is_text() {
    let html = prose(
        "Recall is **high**.\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n<script>x()</script> and <b>bold</b>",
    );
    assert!(html.contains("<strong>high</strong>"));
    assert!(html.contains("<table>") && html.contains("<td>1</td>"));
    assert!(!html.contains("<script>") && !html.contains("<b>"));
    assert!(html.contains("&lt;script&gt;x()&lt;/script&gt;"));
    assert!(html.contains("&lt;b&gt;bold&lt;/b&gt;"));
}

#[test]
fn text_is_escaped_for_content_and_for_attributes() {
    assert_eq!(
        escape(r#"a<b> & "c" 'd'"#),
        "a&lt;b&gt; &amp; &quot;c&quot; &#39;d&#39;"
    );
}

fn mark(series: &str, x: &str, y: &str, at: (i32, i32)) -> Mark {
    Mark {
        series: series.to_string(),
        x: x.to_string(),
        y: y.to_string(),
        at,
        colour: (0x25, 0x7d, 0xe0),
    }
}

#[test]
fn a_chart_has_a_target_and_a_table_row_for_each_point() {
    let svg = "<svg width=\"800\" height=\"500\" viewBox=\"0 0 800 500\" \
               xmlns=\"http://www.w3.org/2000/svg\">\n<circle cx=\"1\" cy=\"2\" r=\"3\"/>\n</svg>\n";
    let marks = [
        mark("lane=a", "10", "0.9500", (120, 80)),
        mark("lane=\"b\"", "100", "0.9900", (400, 60)),
    ];
    let html = chart(svg, &marks, "Recall & depth", "depth");
    assert!(html.starts_with(
        "<div class=\"chart\">\n<svg role=\"img\" aria-label=\"Recall &amp; depth\" width=\"800\""
    ));
    // The targets are inside the drawing, after what it draws, each 24
    // pixels across and reachable by keyboard.
    let hits = html.find("<g class=\"hits\">").unwrap();
    assert!(html.find("<circle cx=\"1\"").unwrap() < hits);
    assert!(hits < html.find("</svg>").unwrap());
    assert!(html.contains(
        "<circle cx=\"120\" cy=\"80\" r=\"12\" tabindex=\"0\" data-s=\"lane=a\" data-x=\"10\" \
         data-y=\"0.9500\" aria-label=\"lane=a, 10: 0.9500\"/>"
    ));
    assert!(html.contains("data-s=\"lane=&quot;b&quot;\""));
    // And the same values are a table, so none is reachable by pointer
    // alone.
    assert!(html.contains("<summary>The points of this chart</summary>"));
    assert!(html.contains("<th class=\"n\">depth</th>"));
    assert_eq!(html.matches("<tr><td>").count(), 2);
    assert!(html.contains("fill=\"#257DE0\""));
    assert!(html.contains("<td class=\"n\">100</td><td class=\"n\">0.9900</td>"));
}

#[test]
fn a_chart_of_many_points_takes_no_focus_point_by_point() {
    let svg = "<svg width=\"8\" height=\"5\">\n</svg>";
    let marks: Vec<Mark> = (0..61)
        .map(|i| mark("s", &i.to_string(), "1", (i, i)))
        .collect();
    let html = chart(svg, &marks, "Many", "x");
    assert!(!html.contains("tabindex"));
    assert_eq!(html.matches("<circle").count(), 61);
    // A chart with no points has neither targets nor a table.
    let empty = chart(svg, &[], "None", "x");
    assert!(!empty.contains("hits") && !empty.contains("<details"));
}

#[test]
fn every_series_has_a_step_for_each_theme_and_a_rule_that_applies_it() {
    let css = palette_css();
    // Light on the root, dark under the reader's setting.
    assert!(css.starts_with(":root{--surface:#ffffff;--s1:#257de0;"));
    assert!(
        css.contains("@media (prefers-color-scheme: dark){:root{--surface:#191919;--s1:#338ced;")
    );
    // The drawing writes its colours in capitals; the rules match that.
    for n in 1..=8 {
        assert!(css.contains(&format!("{{fill:var(--s{n})}}")), "series {n}");
        assert!(
            css.contains(&format!("{{stroke:var(--s{n})}}")),
            "series {n}"
        );
    }
    assert!(css.contains(".chart [stroke=\"#257DE0\"]{stroke:var(--s1)}"));
    assert!(css.contains(".chart [fill=\"#EC4647\"]{fill:var(--s8)}"));
}
