// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! How one computed value is shown: its title, unit, scale and
//! precision (SRD-116 §2).
//!
//! A table column, a `stat` item and a value quoted in text
//! (`[[ <metricsql> | unit=ms precision=2 ]]`) take exactly these
//! fields, so they are parsed here once and the three surfaces cannot
//! drift apart.

/// The unit a time value is stored in or displayed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeUnitName {
    /// Nanoseconds.
    Ns,
    /// Microseconds.
    Us,
    /// Milliseconds.
    Ms,
    /// Seconds.
    S,
}

impl TimeUnitName {
    /// The time unit a word names, or `None` when the word is a label
    /// for some other quantity (`QPS`, `rows`, `%`).
    pub fn parse(word: &str) -> Option<Self> {
        match word {
            "ns" => Some(Self::Ns),
            "us" | "µs" | "μs" => Some(Self::Us),
            "ms" => Some(Self::Ms),
            "s" => Some(Self::S),
            _ => None,
        }
    }

    /// Nanoseconds in one of this unit.
    pub fn nanos(self) -> f64 {
        match self {
            Self::Ns => 1.0,
            Self::Us => 1e3,
            Self::Ms => 1e6,
            Self::S => 1e9,
        }
    }

    /// The symbol printed in a heading or after a value.
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Ns => "ns",
            Self::Us => "µs",
            Self::Ms => "ms",
            Self::S => "s",
        }
    }
}

/// How a column's values are scaled for display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scale {
    /// A prefix is chosen for the column only when every non-zero
    /// cell is at least 1 in it.
    #[default]
    Auto,
    /// The value is printed as stored, with digit grouping.
    None,
    /// Every cell is divided by this prefix, which joins the unit in
    /// the heading.
    Prefix(ScalePrefix),
}

/// A decimal or binary prefix a column can be shown in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalePrefix {
    /// 10^3.
    K,
    /// 10^6.
    M,
    /// 10^9.
    G,
    /// 2^10.
    Ki,
    /// 2^20.
    Mi,
    /// 2^30.
    Gi,
}

impl ScalePrefix {
    /// What one unit of the prefix is worth.
    pub fn divisor(self) -> f64 {
        match self {
            Self::K => 1e3,
            Self::M => 1e6,
            Self::G => 1e9,
            Self::Ki => 1024.0,
            Self::Mi => 1024.0 * 1024.0,
            Self::Gi => 1024.0 * 1024.0 * 1024.0,
        }
    }

    /// The prefix as written.
    pub fn symbol(self) -> &'static str {
        match self {
            Self::K => "K",
            Self::M => "M",
            Self::G => "G",
            Self::Ki => "Ki",
            Self::Mi => "Mi",
            Self::Gi => "Gi",
        }
    }
}

/// The words `scale` accepts, for error messages and help.
pub const SCALE_WORDS: &[&str] = &["auto", "none", "K", "M", "G", "Ki", "Mi", "Gi"];

/// The words `stored` accepts.
pub const STORED_WORDS: &[&str] = &["ns", "us", "ms", "s"];

/// The presentation fields, in the order help lists them.
pub const PRESENTATION_FIELDS: &[&str] = &["title", "unit", "stored", "precision", "scale", "note"];

impl Scale {
    fn parse(word: &str) -> Option<Self> {
        Some(match word {
            "auto" => Self::Auto,
            "none" => Self::None,
            "K" => Self::Prefix(ScalePrefix::K),
            "M" => Self::Prefix(ScalePrefix::M),
            "G" => Self::Prefix(ScalePrefix::G),
            "Ki" => Self::Prefix(ScalePrefix::Ki),
            "Mi" => Self::Prefix(ScalePrefix::Mi),
            "Gi" => Self::Prefix(ScalePrefix::Gi),
            _ => return None,
        })
    }
}

/// How one computed value is shown.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Presentation {
    /// The heading text, used as written.
    pub title: Option<String>,
    /// The unit the values are displayed in, shown once in the
    /// heading. A time unit converts; anything else is a label.
    pub unit: Option<String>,
    /// The unit the query yields, when it cannot be read from the
    /// expression.
    pub stored: Option<TimeUnitName>,
    /// Digits after the decimal point, for every value.
    pub precision: Option<usize>,
    /// How the values are scaled.
    pub scale: Scale,
    /// A short definition, shown under the heading.
    pub note: Option<String>,
}

impl Presentation {
    /// Set one field from its name and its value as written.
    ///
    /// Returns `Ok(false)` when `field` is not a presentation field,
    /// so a caller with fields of its own (a column's `query`) can try
    /// those next. A known field with a value outside its set is an
    /// error that lists the set.
    pub fn set(&mut self, field: &str, value: &str) -> Result<bool, String> {
        let value = unquote(value.trim());
        match field {
            "title" => self.title = Some(value.to_string()),
            "unit" => self.unit = Some(value.to_string()),
            "note" => self.note = Some(value.to_string()),
            "stored" => {
                self.stored = Some(TimeUnitName::parse(value).ok_or_else(|| {
                    format!(
                        "`stored: {value}` is not a time unit; it is one of {}",
                        STORED_WORDS.join(", ")
                    )
                })?)
            }
            "precision" => {
                self.precision = Some(value.parse::<usize>().map_err(|_| {
                    format!("`precision: {value}` is not a count of digits after the decimal point")
                })?)
            }
            "scale" => {
                self.scale = Scale::parse(value).ok_or_else(|| {
                    format!(
                        "`scale: {value}` is not a scale; it is one of {}",
                        SCALE_WORDS.join(", ")
                    )
                })?
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Parse the `key=value` words that follow the `|` of a computed
    /// value (`unit=ms precision=2`). `title` and `note` have no
    /// meaning for a value inside a sentence and are refused.
    pub fn parse_inline(words: &str) -> Result<Self, String> {
        let mut out = Self::default();
        for word in words.split_whitespace() {
            let (field, value) = word.split_once('=').ok_or_else(|| {
                format!("`{word}` is not a `field=value` word (unit, stored, precision, scale)")
            })?;
            if matches!(field, "title" | "note") {
                return Err(format!(
                    "`{field}` has no meaning for a value inside text; \
                     the fields are unit, stored, precision, scale"
                ));
            }
            if !out.set(field, value)? {
                return Err(format!(
                    "`{field}` is not a presentation field; \
                     the fields are unit, stored, precision, scale"
                ));
            }
        }
        Ok(out)
    }

    /// The time unit `unit` names, if it names one.
    pub fn time_unit(&self) -> Option<TimeUnitName> {
        self.unit.as_deref().and_then(TimeUnitName::parse)
    }
}

/// Strip one pair of matching quotes around a value.
pub(crate) fn unquote(s: &str) -> &str {
    let s = s.trim();
    for q in ['"', '\''] {
        if s.len() >= 2 && s.starts_with(q) && s.ends_with(q) {
            return &s[1..s.len() - 1];
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_outside_its_set_names_the_set() {
        let mut p = Presentation::default();
        let err = p.set("scale", "kilo").unwrap_err();
        assert!(err.contains("auto, none, K, M, G, Ki, Mi, Gi"), "{err}");
        let err = p.set("stored", "minutes").unwrap_err();
        assert!(err.contains("ns, us, ms, s"), "{err}");
        assert!(p.set("precision", "two").is_err());
    }

    #[test]
    fn an_unknown_field_is_left_to_the_caller() {
        let mut p = Presentation::default();
        assert_eq!(p.set("query", "max(x)"), Ok(false));
        assert_eq!(p, Presentation::default());
    }

    #[test]
    fn a_title_is_used_as_written_less_its_quotes() {
        let mut p = Presentation::default();
        assert_eq!(p.set("title", "\"Peak QPS: best step\""), Ok(true));
        assert_eq!(p.title.as_deref(), Some("Peak QPS: best step"));
    }

    #[test]
    fn inline_words_set_the_fields_a_sentence_can_use() {
        let p = Presentation::parse_inline("unit=ms precision=2 scale=none").unwrap();
        assert_eq!(p.time_unit(), Some(TimeUnitName::Ms));
        assert_eq!(p.precision, Some(2));
        assert_eq!(p.scale, Scale::None);
        assert!(Presentation::parse_inline("title=x").is_err());
        assert!(Presentation::parse_inline("colour=red").is_err());
        assert!(Presentation::parse_inline("precision").is_err());
    }

    #[test]
    fn microseconds_are_written_either_way() {
        assert_eq!(TimeUnitName::parse("us"), Some(TimeUnitName::Us));
        assert_eq!(TimeUnitName::parse("µs"), Some(TimeUnitName::Us));
        assert_eq!(TimeUnitName::parse("QPS"), None);
    }
}
