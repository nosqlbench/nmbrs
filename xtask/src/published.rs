// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! After a release publishes, ask crates.io's index whether every crate
//! is there at the released version.
//!
//! `cargo ws publish` (cargo-workspaces 0.4.2) does not read
//! `cargo publish`'s exit status. It takes a crate as published when
//! cargo's output has `Uploading` in it and no `error:`. An upload that
//! fails after it starts is therefore only caught by that text, and on a
//! colour terminal the text is not there: cargo writes the word and the
//! colon with an escape code between them. The 0.14.0 release reported
//! `nmbrs-adapter-host` published when it was not, went on, and failed
//! at the first crate that needed it.
//!
//! The release turns colour off for the publish ([`plain_output`]), so
//! the tool's own check works. This module is the second hold: it does
//! not rely on how any tool reports, and asks the registry.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// crates.io's sparse index, which `cargo publish` waits on before it
/// returns: a crate it reported available is listed here.
const INDEX: &str = "https://index.crates.io";

/// How many times the index is asked for a crate that is not listed yet,
/// and how long between. A crate just published can trail its upload.
const ATTEMPTS: u32 = 4;
const PAUSE: Duration = Duration::from_secs(15);

/// Make `command` and the cargo it runs write plain text.
///
/// `NO_COLOR` is what cargo-workspaces' terminal check reads before it
/// passes `--color always` to cargo; `CARGO_TERM_COLOR` holds cargo to
/// the same when the caller's environment asks it for colour.
pub fn plain_output(command: &mut Command) {
    command.env("NO_COLOR", "1");
    command.env("CARGO_TERM_COLOR", "never");
}

/// Check that every publishable crate under `crates/` is on the index
/// at the workspace's version. Prints what is missing and the commands
/// that publish it, and returns whether nothing is.
pub fn verify(root: &Path, packaging_target_dir: &Path) -> bool {
    let (version, names) = match workspace_version(root)
        .and_then(|version| Ok((version, publishable_packages(root)?)))
    {
        Ok(found) => found,
        Err(e) => {
            eprintln!("cargo ws-release: could not verify the release: {e}");
            return false;
        }
    };
    eprintln!(
        "\n==> verifying {} crates at {version} on crates.io",
        names.len()
    );
    let mut missing = names;
    for attempt in 1..=ATTEMPTS {
        let mut still_missing = Vec::new();
        for name in missing {
            match listed(&name, &version) {
                Ok(true) => {}
                Ok(false) => still_missing.push(name),
                Err(e) => {
                    eprintln!("cargo ws-release: could not verify the release: {e}");
                    return false;
                }
            }
        }
        missing = still_missing;
        if missing.is_empty() {
            eprintln!("==> every crate is published at {version}");
            return true;
        }
        if attempt < ATTEMPTS {
            eprintln!(
                "    not listed yet: {}; asking again in {}s",
                missing.join(", "),
                PAUSE.as_secs()
            );
            std::thread::sleep(PAUSE);
        }
    }
    eprintln!(
        "\ncargo ws-release: the release is incomplete. crates.io does not list {version} of:"
    );
    for name in &missing {
        eprintln!("    {name}");
    }
    eprintln!(
        "The version commit and its tag are pushed, so do not release again. Publish \
         what is missing from this tree, a crate after the crates it depends on:"
    );
    for name in &missing {
        eprintln!(
            "    CARGO_TARGET_DIR={} cargo publish -p {name}",
            packaging_target_dir.display()
        );
    }
    false
}

/// The version every crate takes: `version` of `[workspace.package]` in
/// the root manifest.
fn workspace_version(root: &Path) -> Result<String, String> {
    let manifest = root.join("Cargo.toml");
    let text = std::fs::read_to_string(&manifest)
        .map_err(|e| format!("could not read {}: {e}", manifest.display()))?;
    text.lines()
        .skip_while(|line| line.trim() != "[workspace.package]")
        .skip(1)
        .take_while(|line| !line.trim_start().starts_with('['))
        .find_map(|line| line.trim().strip_prefix("version = \""))
        .and_then(|rest| rest.split('"').next())
        .map(str::to_string)
        .ok_or_else(|| {
            format!(
                "no `version` under [workspace.package] in {}",
                manifest.display()
            )
        })
}

/// The package name of every crate under `crates/` that is published: one
/// whose manifest does not say `publish = false`.
fn publishable_packages(root: &Path) -> Result<Vec<String>, String> {
    let crates = root.join("crates");
    let entries = std::fs::read_dir(&crates)
        .map_err(|e| format!("could not list {}: {e}", crates.display()))?;
    let mut names = Vec::new();
    for entry in entries {
        let manifest = entry
            .map_err(|e| format!("could not list {}: {e}", crates.display()))?
            .path()
            .join("Cargo.toml");
        if !manifest.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&manifest)
            .map_err(|e| format!("could not read {}: {e}", manifest.display()))?;
        if text.lines().any(|line| line.trim() == "publish = false") {
            continue;
        }
        let name = text
            .lines()
            .find_map(|line| line.strip_prefix("name = \""))
            .and_then(|rest| rest.split('"').next())
            .ok_or_else(|| format!("no package name in {}", manifest.display()))?;
        names.push(name.to_string());
    }
    names.sort();
    Ok(names)
}

/// Whether the index lists `version` of `name`. An index that cannot be
/// asked is an error, not an absence.
fn listed(name: &str, version: &str) -> Result<bool, String> {
    let url = format!("{INDEX}/{}", index_path(name));
    let output = Command::new("curl")
        .args(["--silent", "--show-error", "--location", "--max-time", "30"])
        .args(["--write-out", "\n%{http_code}"])
        .arg(&url)
        .output()
        .map_err(|e| format!("could not run curl: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "curl {url}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let (body, status) = text.rsplit_once('\n').unwrap_or(("", text.as_ref()));
    match status.trim() {
        "200" => Ok(lists_version(body, version)),
        // A crate that has never been published has no index entry.
        "404" => Ok(false),
        other => Err(format!("{url} answered {other}")),
    }
}

/// Whether an index entry, one JSON object per published version on a
/// line each, has a line for `version`.
fn lists_version(entry: &str, version: &str) -> bool {
    let field = format!("\"vers\":\"{version}\"");
    entry.lines().any(|line| line.contains(&field))
}

/// Where the sparse index keeps a crate's entry: by the length of a
/// short name, and by the first two pairs of letters of a longer one.
fn index_path(name: &str) -> String {
    let name = name.to_ascii_lowercase();
    match name.len() {
        1 => format!("1/{name}"),
        2 => format!("2/{name}"),
        3 => format!("3/{}/{name}", &name[..1]),
        _ => format!("{}/{}/{name}", &name[..2], &name[2..4]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_index_path_follows_the_name() {
        assert_eq!(index_path("nmbrs"), "nm/br/nmbrs");
        assert_eq!(index_path("nmbrs-adapter-host"), "nm/br/nmbrs-adapter-host");
        assert_eq!(index_path("syn"), "3/s/syn");
        assert_eq!(index_path("cc"), "2/cc");
        assert_eq!(index_path("Half"), "ha/lf/half");
    }

    #[test]
    fn a_version_is_listed_only_as_a_whole() {
        let entry = "{\"name\":\"x\",\"vers\":\"0.13.1\",\"deps\":[]}\n\
                     {\"name\":\"x\",\"vers\":\"0.14.0\",\"deps\":[]}";
        assert!(lists_version(entry, "0.14.0"));
        assert!(lists_version(entry, "0.13.1"));
        assert!(!lists_version(entry, "0.14"));
        assert!(!lists_version(entry, "0.15.0"));
        assert!(!lists_version("", "0.14.0"));
    }

    /// The workspace this task belongs to: its version is read, every
    /// crate under `crates/` is named once, and `xtask` is not among
    /// them.
    #[test]
    fn the_workspace_is_read() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("xtask lives in the workspace root");
        assert_eq!(
            workspace_version(root).expect("workspace version"),
            env!("CARGO_PKG_VERSION")
        );
        let names = publishable_packages(root).expect("crates");
        assert!(names.iter().any(|n| n == "nmbrs"));
        assert!(names.iter().any(|n| n == "nmbrs-adapter-host"));
        assert!(!names.iter().any(|n| n == "xtask"));
    }
}
