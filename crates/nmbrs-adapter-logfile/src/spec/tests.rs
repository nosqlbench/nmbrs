// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Tests of reading an op's fields.

use super::*;
use crate::rule::RecordKind;
use serde_json::json;

fn op(value: Value) -> HashMap<String, Value> {
    value.as_object().unwrap().clone().into_iter().collect()
}

fn params(name: &str) -> Option<String> {
    (name == "logdir").then(|| "/var/log/server".to_string())
}

#[test]
fn a_defining_op_is_read_with_its_defaults_and_rules() {
    let spec = read_op(
        &op(json!({
            "log": "server",
            "file": r"{logdir}/system\.log(\.(\d+))?",
            "order": "descending",
            "start": "session",
            "rules": {
                "started": { "contains": "Startup complete" },
                "flushed": {
                    "pattern": "Flushed <rows:u64> rows in <ms:f64>ms",
                    "record": { "ms": "histogram" },
                },
            },
            "await": "started",
            "timeout": "5m",
        })),
        &params,
    )
    .unwrap();
    let tail = spec.tail.expect("a definition");
    assert_eq!(tail.file, r"/var/log/server/system\.log(\.(\d+))?");
    assert_eq!(tail.order, Order::Descending);
    assert_eq!(tail.start, Start::Session);
    assert_eq!(tail.chunk, 256 << 10);
    assert_eq!(tail.intervals.busy, Duration::from_millis(10));
    assert_eq!(spec.rules.len(), 2);
    assert_eq!(spec.rules[0].name, "flushed");
    assert_eq!(
        spec.rules[0].record,
        vec![("ms".to_string(), RecordKind::Histogram)]
    );
    assert_eq!(
        spec.action,
        Action::Await {
            rule: "started".into(),
            from: From::Phase,
            timeout: Duration::from_secs(300),
        }
    );
}

#[test]
fn file_as_a_mapping_joins_a_directory_and_a_name_pattern() {
    let spec = read_op(
        &op(json!({
            "file": { "dir": "{logdir}/", "name": r"app-(\d\{8\})-x\{2,3\}\.log" },
            "observe": "all",
        })),
        &params,
    )
    .unwrap();
    assert_eq!(
        spec.tail.unwrap().file,
        r"/var/log/server/app-(\d{8})-x{2,3}\.log"
    );
    assert_eq!(spec.log, r"/var/log/server/app-(\d{8})-x{2,3}\.log");

    let m = refused(json!({ "file": { "dir": "/x" }, "observe": "all" }));
    assert!(m.contains("needs `name:`"), "{m}");
    let m = refused(json!({ "file": { "name": "a/b" }, "observe": "all" }));
    assert!(m.contains("holds a `/`"), "{m}");
    let m = refused(json!({ "file": { "name": "a", "path": "/x" }, "observe": "all" }));
    assert!(m.contains("`file.path:` is not a part"), "{m}");
}

#[test]
fn an_op_that_only_names_a_tail_defines_nothing() {
    let spec = read_op(
        &op(json!({ "log": "server", "observe": ["flushed"] })),
        &params,
    )
    .unwrap();
    assert!(spec.tail.is_none());
    assert_eq!(spec.action, Action::Observe(Some(vec!["flushed".into()])));
    let spec = read_op(&op(json!({ "log": "server", "observe": "all" })), &params).unwrap();
    assert_eq!(spec.action, Action::Observe(None));
}

#[test]
fn escaped_braces_are_the_patterns_own() {
    assert_eq!(
        substitute(r"app-\d\{8\}-x\{2,3\}.log", &params).unwrap(),
        r"app-\d{8}-x{2,3}.log"
    );
    assert_eq!(
        substitute(r"\{logdir\}/{logdir}", &params).unwrap(),
        "{logdir}//var/log/server"
    );
    assert_eq!(
        substitute("{logdir}/a", &params).unwrap(),
        "/var/log/server/a"
    );
    assert_eq!(
        substitute("{nope}/a", &params),
        Err(Unresolved("nope".into()))
    );
}

#[test]
fn a_name_not_in_scope_is_reported_as_unresolved() {
    let err = read_op(
        &op(json!({ "file": "{node}/x.log", "observe": "all" })),
        &params,
    )
    .unwrap_err();
    assert_eq!(
        err,
        SpecError::Unresolved {
            field: "file".into(),
            name: "node".into()
        }
    );
    assert!(err.message("look").contains("cannot vary by cycle"));
}

fn refused(value: Value) -> String {
    match read_op(&op(value), &params).unwrap_err() {
        SpecError::Invalid(m) => m,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn what_section_8_refuses_is_refused() {
    let m = refused(json!({ "log": "s", "observe": "all", "await": "x", "timeout": "1s" }));
    assert!(m.contains("both `observe:` and `await:`"), "{m}");
    let m = refused(json!({ "log": "s" }));
    assert!(m.contains("neither `observe:` nor `await:`"), "{m}");
    let m = refused(json!({ "log": "s", "await": "x" }));
    assert!(m.contains("needs a `timeout:`"), "{m}");
    let m = refused(json!({ "log": "s", "await": "x", "timeout": "5" }));
    assert!(m.contains("has no unit"), "{m}");
    let m = refused(json!({ "observe": "all" }));
    assert!(m.contains("names no tail"), "{m}");
    let m = refused(json!({ "log": "s", "start": "end", "observe": "all" }));
    assert!(m.contains("without defining it"), "{m}");
    let m = refused(json!({ "log": "s", "observe": "all", "colour": "red" }));
    assert!(m.contains("`colour:` is not a field"), "{m}");
    let m = refused(json!({ "file": "/x/a", "start": "middle", "observe": "all" }));
    assert!(m.contains("`start: middle`"), "{m}");
    let m = refused(json!({ "file": "/x/a", "records": "timestamp", "observe": "all" }));
    assert!(m.contains("not available"), "{m}");
    let m = refused(json!({ "file": "/x/a", "idle_interval": "250", "observe": "all" }));
    assert!(m.contains("has no unit"), "{m}");
    let m = refused(json!({ "log": "s", "observe": "all", "rules": { "r": {} } }));
    assert!(m.contains("exactly one of"), "{m}");
    let m = refused(json!({
        "log": "s", "observe": "all",
        "rules": { "r": { "contains": "a", "regex": "b" } },
    }));
    assert!(m.contains("exactly one of"), "{m}");
    let m = refused(json!({
        "log": "s", "observe": "all",
        "rules": { "r": { "pattern": "a <n:u64>", "fields": { "n": "u64" } } },
    }));
    assert!(m.contains("types its fields in place"), "{m}");
    let m = refused(json!({ "log": "s", "observe": "all", "timeout": "1s" }));
    assert!(m.contains("belongs to an `await:` op"), "{m}");
}
