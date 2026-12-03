// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Tests of the `pattern:` rule form.

use super::*;

fn matched(pattern: &str, line: &str) -> Outcome {
    Pattern::compile(pattern)
        .expect("compile")
        .match_line(line.as_bytes())
}

#[test]
fn typed_fields_are_read_from_the_line() {
    let out = matched(
        "Flushed <rows:u64> rows in <ms:f64>ms",
        "INFO 12:00 Flushed 1234 rows in 12.5ms to disk",
    );
    assert_eq!(out, Outcome::Match(vec![Val::U64(1234), Val::F64(12.5)]));
}

#[test]
fn fields_before_the_anchor_are_read_backward() {
    let out = matched(
        "<n:i64> items queued for <who:str> now",
        "x -42 items queued for bob now",
    );
    assert_eq!(
        out,
        Outcome::Match(vec![Val::I64(-42), Val::Str("bob".into())])
    );
    let out = matched("<level:str>: disk full", "WARN: disk full");
    assert_eq!(out, Outcome::Match(vec![Val::Str("WARN".into())]));
}

#[test]
fn a_str_field_takes_the_shortest_run_to_the_next_literal() {
    let out = matched(
        "user=<u:str> ip=<ip:str> ok",
        "user=al ip=10.0.0.1 ok ip=9 ok",
    );
    assert_eq!(
        out,
        Outcome::Match(vec![Val::Str("al".into()), Val::Str("10.0.0.1".into())])
    );
    let out = matched("msg=<m:str>", "a msg=the rest of it");
    assert_eq!(out, Outcome::Match(vec![Val::Str("the rest of it".into())]));
}

#[test]
fn anchors_pin_the_pattern_to_the_line_ends() {
    assert_eq!(matched("^ready", "ready now"), Outcome::Match(vec![]));
    assert_eq!(matched("^ready", "not ready now"), Outcome::NoMatch);
    assert_eq!(matched("done$", "all done"), Outcome::Match(vec![]));
    assert_eq!(matched("done$", "done and more"), Outcome::NoMatch);
}

#[test]
fn a_later_occurrence_of_the_anchor_can_match() {
    let out = matched("took <ms:u64>ms", "took a while, took 7ms");
    assert_eq!(out, Outcome::Match(vec![Val::U64(7)]));
}

#[test]
fn a_field_that_overflows_is_a_field_error_not_a_match() {
    let out = matched("n=<n:u64>;", "n=99999999999999999999999;");
    assert_eq!(out, Outcome::FieldError(0));
    assert_eq!(matched("n=<n:u64>;", "n=abc;"), Outcome::NoMatch);
}

#[test]
fn escapes_and_the_skip_field() {
    let out = matched(r"a \< b <_> c=<c:bool>", "x a < b whatever c=true");
    assert_eq!(out, Outcome::Match(vec![Val::Bool(true)]));
}

#[test]
fn malformed_patterns_are_refused_with_the_reason() {
    let err = Pattern::compile("<a:u64><b:u64> x").unwrap_err();
    assert!(err.contains("no literal text between"), "{err}");
    let err = Pattern::compile("<a:u64>").unwrap_err();
    assert!(err.contains("needs some literal text"), "{err}");
    let err = Pattern::compile("x <a> y").unwrap_err();
    assert!(err.contains("needs a type"), "{err}");
    let err = Pattern::compile("x <a:u32> y").unwrap_err();
    assert!(err.contains("unknown field type"), "{err}");
    let err = Pattern::compile("x <a:u64 y").unwrap_err();
    assert!(err.contains("never closed"), "{err}");
}

#[test]
fn the_anchor_is_the_longest_literal() {
    let p = Pattern::compile("a <x:u64> much longer literal <y:u64> b").unwrap();
    assert_eq!(p.anchor(), b" much longer literal ");
}
