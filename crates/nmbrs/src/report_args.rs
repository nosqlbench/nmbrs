// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! What a `nmbrs report` command line says about where a render
//! reads and writes, and the check that a render was given nothing
//! it does not read.
//!
//! The sessions are named by `--db` and the session flags, the
//! directory written into by `--out` (SRD-64, SRD-116 §13).
//! [`crate::report_sessions`] is what is done with them.

use std::path::PathBuf;

/// The directory `--out <dir>` or `--out=<dir>` names, when given.
pub(crate) fn out_dir(args: &[String]) -> Result<Option<PathBuf>, String> {
    let mut found: Option<PathBuf> = None;
    let mut iter = args.iter();
    while let Some(a) = iter.next() {
        let value = if a == "--out" {
            Some(
                iter.next()
                    .filter(|v| !v.starts_with("--"))
                    .ok_or("--out takes a directory")?
                    .as_str(),
            )
        } else {
            a.strip_prefix("--out=")
        };
        let Some(value) = value else { continue };
        if value.is_empty() {
            return Err("--out takes a directory".into());
        }
        if found.is_some() {
            return Err("--out is given once: a render writes into one directory".into());
        }
        found = Some(PathBuf::from(value));
    }
    Ok(found)
}

/// Every session db the command line names, in the order given: each
/// `--db` (a path, or several separated by commas) and each session
/// flag, which names the `metrics.db` of its directory.
pub(crate) fn named_dbs(args: &[String]) -> Vec<PathBuf> {
    const SESSION_FLAGS: &[&str] = &["--session", "--session-path", "--session-name"];
    let mut out: Vec<PathBuf> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let (flag, value, step) = match args[i].split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value), 1),
            _ => (args[i].as_str(), args.get(i + 1).map(String::as_str), 2),
        };
        if flag == "--db" {
            if let Some(list) = value {
                out.extend(
                    list.split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(PathBuf::from),
                );
            }
            i += step;
        } else if SESSION_FLAGS.contains(&flag) {
            // One flag and its value, read by the resolver every
            // command uses, so a session is named the same way here.
            let one = [flag.to_string(), value.unwrap_or_default().to_string()];
            if let Some(dir) = nmbrs_runtime::session::read_session_dir(&one) {
                out.push(dir.join("metrics.db"));
            }
            i += step;
        } else {
            i += 1;
        }
    }
    // A session named twice (by its directory and by its db, say) is
    // one session.
    let mut seen: Vec<PathBuf> = Vec::new();
    out.retain(|db| {
        let same = std::fs::canonicalize(db).unwrap_or_else(|_| db.clone());
        let new = !seen.contains(&same);
        if new {
            seen.push(same);
        }
        new
    });
    out
}

/// `args` without the flags that name where a render reads and
/// writes (`--db`, `--out`), for a render that has resolved both and
/// hands each renderer the db to read.
pub(crate) fn without_source_flags(args: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut iter = args.iter();
    while let Some(a) = iter.next() {
        if a == "--db" || a == "--out" {
            iter.next();
        } else if !(a.starts_with("--db=") || a.starts_with("--out=")) {
            out.push(a.clone());
        }
    }
    out
}

/// The first word after a render's selector that nothing reads.
///
/// What follows a selector (`all`, an item's name, a figure number)
/// is handed to each item's renderer: flags, a flag's value, and
/// `name=value` params. A bare word that follows no flag is none of
/// those. Every renderer would pass over it, and the render would
/// look as if it had been asked for something else: a second session
/// directory left over from a shell glob, say.
pub(crate) fn stray_word(after_selector: &[String]) -> Option<&str> {
    let mut takes_a_value = false;
    for word in after_selector {
        let is_flag = word.starts_with("--");
        if !is_flag && !word.contains('=') && !takes_a_value {
            return Some(word);
        }
        // `--flag value`: the next word may be this flag's value.
        // `--flag=value` carries its own.
        takes_a_value = is_flag && !word.contains('=');
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn the_out_directory_is_read_in_both_spellings_and_given_once() {
        assert_eq!(out_dir(&args(&["all"])), Ok(None));
        assert_eq!(
            out_dir(&args(&["all", "--out", "rendered"])),
            Ok(Some(PathBuf::from("rendered")))
        );
        assert_eq!(
            out_dir(&args(&["--out=rendered", "all"])),
            Ok(Some(PathBuf::from("rendered")))
        );
        assert!(out_dir(&args(&["all", "--out"])).is_err());
        assert!(out_dir(&args(&["--out", "--strict"])).is_err());
        assert!(out_dir(&args(&["--out=a", "--out", "b"])).is_err());
    }

    #[test]
    fn every_db_named_is_listed_in_order() {
        assert_eq!(
            named_dbs(&args(&[
                "all",
                "--db",
                "a/metrics.db,b/metrics.db",
                "--db=c.db",
                "--out",
                "o"
            ])),
            [
                PathBuf::from("a/metrics.db"),
                PathBuf::from("b/metrics.db"),
                PathBuf::from("c.db")
            ]
        );
        assert_eq!(
            named_dbs(&args(&[
                "--session-path",
                "runs/one",
                "--session-path=runs/two"
            ])),
            [
                PathBuf::from("runs/one/metrics.db"),
                PathBuf::from("runs/two/metrics.db")
            ]
        );
        assert!(named_dbs(&args(&["all", "--strict"])).is_empty());
    }

    #[test]
    fn the_source_flags_are_taken_out_with_their_values() {
        assert_eq!(
            without_source_flags(&args(&[
                "all",
                "--db",
                "a.db",
                "--strict",
                "--out=o",
                "--db=b.db",
                "--out",
                "p",
                "k=1"
            ])),
            args(&["all", "--strict", "k=1"])
        );
    }

    #[test]
    fn a_bare_word_after_the_selector_is_stray_unless_a_flag_takes_it() {
        assert_eq!(stray_word(&args(&[])), None);
        assert_eq!(stray_word(&args(&["--to", "console", "k=1"])), None);
        assert_eq!(stray_word(&args(&["--to=console", "--strict"])), None);
        assert_eq!(stray_word(&args(&["runs/two"])), Some("runs/two"));
        assert_eq!(
            stray_word(&args(&["--to", "console", "extra"])),
            Some("extra")
        );
        assert_eq!(stray_word(&args(&["--to=console", "extra"])), Some("extra"));
        assert_eq!(stray_word(&args(&["k=1", "extra"])), Some("extra"));
    }
}
