// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The error spec a phase runs under (SRD-03 §"A phase's `errors:`").
//!
//! A phase's `errors:` is text like any other phase field: a `{name}`
//! in it is filled from the phase's scope, nearest scope first. A phase
//! that declares none takes the `errors` of the nearest scope around
//! it, which a scenario's `set:` may give, and the session's otherwise.
//! The text that results is parsed here, so one that is no error spec
//! is a configuration error and never a phase that stops on everything.

use std::cell::RefCell;

use nmbrs_errorhandler::ErrorRouter;

use crate::phase_watch::fill_placeholders;
use crate::scope_kernel::ScopeKernel;

/// The param that holds the session's error spec, and the name a scope
/// sets to give the phases beneath it another.
pub const ERRORS_PARAM: &str = "errors";

/// The session's error spec when no `errors` is given.
pub const DEFAULT_SPEC: &str = ".*:warn,stop";

/// The rule `--force-retry-failed` puts ahead of every phase's spec
/// (SRD-44).
pub const FORCED_RETRY_RULE: &str = ".*:retry,warn";

/// `spec` with [`FORCED_RETRY_RULE`] ahead of its own rules.
pub fn with_forced_retry(spec: &str) -> String {
    format!("{FORCED_RETRY_RULE};{spec}")
}

/// Refuse a `spec` the error router does not read.
pub fn check(spec: &str) -> Result<(), String> {
    ErrorRouter::parse(spec).map(|_| ())
}

/// The names of its scope a phase's error spec reads: each `{name}` of
/// a declared spec, and `errors` for a phase that declares none. The
/// phase's scope is built to carry the ones an enclosing scope has.
pub fn scope_reads(declared: Option<&str>) -> Vec<String> {
    let Some(declared) = declared else {
        return vec![ERRORS_PARAM.to_string()];
    };
    let names: RefCell<Vec<String>> = RefCell::new(Vec::new());
    fill_placeholders(declared, None, &|name| {
        let mut names = names.borrow_mut();
        if !names.iter().any(|seen| seen == name) {
            names.push(name.to_string());
        }
        None
    });
    names.into_inner()
}

/// The error spec of a phase.
///
/// `declared` is the phase's own `errors:`, filled by `fill`.
/// Without one the phase takes the `errors` its `scope` answers, and
/// `session`, the session's spec, when no scope around it sets the
/// name. `forced_retry` puts [`FORCED_RETRY_RULE`] ahead of either.
///
/// The error names what was written and what it resolved to.
pub fn resolve(
    declared: Option<&str>,
    scope: Option<&ScopeKernel>,
    session: &str,
    forced_retry: bool,
    fill: &dyn Fn(&str) -> String,
) -> Result<String, String> {
    let (spec, origin) = match declared {
        Some(raw) => {
            let filled = fill(raw);
            let origin = if filled == raw {
                format!("`errors: \"{raw}\"`")
            } else {
                format!("`errors: \"{raw}\"` (resolved: \"{filled}\")")
            };
            (filled, origin)
        }
        None => {
            let asked = format!("{{{ERRORS_PARAM}}}");
            let answered = fill_placeholders(&asked, scope, &|_| None);
            if answered == asked {
                (
                    session.to_string(),
                    format!("the session's `errors`, \"{session}\""),
                )
            } else {
                let origin = format!("`errors` of the enclosing scope, \"{answered}\"");
                (answered, origin)
            }
        }
    };
    check(&spec).map_err(|e| format!("{origin} is not an error spec: {e}"))?;
    Ok(if forced_retry {
        with_forced_retry(&spec)
    } else {
        spec
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upper(text: &str) -> String {
        text.replace("{policy}", "Timeout:warn,count;.*:warn,stop")
    }

    #[test]
    fn a_declared_spec_is_filled_and_checked() {
        let spec = resolve(Some("{policy}"), None, DEFAULT_SPEC, false, &upper).expect("spec");
        assert_eq!(spec, "Timeout:warn,count;.*:warn,stop");
    }

    #[test]
    fn a_placeholder_nothing_answers_is_refused_with_both_texts() {
        let same = |text: &str| text.to_string();
        let e = resolve(Some("{missing}"), None, DEFAULT_SPEC, false, &same).unwrap_err();
        assert!(e.contains("`errors: \"{missing}\"`"), "{e}");
        assert!(e.contains("is not an error spec"), "{e}");

        let bad = |text: &str| text.replace("{policy}", "Timeout:explode");
        let e = resolve(Some("{policy}"), None, DEFAULT_SPEC, false, &bad).unwrap_err();
        assert!(e.contains("(resolved: \"Timeout:explode\")"), "{e}");
        assert!(e.contains("unknown error handler"), "{e}");
    }

    #[test]
    fn a_phase_with_no_spec_takes_the_sessions() {
        let same = |text: &str| text.to_string();
        let spec = resolve(None, None, ".*:warn,count", false, &same).expect("spec");
        assert_eq!(spec, ".*:warn,count");
    }

    #[test]
    fn a_forced_retry_leads_the_spec() {
        let same = |text: &str| text.to_string();
        let spec = resolve(Some(".*:stop"), None, DEFAULT_SPEC, true, &same).expect("spec");
        assert_eq!(spec, ".*:retry,warn;.*:stop");
    }

    #[test]
    fn a_regex_quantifier_is_not_a_read() {
        assert_eq!(
            scope_reads(Some(r"Http5\d{2}:{on_5xx};{rest};{rest}")),
            vec!["on_5xx".to_string(), "rest".to_string()]
        );
        assert_eq!(scope_reads(None), vec![ERRORS_PARAM.to_string()]);
    }
}
