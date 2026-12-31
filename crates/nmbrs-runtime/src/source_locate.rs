// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Where a piece of a workload's text is, for an error that names it.
//!
//! The workload is read into a model that keeps no positions, so an
//! error is located by finding the text it is about in the file. The
//! same text can be in the file more than once: two scenarios with the
//! same `for:` clause. A search that knows which scenario the node is
//! in looks in that scenario's block first.

/// The 1-indexed line and column of byte offset `at` in `text`.
fn line_and_column(text: &str, at: usize) -> (usize, usize) {
    let before = &text[..at];
    let line = before.bytes().filter(|b| *b == b'\n').count() + 1;
    let column = before.rfind('\n').map(|nl| at - nl).unwrap_or(at + 1);
    (line, column)
}

/// The first place `needle` is in `text`, as a 1-indexed line and
/// column. `None` when it is not there, and for an empty needle, which
/// is everywhere.
pub(crate) fn locate(text: &str, needle: &str) -> Option<(usize, usize)> {
    if needle.is_empty() {
        return None;
    }
    text.find(needle).map(|at| line_and_column(text, at))
}

/// The byte range of the block of the scenario `scenario`: from its
/// key, under the top-level `scenarios:`, to the next line that is
/// indented no deeper than the key. `None` when the file has no such
/// key written out (a scenario that is synthesized, or a file with one
/// unnamed scenario).
fn scenario_block(text: &str, scenario: &str) -> Option<(usize, usize)> {
    let mut offset = 0;
    let mut in_scenarios = false;
    let mut block: Option<(usize, usize)> = None;
    for line in text.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let body = line.trim_end();
        let indent = body.len() - body.trim_start().len();
        let content = body.trim_start();
        if content.is_empty() || content.starts_with('#') {
            continue;
        }
        if let Some((_, key_indent)) = block {
            if indent <= key_indent {
                return block.map(|(from, _)| (from, start));
            }
            continue;
        }
        if indent == 0 {
            in_scenarios = content.starts_with("scenarios:");
            continue;
        }
        if in_scenarios
            && content
                .strip_prefix(scenario)
                .is_some_and(|rest| rest.starts_with(':'))
        {
            block = Some((start, indent));
        }
    }
    block.map(|(from, _)| (from, text.len()))
}

/// The place `needle` is in the block of the scenario `scenario`, or,
/// when that block does not hold it, the first place it is in `text`.
pub(crate) fn locate_in_scenario(
    text: &str,
    scenario: &str,
    needle: &str,
) -> Option<(usize, usize)> {
    if needle.is_empty() {
        return None;
    }
    scenario_block(text, scenario)
        .and_then(|(from, to)| {
            text[from..to]
                .find(needle)
                .map(|at| line_and_column(text, from + at))
        })
        .or_else(|| locate(text, needle))
}

#[cfg(test)]
mod tests {
    use super::{locate, locate_in_scenario};

    const TEXT: &str = "\
# sizes in every scenario
params:
  sizes: \"1m, 10m\"
scenarios:
  first:
    - for: \"size in sizes\"
      phases: [emit]
  # the second one
  second:
    - for: \"size in sizes\"
      phases: [emit]
  third:
    - scenario: first
phases:
  emit:
    for_each: \"n in 1..3\"
";

    #[test]
    fn a_clause_is_found_in_its_own_scenario() {
        assert_eq!(
            locate_in_scenario(TEXT, "first", "size in sizes"),
            Some((6, 13))
        );
        assert_eq!(
            locate_in_scenario(TEXT, "second", "size in sizes"),
            Some((10, 13))
        );
    }

    #[test]
    fn a_clause_the_scenario_does_not_hold_is_found_where_it_first_is() {
        // `third` includes `first`: the clause is in `first`'s block.
        assert_eq!(
            locate_in_scenario(TEXT, "third", "size in sizes"),
            Some((6, 13))
        );
        // No scenario of that name is written out.
        assert_eq!(
            locate_in_scenario(TEXT, "absent", "n in 1..3"),
            Some((16, 16))
        );
    }

    #[test]
    fn a_scenario_name_is_matched_whole_and_only_under_scenarios() {
        // `emit` is a phase, not a scenario: its block is not searched
        // as one, and the clause is found by the plain search.
        assert_eq!(
            locate_in_scenario(TEXT, "emit", "size in sizes"),
            Some((6, 13))
        );
        // `fir` is not `first`.
        assert_eq!(
            locate_in_scenario(TEXT, "fir", "size in sizes"),
            Some((6, 13))
        );
    }

    #[test]
    fn text_that_is_absent_or_empty_is_not_located() {
        assert_eq!(locate(TEXT, "no such text"), None);
        assert_eq!(locate(TEXT, ""), None);
        assert_eq!(locate_in_scenario(TEXT, "first", ""), None);
    }
}
