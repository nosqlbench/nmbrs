// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The plot help is held to the plot's parser (SRD-116 §8).
//!
//! `nmbrs report plot --help` prints
//! [`nmbrs_workload::report::grammar_help::PLOT_BODY`]. Each form
//! there is written into a plot body here and parsed, so help cannot
//! list a line the parser does not read; and each per-axis word the
//! parser reads has a form, so the parser cannot gain one that help
//! does not list.

use nmbrs_workload::report::grammar_help::{Form, PLOT_BODY};

use super::{AXIS_SUBS, parse_spec};

/// The word a form opens with: the directive it documents.
fn word(form: &Form) -> &str {
    form.form
        .split(':')
        .next()
        .expect("a form opens with its word")
}

/// A line of a body that uses the directive `word`.
fn example(word: &str) -> &'static str {
    match word {
        "y1" => "y1: avg(other) by (k)",
        "x" => "x: k",
        "x1" => "x1: avg(rate) by (k)",
        "series" => "series: k",
        "reduce" => "reduce: last",
        "kind" => "kind: bar",
        "x-order" => "x-order: [small, large]",
        "title" => "title: \"Recall\"",
        "legend" => "legend: top-left",
        "x-legend" => "x-legend: \"Limit\"",
        "x-unit" => "x-unit: QPS",
        "x-stored" => "x-stored: ms",
        "x-scale" => "x-scale: log",
        "x-range" => "x-range: [1, 100]",
        "x-ticks" => "x-ticks: 1, 10, 100",
        "y1-label" => "y1-label: \"Recall\"",
        "y1-legend" => "y1-legend: \"k=[k]\"",
        "y1-unit" => "y1-unit: ms",
        "y1-stored" => "y1-stored: ns",
        "y1-scale" => "y1-scale: linear",
        "y1-range" => "y1-range: [0, 1]",
        "y1-ticks" => "y1-ticks: 0, 0.5, 1",
        "y2-side" => "y2: avg(other) by (k)\ny2-side: right",
        "y-side" => "y-side: right",
        "y-labels" => "y-labels: [\"Recall\"]",
        "y-legends" => "y-legends: [\"recall\"]",
        "y-units" => "y-units: [ms]",
        "y-ranges" => "y-ranges: [[0, 1]]",
        "color" => "color: k",
        "shape" => "shape: k",
        "y-datapoints" => "y-datapoints: extremes",
        "point-label1" => "point-label1: k",
        other => panic!("the help lists `{other}:` and this test has no line that uses it"),
    }
}

#[test]
fn every_line_the_plot_help_lists_is_read() {
    for form in PLOT_BODY {
        let word = word(form);
        // `x1:` gives the x positions; every other line stands beside
        // a label for them.
        let x = if word == "x" || word == "x1" {
            ""
        } else {
            "x: k\n"
        };
        let body = format!("{x}y1: avg(m) by (k)\n{}\n", example(word));
        if let Err(e) = parse_spec(&body) {
            panic!("`{word}:` is in the help and the parser refuses it: {e}\n{body}");
        }
    }
}

#[test]
fn every_per_axis_word_the_parser_reads_has_its_help() {
    let documented: Vec<&str> = PLOT_BODY.iter().map(word).collect();
    for sub in AXIS_SUBS {
        // `min` and `max` are named on the line of `range`.
        let listed = documented
            .iter()
            .any(|w| w.strip_prefix("y1-").or(w.strip_prefix("y2-")) == Some(sub))
            || PLOT_BODY
                .iter()
                .any(|f| f.help.contains(&format!("`y1-{sub}:`")));
        assert!(listed, "no help for `yN-{sub}:`");
    }
}

#[test]
fn the_closed_sets_are_the_ones_the_parser_accepts() {
    let form_of = |name: &str| -> &'static str {
        PLOT_BODY
            .iter()
            .find(|f| word(f) == name)
            .unwrap_or_else(|| panic!("no help for `{name}:`"))
            .form
    };
    // Each value the help offers is accepted, and one it does not is not.
    for (name, refused) in [
        ("kind", "pie"),
        ("reduce", "median"),
        ("y1-stored", "fortnights"),
        ("x-stored", "fortnights"),
    ] {
        let offered = form_of(name)
            .split_once(": ")
            .expect("values after the word")
            .1;
        for value in offered.split(" | ") {
            let body = format!("x: k\ny1: avg(m) by (k)\n{name}: {value}\n");
            assert!(
                parse_spec(&body).is_ok(),
                "`{name}: {value}` is offered and refused"
            );
        }
        let body = format!("x: k\ny1: avg(m) by (k)\n{name}: {refused}\n");
        assert!(
            parse_spec(&body).is_err(),
            "`{name}: {refused}` is accepted"
        );
    }
}
