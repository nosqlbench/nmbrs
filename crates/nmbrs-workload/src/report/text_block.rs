// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The body of a `text` item (SRD-116 §14).
//!
//! A text block owns the lines indented more deeply than its `text`
//! line. They are prose, taken as written less their common
//! indentation, so a body can hold what markdown holds: paragraphs
//! apart by a blank line, lists, tables, headings. It is the one
//! place in the report grammar where indentation carries meaning,
//! because it is the one place whose content is not the grammar's.

/// How far a line is indented: its leading whitespace, in characters.
pub(super) fn indent_of(line: &str) -> usize {
    line.chars().take_while(|c| c.is_whitespace()).count()
}

/// The lines of a body as prose: without the indentation they share,
/// and without blank lines before the first line or after the last.
pub(super) fn dedent(lines: &[String]) -> Vec<String> {
    let first = lines.iter().position(|l| !l.trim().is_empty());
    let last = lines.iter().rposition(|l| !l.trim().is_empty());
    let (Some(first), Some(last)) = (first, last) else {
        return Vec::new();
    };
    let kept = &lines[first..=last];
    let common = kept
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| indent_of(l))
        .min()
        .unwrap_or(0);
    kept.iter()
        .map(|l| {
            if l.trim().is_empty() {
                String::new()
            } else {
                l.chars()
                    .skip(common)
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file two groups write into is stored once, and keeps the
    /// label whichever group gave it.
    #[test]
    fn a_file_opened_by_two_groups_is_stored_once_with_its_label() {
        let report = report(
            "first: |\n  file shared.md\n  text one:\n    From the first group.\n\
             second: |\n  file shared.md label 'Shared'\n  text two:\n    From the second.\n",
        )
        .unwrap();
        let stored = report.stored_items();
        let names: Vec<&str> = stored.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["shared.md", "one", "two"]);
        let file = crate::report::parse_persisted_item(&stored[0].1).unwrap();
        assert_eq!(file.label.as_deref(), Some("Shared"));
        for (_, text) in &stored[1..] {
            let item = crate::report::parse_persisted_item(text).unwrap();
            assert_eq!(item.target_file.as_deref(), Some("shared.md"));
        }
    }

    fn lines(text: &str) -> Vec<String> {
        text.split('\n').map(str::to_string).collect()
    }

    #[test]
    fn a_body_keeps_its_shape_and_loses_only_what_its_lines_share() {
        let got = dedent(&lines(
            "\n     First paragraph.\n\n     - a list\n       with a wrapped item\n     - and another\n\n",
        ));
        assert_eq!(
            got,
            [
                "First paragraph.",
                "",
                "- a list",
                "  with a wrapped item",
                "- and another"
            ]
        );
    }

    fn report(yaml: &str) -> Result<crate::report::Report, String> {
        let value: serde_json::Value = serde_yaml::from_str(yaml).unwrap();
        crate::report::parse_report(&value).map(|p| p.report)
    }

    const PROSE: &str = r#"
notes: |
  text method label "How it was measured":
    Each table is measured alone.

    - Load: rows are written with 64 in flight.
      A row that fails is sent again.
    - table state: live, then compacted.
    - plot twists are prose here too.

    ### Settings

    | Setting | Value |
    |---|---|
    | Depth | 400 |

    #1 in a body is text, not a comment
  table after:
    query: n: max(n)
"#;

    #[test]
    fn a_text_block_owns_the_lines_indented_under_it() {
        let report = report(PROSE).unwrap();
        let items = &report.groups[0].items;
        assert_eq!(items.len(), 2, "the body starts no item of its own");
        assert_eq!(items[0].label.as_deref(), Some("How it was measured"));
        assert_eq!(
            items[0].body,
            "Each table is measured alone.\n\
             \n\
             - Load: rows are written with 64 in flight.\n\
             \x20 A row that fails is sent again.\n\
             - table state: live, then compacted.\n\
             - plot twists are prose here too.\n\
             \n\
             ### Settings\n\
             \n\
             | Setting | Value |\n\
             |---|---|\n\
             | Depth | 400 |\n\
             \n\
             #1 in a body is text, not a comment"
        );
        assert_eq!(items[1].name, "after");
    }

    #[test]
    fn a_body_survives_the_session_as_written() {
        let report = report(PROSE).unwrap();
        let item = &report.groups[0].items[0];
        let back = crate::report::parse_persisted_item(&item.to_yaml_directive_string()).unwrap();
        assert_eq!(back.body, item.body);
        assert_eq!(back.label, item.label);
        assert_eq!(back.order, item.order);
    }

    #[test]
    fn a_line_at_the_blocks_own_indentation_must_start_an_item() {
        let err = report(
            "notes: |\n  text intro label \"Intro\":\n    A paragraph.\n  and a stray line\n",
        )
        .unwrap_err();
        assert!(err.contains("indented under its `text` line"), "{err}");
    }

    /// `as` is the file stem of a figure. On the first line of a text
    /// or a file item it was the heading's word, and is refused with
    /// the line to write.
    #[test]
    fn the_older_word_for_a_heading_is_refused_with_the_line_to_write() {
        let err = report("notes: |\n  text intro as \"Intro\":\n    A paragraph.\n").unwrap_err();
        assert!(err.contains("report.notes:1"), "{err}");
        assert!(err.contains("`text intro label \"Intro\":`"), "{err}");
        let err =
            report("notes: |\n  file page.md as 'The page'\n  text intro:\n    A paragraph.\n")
                .unwrap_err();
        assert!(err.contains("`file page.md label 'The page'`"), "{err}");
        // The stem of a figure is still `as`.
        let ok = report("notes: |\n  table tally\n    as tally_by_phase\n    recall\n").unwrap();
        let stem = ok.find("tally").and_then(|item| item.as_stem.clone());
        assert_eq!(stem.as_deref(), Some("tally_by_phase"));
    }

    /// A stem is a file name. One that is a path, or that two items
    /// share, is refused where it is written (SRD-46).
    #[test]
    fn a_stem_is_a_file_name_and_belongs_to_one_item() {
        let err = report("notes: |\n  table tally\n    as ../elsewhere\n    recall\n").unwrap_err();
        assert!(err.contains("is not a file stem"), "{err}");
        let err = report("notes: |\n  table tally\n    as .hidden\n    recall\n").unwrap_err();
        assert!(err.contains("is not a file stem"), "{err}");
        let err = report(
            "notes: |\n  table tally\n    as shared\n    recall\n  table other\n    as shared\n    recall\n",
        )
        .unwrap_err();
        assert!(err.contains("table 'tally' and table 'other'"), "{err}");
        assert!(err.contains("`as shared`"), "{err}");
    }

    #[test]
    fn a_heading_above_the_sections_own_level_is_refused() {
        let err =
            report("notes: |\n  text intro label \"Intro\":\n    Before.\n\n    ## Not here\n")
                .unwrap_err();
        assert!(err.contains("start at `###`"), "{err}");
    }

    /// A `text` line alone begins a block of its own: its body is not
    /// a set of lines of the item before it (SRD-116 §14).
    #[test]
    fn a_bare_text_line_begins_a_block() {
        let parsed = report(
            "notes: |\n  file notes.md label 'Notes'\n\n  text\n    Opening paragraph.\n\n  \
             plot first\n    x: k\n    y1: avg(m) by (k)\n\n  text\n    ### Under the plot\n    \
             and a second line.\n",
        )
        .unwrap();
        let items = &parsed.groups[0].items;
        let kinds: Vec<crate::report::Kind> = items.iter().map(|i| i.kind).collect();
        assert_eq!(kinds, {
            use crate::report::Kind::{File, Plot, Text};
            vec![File, Text, Plot, Text]
        });
        assert_eq!(items[1].body, "Opening paragraph.");
        assert_eq!(items[2].body, "x: k\ny1: avg(m) by (k)");
        assert_eq!(items[3].body, "### Under the plot\nand a second line.");
    }

    /// A session stores each item with the style the cascade gives it
    /// (SRD-46 "Persistence"): it holds no `defaults` to read later.
    #[test]
    fn an_item_is_stored_with_the_style_the_cascade_gives_it() {
        let parsed = report(
            "defaults:\n  palette: viridis\n  to: sessiondir\n\
             notes: |\n  defaults line=dashed marker=square\n\n  \
             text intro label \"Intro\":\n    Prose.\n\n  \
             plot curve\n    figure_width=1200\n    marker=none\n    x: k\n    y1: avg(m) by (k)\n\n  \
             table tally\n    recall\n",
        )
        .unwrap();
        let stored: std::collections::HashMap<String, String> =
            parsed.stored_items().into_iter().collect();

        // The plot: the workload's, the group's, then its own, which wins.
        let plot = crate::report::parse_persisted_item(&stored["curve"]).unwrap();
        assert_eq!(plot.style.palette.as_deref(), Some("viridis"));
        assert_eq!(plot.style.line.as_deref(), Some("dashed"));
        assert_eq!(plot.style.marker.as_deref(), Some("none"));
        assert_eq!(plot.style.figure_width, Some(1200));
        assert_eq!(plot.body, "x: k\ny1: avg(m) by (k)");

        // A table takes no line or marker.
        let table = crate::report::parse_persisted_item(&stored["tally"]).unwrap();
        assert_eq!(table.style.palette.as_deref(), Some("viridis"));
        assert_eq!(table.style.line, None);
        assert_eq!(table.style.marker, None);

        // A text block takes its routing alone, and its prose is its own.
        let text = crate::report::parse_persisted_item(&stored["intro"]).unwrap();
        assert_eq!(text.body, "Prose.");
        assert_eq!(text.style.palette, None);
        assert!(text.style.destinations.is_some());
        assert!(plot.style.destinations.is_some());
    }

    /// The other kinds need a name, and say so.
    #[test]
    fn a_bare_plot_table_or_file_line_asks_for_its_name() {
        for (kind, wants) in [
            ("plot", "a name"),
            ("table", "a name"),
            ("file", "a filename"),
        ] {
            let err = report(&format!("notes: |\n  {kind}\n    x: k\n")).unwrap_err();
            assert!(
                err.contains(&format!("`{kind}` must be followed by {wants}")),
                "{kind}: {err}"
            );
        }
    }

    #[test]
    fn the_single_line_form_continues_on_the_lines_under_it() {
        let report =
            report("notes: |\n  text Welcome to the report.\n   It continues here.\n").unwrap();
        assert_eq!(
            report.groups[0].items[0].body,
            "Welcome to the report.\nIt continues here."
        );
    }

    #[test]
    fn a_body_of_blank_lines_is_empty() {
        assert!(dedent(&lines("\n   \n")).is_empty());
        assert!(dedent(&[]).is_empty());
    }
}
