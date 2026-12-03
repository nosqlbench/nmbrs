// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The chunk scan (SRD-117 §5.2, axiom LF2).
//!
//! Every rule's required literals go into one multi-pattern searcher,
//! which runs over a whole chunk of the log and not over its lines.
//! Only where it finds a literal is the enclosing line located, and
//! only then does a rule look at that line. Bytes no literal occurs in
//! are visited once, by the searcher, and cost nothing else: no line
//! split, no allocation, no UTF-8 validation, no regex.
//!
//! A rule that offers no literal cannot be found this way and is tried
//! on every line. That is allowed, and it is the one case in which a
//! chunk is split into lines.

use aho_corasick::{AhoCorasick, MatchKind};
use memchr::{memchr, memchr_iter, memrchr};

use crate::pattern::{Outcome, Val};
use crate::rule::Rule;

/// Receives what a scan finds.
pub trait Sink {
    /// `rule` matched `line`, yielding `vals`.
    fn matched(&mut self, rule: usize, line: &[u8], vals: Vec<Val>);
    /// `rule` matched the shape of a line, but its field at index
    /// `field` did not parse as its type.
    fn field_error(&mut self, rule: usize, field: usize);
}

/// The compiled rule set of one tail.
pub struct Scanner {
    rules: Vec<Rule>,
    /// Finds the first literal in a chunk. Leftmost-first, so it can
    /// use the vectorised prefilter.
    first: Option<AhoCorasick>,
    /// Finds every literal within one line, to learn which rules to
    /// try on it.
    all: Option<AhoCorasick>,
    /// The rule each searcher pattern belongs to.
    pattern_rule: Vec<usize>,
    /// Rules that offer no literal.
    every_line: Vec<usize>,
}

impl Scanner {
    pub fn new(rules: Vec<Rule>) -> Result<Self, String> {
        let mut literals: Vec<&[u8]> = Vec::new();
        let mut pattern_rule = Vec::new();
        let mut every_line = Vec::new();
        for (index, rule) in rules.iter().enumerate() {
            if rule.every_line() {
                every_line.push(index);
            }
            for literal in &rule.literals {
                literals.push(literal);
                pattern_rule.push(index);
            }
        }
        let (first, all) = if literals.is_empty() {
            (None, None)
        } else {
            let build = |kind| {
                AhoCorasick::builder()
                    .match_kind(kind)
                    .build(&literals)
                    .map_err(|e| format!("building the literal searcher: {e}"))
            };
            (
                Some(build(MatchKind::LeftmostFirst)?),
                Some(build(MatchKind::Standard)?),
            )
        };
        Ok(Self {
            rules,
            first,
            all,
            pattern_rule,
            every_line,
        })
    }

    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    /// The names of the rules that run on every line, for the
    /// load-time warning.
    pub fn every_line_rules(&self) -> Vec<&str> {
        self.every_line
            .iter()
            .map(|i| self.rules[*i].name.as_str())
            .collect()
    }

    /// Scan `chunk`, which is whole lines. A final line with no
    /// newline is taken as ending at the chunk's end. Returns the
    /// number of lines in the chunk.
    pub fn scan(&self, chunk: &[u8], sink: &mut impl Sink) -> u64 {
        if chunk.is_empty() {
            return 0;
        }
        let newlines = memchr_iter(b'\n', chunk).count() as u64;
        let lines = newlines + u64::from(chunk.last() != Some(&b'\n'));

        if !self.every_line.is_empty() {
            self.scan_every_line(chunk, sink);
            return lines;
        }
        let (Some(first), Some(all)) = (&self.first, &self.all) else {
            return lines;
        };

        let mut tried: Vec<usize> = Vec::new();
        let mut pos = 0;
        while pos < chunk.len() {
            let Some(hit) = first.find(&chunk[pos..]) else {
                break;
            };
            let at = pos + hit.start();
            let start = memrchr(b'\n', &chunk[..at]).map_or(0, |i| i + 1);
            let end = memchr(b'\n', &chunk[at..]).map_or(chunk.len(), |i| at + i);
            let line = trim_cr(&chunk[start..end]);

            tried.clear();
            for found in all.find_overlapping_iter(line) {
                let rule = self.pattern_rule[found.pattern().as_usize()];
                if !tried.contains(&rule) {
                    tried.push(rule);
                }
            }
            tried.sort_unstable();
            for &rule in &tried {
                self.try_rule(rule, line, sink);
            }
            pos = end + 1;
        }
        lines
    }

    /// The slow tier: split the chunk into lines and try on each line
    /// the rules that offer no literal, and those whose literal it holds.
    fn scan_every_line(&self, chunk: &[u8], sink: &mut impl Sink) {
        let mut tried: Vec<usize> = Vec::new();
        let mut start = 0;
        while start < chunk.len() {
            let end = memchr(b'\n', &chunk[start..]).map_or(chunk.len(), |i| start + i);
            let line = trim_cr(&chunk[start..end]);
            tried.clear();
            tried.extend_from_slice(&self.every_line);
            if let Some(all) = &self.all {
                for found in all.find_overlapping_iter(line) {
                    let rule = self.pattern_rule[found.pattern().as_usize()];
                    if !tried.contains(&rule) {
                        tried.push(rule);
                    }
                }
            }
            tried.sort_unstable();
            for &rule in &tried {
                self.try_rule(rule, line, sink);
            }
            start = end + 1;
        }
    }

    fn try_rule(&self, rule: usize, line: &[u8], sink: &mut impl Sink) {
        match self.rules[rule].match_line(line) {
            Outcome::Match(vals) => sink.matched(rule, line, vals),
            Outcome::FieldError(field) => sink.field_error(rule, field),
            Outcome::NoMatch => {}
        }
    }
}

/// A line without the carriage return a CRLF log leaves on it.
fn trim_cr(line: &[u8]) -> &[u8] {
    line.strip_suffix(b"\r").unwrap_or(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pattern::FieldType;
    use crate::rule::{RuleForm, RuleSpec};

    #[derive(Default)]
    struct Collect {
        matches: Vec<(usize, String, Vec<Val>)>,
        field_errors: Vec<(usize, usize)>,
    }

    impl Sink for Collect {
        fn matched(&mut self, rule: usize, line: &[u8], vals: Vec<Val>) {
            self.matches
                .push((rule, String::from_utf8_lossy(line).into_owned(), vals));
        }
        fn field_error(&mut self, rule: usize, field: usize) {
            self.field_errors.push((rule, field));
        }
    }

    fn scanner(forms: Vec<(&str, RuleForm)>) -> Scanner {
        let rules = forms
            .into_iter()
            .map(|(name, form)| {
                Rule::compile(&RuleSpec {
                    name: name.into(),
                    form,
                    record: Vec::new(),
                    keep_line: false,
                })
                .unwrap()
            })
            .collect();
        Scanner::new(rules).unwrap()
    }

    const LOG: &[u8] = b"INFO boot\n\
        INFO Startup complete\n\
        DEBUG noise noise noise\n\
        INFO Flushed 10 rows in 1.5ms\n\
        ERROR disk Flushed 20 rows in 2.5ms\n\
        DEBUG tail";

    #[test]
    fn only_lines_holding_a_literal_reach_a_rule() {
        let s = scanner(vec![
            ("started", RuleForm::Contains("Startup complete".into())),
            (
                "flushed",
                RuleForm::Pattern("Flushed <rows:u64> rows in <ms:f64>ms".into()),
            ),
            ("fault", RuleForm::Contains("ERROR ".into())),
        ]);
        let mut sink = Collect::default();
        let lines = s.scan(LOG, &mut sink);
        assert_eq!(lines, 6, "five newlines and an unterminated last line");
        let found: Vec<(usize, &str)> = sink
            .matches
            .iter()
            .map(|(r, l, _)| (*r, l.as_str()))
            .collect();
        assert_eq!(
            found,
            vec![
                (0, "INFO Startup complete"),
                (1, "INFO Flushed 10 rows in 1.5ms"),
                (1, "ERROR disk Flushed 20 rows in 2.5ms"),
                (2, "ERROR disk Flushed 20 rows in 2.5ms"),
            ],
            "a line holding two rules' literals is tried by both, once each"
        );
        assert_eq!(sink.matches[1].2, vec![Val::U64(10), Val::F64(1.5)]);
    }

    #[test]
    fn a_literal_that_is_not_a_match_yields_nothing() {
        let s = scanner(vec![(
            "flushed",
            RuleForm::Pattern("Flushed <rows:u64> rows".into()),
        )]);
        let mut sink = Collect::default();
        s.scan(b"Flushed nothing at all\nFlushed 3 rows\n", &mut sink);
        assert_eq!(sink.matches.len(), 1);
        assert_eq!(sink.matches[0].2, vec![Val::U64(3)]);
    }

    #[test]
    fn a_rule_with_no_literal_is_tried_on_every_line() {
        let s = scanner(vec![
            (
                "shape",
                RuleForm::Regex {
                    source: r"^\w+ (?P<n>\d+)$".into(),
                    fields: vec![("n".into(), FieldType::U64)],
                },
            ),
            ("seven", RuleForm::Contains("7".into())),
        ]);
        assert_eq!(s.every_line_rules(), vec!["shape"]);
        let mut sink = Collect::default();
        s.scan(b"a 1\nnope\nb 7\r\n", &mut sink);
        let found: Vec<(usize, &str)> = sink
            .matches
            .iter()
            .map(|(r, l, _)| (*r, l.as_str()))
            .collect();
        assert_eq!(found, vec![(0, "a 1"), (0, "b 7"), (1, "b 7")]);
    }

    #[test]
    fn a_field_error_is_reported_and_is_not_a_match() {
        let s = scanner(vec![("n", RuleForm::Pattern("n=<n:u64>;".into()))]);
        let mut sink = Collect::default();
        s.scan(b"n=99999999999999999999999;\n", &mut sink);
        assert!(sink.matches.is_empty());
        assert_eq!(sink.field_errors, vec![(0, 0)]);
    }

    #[test]
    fn a_chunk_with_no_literal_yields_nothing_and_counts_its_lines() {
        let s = scanner(vec![("x", RuleForm::Contains("needle".into()))]);
        let mut sink = Collect::default();
        assert_eq!(s.scan(b"hay\nhay\nhay\n", &mut sink), 3);
        assert!(sink.matches.is_empty());
        assert_eq!(s.scan(b"", &mut sink), 0);
    }
}
