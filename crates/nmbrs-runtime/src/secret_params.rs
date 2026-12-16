// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! SRD-122 — which params are secrets, and the form in which a param
//! map may be written down.
//!
//! The adapter or driver that declares a param declares whether it is
//! secret ([`AdapterRegistration::secret_params`],
//! [`DriverImpl::secret_params`]). Every site that records params asks
//! this module; there is no other list and no rule by name.

use std::collections::HashMap;

use crate::adapter::{AdapterRegistration, DriverImpl};

/// What is stored in place of a secret param's value.
pub const SECRET_PLACEHOLDER: &str = "<secret>";

/// A workload default that names an environment variable to read the
/// value from. The workload's text then holds the variable's name and
/// not the value.
const ENV_DEFAULT_PREFIX: &str = "env:";

/// Every `(owner, declared params, secret params)` linked into this
/// binary.
fn declarations() -> Vec<(String, &'static [&'static str], &'static [&'static str])> {
    let mut all = Vec::new();
    for reg in inventory::iter::<AdapterRegistration> {
        all.push((
            format!("adapter `{}`", reg.name),
            (reg.known_params)(),
            (reg.secret_params)(),
        ));
    }
    for imp in inventory::iter::<DriverImpl> {
        all.push((
            format!("driver `{}` of adapter `{}`", imp.driver, imp.adapter),
            (imp.known_params)(),
            (imp.secret_params)(),
        ));
    }
    all
}

/// Whether `name` is declared secret by any linked adapter or driver.
///
/// Secrecy is by name across everything linked, not per selected
/// adapter: params are recorded before any phase has chosen one.
pub fn is_secret_param(name: &str) -> bool {
    declarations()
        .iter()
        .any(|(_, _, secret)| secret.contains(&name))
}

/// Refuse a registration that calls a param secret without declaring
/// it as one of its params.
pub fn check_declarations() -> Result<(), String> {
    check(&declarations())
}

/// [`check_declarations`] over a given set of declarations.
fn check(
    declarations: &[(String, &'static [&'static str], &'static [&'static str])],
) -> Result<(), String> {
    for (owner, known, secret) in declarations {
        for name in *secret {
            if !known.contains(name) {
                return Err(format!(
                    "{owner} declares `{name}` secret but does not declare it as a param"
                ));
            }
        }
    }
    Ok(())
}

/// `params` as it may be written down: a secret param's value is
/// replaced by [`SECRET_PLACEHOLDER`].
pub fn recordable(params: &HashMap<String, String>) -> HashMap<String, String> {
    recordable_by(params, is_secret_param)
}

/// [`recordable`] with the secrecy rule given.
fn recordable_by(
    params: &HashMap<String, String>,
    is_secret: impl Fn(&str) -> bool,
) -> HashMap<String, String> {
    params
        .iter()
        .map(|(k, v)| {
            let stored = if is_secret(k) {
                SECRET_PLACEHOLDER.to_string()
            } else {
                v.clone()
            };
            (k.clone(), stored)
        })
        .collect()
}

/// Refuse a workload whose own `params:` gives a secret param a value.
///
/// A workload's text is stored with the session, so a secret written
/// in it is stored too. A secret param may be declared with an empty
/// default, or with `env:NAME`, which holds a variable's name.
pub fn check_workload_defaults(defaults: &HashMap<String, String>) -> Result<(), String> {
    check_workload_defaults_by(defaults, is_secret_param)
}

/// [`check_workload_defaults`] with the secrecy rule given.
fn check_workload_defaults_by(
    defaults: &HashMap<String, String>,
    is_secret: impl Fn(&str) -> bool,
) -> Result<(), String> {
    let mut offenders: Vec<&str> = defaults
        .iter()
        .filter(|(k, v)| is_secret(k) && !v.is_empty() && !v.starts_with(ENV_DEFAULT_PREFIX))
        .map(|(k, _)| k.as_str())
        .collect();
    offenders.sort_unstable();
    match offenders.as_slice() {
        [] => Ok(()),
        names => Err(format!(
            "workload `params:` gives a value to secret param(s) [{}]. A workload's text is \
             stored with every session, so a secret may not be written in it. Declare the \
             param empty or as `env:<VARIABLE>`, and pass the value on the command line or \
             through the adapter's file param (for example `password_file=`).",
            names.join(", ")
        )),
    }
}

/// The password an adapter was given, from `password` or `password_file`.
///
/// An empty value is how a workload declares a param without giving
/// it, so it counts as absent. Giving both is refused, as is a file
/// that cannot be read or holds nothing; one trailing newline is not
/// part of the password. Every message starts with `{adapter}: ` and
/// names the file, never its contents.
pub fn password_from_params(
    adapter: &str,
    params: &HashMap<String, String>,
) -> Result<Option<String>, String> {
    let given = |name: &str| params.get(name).filter(|v| !v.is_empty());
    match (given("password"), given("password_file")) {
        (Some(_), Some(_)) => Err(format!(
            "{adapter}: `password` and `password_file` were both given; give one"
        )),
        (Some(v), None) => Ok(Some(v.clone())),
        (None, Some(path)) => read_password_file(adapter, path).map(Some),
        (None, None) => Ok(None),
    }
}

fn read_password_file(adapter: &str, path: &str) -> Result<String, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("{adapter}: cannot read password_file '{path}': {e}"))?;
    let password = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(&text);
    if password.is_empty() {
        return Err(format!("{adapter}: password_file '{path}' is empty"));
    }
    Ok(password.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn only_password(name: &str) -> bool {
        name == "password"
    }

    #[test]
    fn a_secret_is_replaced_and_nothing_else_is() {
        let given = map(&[("password", "hunter2"), ("username", "u"), ("hosts", "h")]);
        let stored = recordable_by(&given, only_password);
        assert_eq!(
            stored,
            map(&[
                ("password", SECRET_PLACEHOLDER),
                ("username", "u"),
                ("hosts", "h")
            ])
        );
    }

    #[test]
    fn a_secret_that_is_not_a_declared_param_is_refused() {
        let ok = vec![(
            "adapter `a`".to_string(),
            &["x", "password"][..],
            &["password"][..],
        )];
        assert!(check(&ok).is_ok());
        let bad = vec![("adapter `a`".to_string(), &["x"][..], &["password"][..])];
        let err = check(&bad).unwrap_err();
        assert!(
            err.contains("adapter `a`") && err.contains("`password`"),
            "{err}"
        );
    }

    #[test]
    fn a_workload_may_not_hold_a_secrets_value() {
        let err = check_workload_defaults_by(&map(&[("password", "hunter2")]), only_password)
            .unwrap_err();
        assert!(err.contains("[password]"), "{err}");
        assert!(
            !err.contains("hunter2"),
            "the message must not repeat the value: {err}"
        );
        for allowed in ["", "env:CQL_PASSWORD"] {
            check_workload_defaults_by(&map(&[("password", allowed)]), only_password)
                .unwrap_or_else(|e| panic!("`{allowed}` should load: {e}"));
        }
        check_workload_defaults_by(&map(&[("username", "u")]), only_password)
            .expect("a param that is not secret keeps its default");
    }
}
