// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Tests of reading a host op's fields.

use super::*;
use serde_json::json;

fn op(value: Value) -> HashMap<String, Value> {
    value.as_object().unwrap().clone().into_iter().collect()
}

fn lookup(name: &str) -> Option<String> {
    match name {
        "data_dir" => Some("/var/lib/db".to_string()),
        "node_group" => Some("system.slice/db.service".to_string()),
        _ => None,
    }
}

#[test]
fn a_dir_op_is_read_with_its_defaults() {
    let spec = read_op("before", &op(json!({ "dir": "{data_dir}/data" })), &lookup).unwrap();
    assert_eq!(
        spec,
        OpSpec::Dir(DirSpec {
            dir: "/var/lib/db/data".into(),
            label: "before".into(),
            missing: Missing::Error,
            unreadable: Unreadable::Error,
        })
    );
    let spec = read_op(
        "before",
        &op(json!({
            "dir": "/x", "label": "data",
            "missing": "zero", "unreadable": "skip",
        })),
        &lookup,
    )
    .unwrap();
    let OpSpec::Dir(spec) = spec else {
        panic!("not a dir op")
    };
    assert_eq!(
        (spec.label.as_str(), spec.missing, spec.unreadable),
        ("data", Missing::Zero, Unreadable::Skip)
    );
}

/// `read:` is a list or one text, and its processes and groups are
/// read as the sampler's are.
#[test]
fn a_read_op_names_its_categories() {
    let listed = read_op(
        "counters",
        &op(json!({
            "read": ["io", "proc", "cgroup"],
            "procs": "node:4242",
            "cgroups": "node:{node_group}",
        })),
        &lookup,
    )
    .unwrap();
    let OpSpec::Read(listed) = listed else {
        panic!("not a read op")
    };
    assert_eq!(listed.cats.names(), "io,proc,cgroup");
    assert_eq!(listed.procs[0].name, "node");
    assert_eq!(
        listed.cgroups[0].dir,
        PathBuf::from("/sys/fs/cgroup/system.slice/db.service")
    );

    let text = read_op("counters", &op(json!({ "read": "net, ram" })), &lookup).unwrap();
    let OpSpec::Read(text) = text else {
        panic!("not a read op")
    };
    assert_eq!(text.cats.names(), "ram,net");
    assert!(text.procs.is_empty() && text.cgroups.is_empty());
}

#[test]
fn what_is_wrong_with_an_op_is_said() {
    for (fields, says) in [
        (json!({ "label": "x" }), "holds neither `dir:`"),
        (json!({ "dir": "/x", "read": "io" }), "holds both"),
        (json!({ "dir": "" }), "`dir:` is empty"),
        (json!({ "dir": 7 }), "`dir:` must be text"),
        (
            json!({ "dir": "/x", "depth": "2" }),
            "`depth:` is not a field",
        ),
        (json!({ "dir": "/x", "label": "" }), "`label:` is empty"),
        (
            json!({ "dir": "/x", "missing": "skip" }),
            "is not `error` or `zero`",
        ),
        (
            json!({ "dir": "/x", "unreadable": "zero" }),
            "is not `error` or `skip`",
        ),
        (json!({ "dir": "{nowhere}/x" }), "reads '{nowhere}'"),
        (
            json!({ "dir": "/x", "procs": "a:1" }),
            "`procs:` belongs to a `read:` measurement",
        ),
        (
            json!({ "read": "io", "label": "x" }),
            "`label:` belongs to a `dir:` measurement",
        ),
        (
            json!({ "read": "io,disk" }),
            "'disk', which is not a category",
        ),
        (json!({ "read": "all" }), "'all', which is not a category"),
        (json!({ "read": "" }), "names no category"),
        (json!({ "read": [7] }), "lists category names"),
        (
            json!({ "read": "io", "procs": "a:1" }),
            "does not name `proc`",
        ),
        (
            json!({ "read": "proc", "procs": "a" }),
            "`procs:` 'a' is not",
        ),
        (
            json!({ "read": "io", "cgroups": "a:x" }),
            "does not name `cgroup`",
        ),
        (json!({ "read": "cgroup" }), "no control group is named"),
    ] {
        let err = read_op("m", &op(fields.clone()), &lookup).unwrap_err();
        assert!(err.contains(says), "{fields}: {err}");
    }
}

/// A category this host has is accepted, and the check names the
/// category it refuses.
#[cfg(target_os = "linux")]
#[test]
fn the_host_is_asked_for_each_category() {
    let OpSpec::Read(spec) = read_op("m", &op(json!({ "read": "cpu,io,ram" })), &lookup).unwrap()
    else {
        panic!("not a read op")
    };
    assert_eq!(spec.check_host(), Ok(()));
    if !std::path::Path::new("/sys/fs/resctrl/mon_data").exists() {
        let OpSpec::Read(spec) = read_op("m", &op(json!({ "read": "rambw" })), &lookup).unwrap()
        else {
            panic!("not a read op")
        };
        let err = spec.check_host().unwrap_err();
        assert!(err.starts_with("`read:` names rambw, but"), "{err}");
    }
}
