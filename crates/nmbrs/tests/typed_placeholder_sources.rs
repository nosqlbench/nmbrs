// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A param keeps its declared type where a comprehension reads it
//! (SRD-21 "A reference keeps it", polydat comprehension spec
//! §3.1.5).
//!
//! A string param whose text also reads as a suffixed number (`1m`,
//! `30m`) is the case that went wrong: the placeholder form wrote the
//! text into the source, where it was read as 0.001 or 0.03. These
//! tests run the `nmbrs` binary on small workloads and assert on what
//! the stdout adapter prints.

use std::path::Path;
use std::process::Command;

/// Run `workload` in its own directory under the test tmp dir and
/// return the lines the stdout adapter printed.
fn run(label: &str, workload: &str, args: &[&str]) -> Vec<String> {
    let dir = std::env::temp_dir().join(format!(
        "nmbrs-typed-placeholder-{label}-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create test dir");
    let path = dir.join("workload.yaml");
    std::fs::write(&path, workload).expect("write workload");
    let output = Command::new(env!("CARGO_BIN_EXE_nmbrs"))
        .current_dir(&dir)
        .env("HOME", "/nonexistent")
        .arg("run")
        .arg(format!("workload={}", path.display()))
        .args(args)
        .arg("--session-path")
        .arg(dir.join("session"))
        .output()
        .expect("nmbrs failed to start");
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(
        output.status.success(),
        "nmbrs failed in {}:\nstdout: {stdout}\nstderr: {stderr}",
        Path::new(&dir).display()
    );
    stdout
        .lines()
        .filter(|l| l.starts_with("row "))
        .map(str::to_string)
        .collect()
}

const PROFILE_WORKLOAD: &str = r#"
params:
  profile_name: "default"
  tag: "x"
scenarios:
  placeholder:
    - for: "profile in {profile_name}, table in t_{tag}_{profile}"
      phases: [emit]
  bare:
    - for: "profile in profile_name, table in t_{tag}_{profile}"
      phases: [emit]
phases:
  emit:
    adapter: stdout
    cycles: 1
    ops:
      out:
        stmt: "row profile={profile} table={table}"
"#;

/// A profile named `1m` is the name `1m` in both source forms, and
/// in the table name composed from it.
#[test]
fn string_param_that_reads_as_a_number_stays_a_string() {
    for scenario in ["placeholder", "bare"] {
        for name in ["default", "1m", "10m", "100m"] {
            let lines = run(
                &format!("profile-{scenario}-{name}"),
                PROFILE_WORKLOAD,
                &[
                    &format!("scenario={scenario}"),
                    &format!("profile_name={name}"),
                ],
            );
            assert_eq!(
                lines,
                vec![format!("row profile={name} table=t_x_{name}")],
                "scenario {scenario}, profile_name={name}"
            );
        }
    }
}

const COMPOSED_WORKLOAD: &str = r#"
params:
  sizes: "1m, 10m"
  select_sizes: "^(1m)$"
  load_timeout_1m: "30m"
  load_timeout_10m: "2.5h"
scenarios:
  all:
    - for: "size in sizes, lt in {load_timeout_{size}}"
      phases: [emit]
  listed:
    - for: "size in sizes, lt in [{load_timeout_{size}}]"
      phases: [emit]
  selected:
    - for: "size in sizes, lt in {load_timeout_{size}}"
      where: 'regex_match({size}, {select_sizes})'
      phases: [emit]
  selected_quoted:
    - for: "size in sizes, lt in {load_timeout_{size}}"
      where: 'regex_match("{size}", "{select_sizes}")'
      phases: [emit]
phases:
  emit:
    adapter: stdout
    cycles: 1
    ops:
      out:
        stmt: "row size={size} lt={lt}"
"#;

/// A param looked up by a name composed from an iteration variable
/// has its declared type in every tuple: `30m` and `2.5h` are both
/// strings, where the text of the first once read as 0.03.
#[test]
fn composed_name_reads_each_param_with_its_declared_type() {
    let lines = run("composed-all", COMPOSED_WORKLOAD, &["scenario=all"]);
    assert_eq!(lines, vec!["row size=1m lt=30m", "row size=10m lt=2.5h"]);
}

/// The same reference as a list element. The slot is declared from
/// the type inferred when the scope is built, so this also holds that
/// inference to the type the run binds.
#[test]
fn composed_name_as_a_list_element_keeps_its_declared_type() {
    let lines = run("composed-listed", COMPOSED_WORKLOAD, &["scenario=listed"]);
    assert_eq!(lines, vec!["row size=1m lt=30m", "row size=10m lt=2.5h"]);
}

/// A placeholder that is a whole argument of a predicate call is the
/// string it names, so the filter keeps the matching size. The quoted
/// form says the same thing.
#[test]
fn predicate_call_argument_reads_the_string() {
    for scenario in ["selected", "selected_quoted"] {
        let lines = run(
            &format!("composed-{scenario}"),
            COMPOSED_WORKLOAD,
            &[&format!("scenario={scenario}")],
        );
        assert_eq!(lines, vec!["row size=1m lt=30m"], "scenario {scenario}");
    }
}
