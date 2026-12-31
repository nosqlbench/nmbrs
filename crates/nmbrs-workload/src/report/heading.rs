// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The heading a name reads as when nothing gives it other words.

/// A snake_case or kebab-case name as a heading: `recall_at_k10`
/// reads `Recall At K10`. It is what heads an item that has no
/// `label`, and a row of stats whose first has none (the name of its
/// group).
pub fn prettify_name(name: &str) -> String {
    let mut out = String::new();
    let mut next_upper = true;
    for ch in name.chars() {
        if ch == '_' || ch == '-' {
            out.push(' ');
            next_upper = true;
        } else if next_upper {
            out.extend(ch.to_uppercase());
            next_upper = false;
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::prettify_name;

    #[test]
    fn a_name_reads_as_words() {
        assert_eq!(prettify_name("recall_at_k10"), "Recall At K10");
        assert_eq!(prettify_name("p99-latency"), "P99 Latency");
        assert_eq!(prettify_name("headline"), "Headline");
        assert_eq!(prettify_name("recall"), "Recall");
    }
}
