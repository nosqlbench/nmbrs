// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The name each session reads under in the view of several
//! (SRD-116 §13).
//!
//! A session's name is the id it recorded. Sessions given together
//! that recorded the same id are still read apart: the first keeps the
//! id and each later one is `<id>~2`, `<id>~3`, in the order given.
//!
//! Series that recorded no session are their db's session: the one
//! the db's other rows name, and `session` where they name none or
//! more than one.

use std::collections::{BTreeMap, BTreeSet};

/// What series with no session id of their own are read under, in a
/// db that names no one session for them.
const UNNAMED: &str = "session";

/// A session of one of the dbs read together, and its name in the
/// view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionName {
    /// Which of the dbs given, counted from 0.
    pub input: usize,
    /// The id the session recorded. Empty for series that recorded
    /// none.
    pub recorded: String,
    /// The name its series, executions and phases carry in the view.
    pub name: String,
}

impl SessionName {
    /// Whether the session recorded an id and reads under another
    /// name, because a session given before it has that id.
    pub fn renamed(&self) -> bool {
        !self.recorded.is_empty() && self.recorded != self.name
    }
}

/// The names given so far.
#[derive(Default)]
pub(super) struct Names {
    taken: BTreeSet<String>,
}

impl Names {
    /// Name the sessions one db recorded: each id by itself when no db
    /// before this one has it, and by the id with the first free
    /// `~n` otherwise. The empty id stands for the series that recorded
    /// none.
    pub(super) fn assign(&mut self, recorded: &BTreeSet<String>) -> BTreeMap<String, String> {
        let mut own: BTreeMap<String, String> = BTreeMap::new();
        // The ids no earlier db has are kept first, so that a name made
        // for another id of this db never takes one of them.
        for id in recorded {
            if !id.is_empty() && !self.taken.contains(id) {
                own.insert(id.clone(), id.clone());
            }
        }
        for id in recorded {
            if id.is_empty() || own.contains_key(id) {
                continue;
            }
            let name = self.numbered(id, recorded, &own);
            own.insert(id.clone(), name);
        }
        if recorded.contains("") {
            let mut ids = recorded.iter().filter(|id| !id.is_empty());
            let name = match (ids.next(), ids.next()) {
                // The db names one session, and these series are its.
                (Some(only), None) => own[only].clone(),
                _ if self.free(UNNAMED, recorded, &own) => UNNAMED.to_string(),
                _ => self.numbered(UNNAMED, recorded, &own),
            };
            own.insert(String::new(), name);
        }
        self.taken.extend(own.values().cloned());
        own
    }

    /// Whether no session read so far, and none of this db, has `name`.
    fn free(
        &self,
        name: &str,
        recorded: &BTreeSet<String>,
        own: &BTreeMap<String, String>,
    ) -> bool {
        !self.taken.contains(name)
            && !recorded.contains(name)
            && !own.values().any(|given| given == name)
    }

    /// `base` with the first `~n` that is free.
    fn numbered(
        &self,
        base: &str,
        recorded: &BTreeSet<String>,
        own: &BTreeMap<String, String>,
    ) -> String {
        (2usize..)
            .map(|n| format!("{base}~{n}"))
            .find(|name| self.free(name, recorded, own))
            .expect("an unbounded range has a free name")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(values: &[&str]) -> BTreeSet<String> {
        values.iter().map(|v| v.to_string()).collect()
    }

    fn named(own: &BTreeMap<String, String>, id: &str) -> String {
        own[id].clone()
    }

    #[test]
    fn an_id_no_earlier_db_has_is_kept() {
        let mut names = Names::default();
        assert_eq!(named(&names.assign(&ids(&["small"])), "small"), "small");
        assert_eq!(named(&names.assign(&ids(&["large"])), "large"), "large");
    }

    #[test]
    fn an_id_an_earlier_db_has_is_numbered_in_the_order_given() {
        let mut names = Names::default();
        names.assign(&ids(&["nightly"]));
        assert_eq!(
            named(&names.assign(&ids(&["nightly"])), "nightly"),
            "nightly~2"
        );
        assert_eq!(
            named(&names.assign(&ids(&["nightly"])), "nightly"),
            "nightly~3"
        );
    }

    #[test]
    fn a_made_name_never_takes_an_id_that_was_recorded() {
        let mut names = Names::default();
        names.assign(&ids(&["a"]));
        // This db recorded both `a` and an id spelt like the name `a`
        // would otherwise be given.
        let own = names.assign(&ids(&["a", "a~2"]));
        assert_eq!(named(&own, "a~2"), "a~2");
        assert_eq!(named(&own, "a"), "a~3");
    }

    #[test]
    fn series_with_no_id_are_the_session_their_db_names() {
        let mut names = Names::default();
        assert_eq!(named(&names.assign(&ids(&["", "a"])), ""), "a");
        // The same db given again: its session is numbered, and its
        // series with no id go with it.
        let again = names.assign(&ids(&["", "a"]));
        assert_eq!(named(&again, "a"), "a~2");
        assert_eq!(named(&again, ""), "a~2");
    }

    #[test]
    fn series_with_no_id_in_a_db_that_names_no_session_are_one_session() {
        let mut names = Names::default();
        assert_eq!(named(&names.assign(&ids(&[""])), ""), "session");
        assert_eq!(named(&names.assign(&ids(&[""])), ""), "session~2");
    }

    #[test]
    fn a_session_is_renamed_only_when_it_recorded_another_id() {
        let name = |recorded: &str, name: &str| SessionName {
            input: 0,
            recorded: recorded.to_string(),
            name: name.to_string(),
        };
        assert!(!name("a", "a").renamed());
        assert!(name("a", "a~2").renamed());
        assert!(!name("", "a").renamed());
    }
}
