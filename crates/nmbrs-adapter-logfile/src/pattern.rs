// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The `pattern:` rule form (SRD-117 §5.1): literal text with typed
//! fields in angle brackets, as in
//! `Flushed <rows:u64> rows in <ms:f64>ms`.
//!
//! A pattern compiles to its literals and one field reader per gap. No
//! regex engine runs for it. Matching starts from the pattern's longest
//! literal, the *anchor*, which is also the literal the chunk scan
//! looks for, and works outward from each place the anchor occurs.

use memchr::memmem;

/// The type a field's text is read as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldType {
    U64,
    I64,
    F64,
    Bool,
    Str,
}

impl FieldType {
    /// Parse a type name as written in a pattern field or a `fields:` map.
    pub fn parse(name: &str) -> Result<Self, String> {
        Ok(match name {
            "u64" => Self::U64,
            "i64" => Self::I64,
            "f64" => Self::F64,
            "bool" => Self::Bool,
            "str" => Self::Str,
            other => {
                return Err(format!(
                    "unknown field type '{other}'; the types are u64, i64, f64, bool, str"
                ));
            }
        })
    }

    /// Whether the type is a number an instrument can record.
    pub fn is_numeric(self) -> bool {
        matches!(self, Self::U64 | Self::I64 | Self::F64)
    }

    /// Read `text` as this type. `None` when it does not parse:
    /// an overflowing integer, or a `str` that is not UTF-8.
    pub fn read(self, text: &[u8]) -> Option<Val> {
        match self {
            Self::U64 => parse_u64(text).map(Val::U64),
            Self::I64 => parse_i64(text).map(Val::I64),
            Self::F64 => std::str::from_utf8(text).ok()?.parse().ok().map(Val::F64),
            Self::Bool => match text {
                b"true" => Some(Val::Bool(true)),
                b"false" => Some(Val::Bool(false)),
                _ => None,
            },
            Self::Str => std::str::from_utf8(text)
                .ok()
                .map(|s| Val::Str(s.to_string())),
        }
    }
}

/// A field's value.
#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    U64(u64),
    I64(i64),
    F64(f64),
    Bool(bool),
    Str(String),
}

impl Val {
    /// The value as JSON, for a result body.
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            Self::U64(v) => (*v).into(),
            Self::I64(v) => (*v).into(),
            Self::F64(v) => serde_json::Number::from_f64(*v)
                .map(serde_json::Value::Number)
                .unwrap_or(serde_json::Value::Null),
            Self::Bool(v) => (*v).into(),
            Self::Str(v) => v.clone().into(),
        }
    }

    /// The value as a number, for an instrument. `None` for `bool` and `str`.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::U64(v) => Some(*v as f64),
            Self::I64(v) => Some(*v as f64),
            Self::F64(v) => Some(*v),
            Self::Bool(_) | Self::Str(_) => None,
        }
    }
}

/// Decimal digits to a `u64`, straight from the bytes. `None` on an
/// empty run, a non-digit, or overflow.
pub fn parse_u64(text: &[u8]) -> Option<u64> {
    if text.is_empty() {
        return None;
    }
    let mut value: u64 = 0;
    for &b in text {
        if !b.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
    }
    Some(value)
}

fn parse_i64(text: &[u8]) -> Option<i64> {
    let (negative, digits) = match text.first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let magnitude = parse_u64(digits)?;
    if negative {
        0i64.checked_sub_unsigned(magnitude)
    } else {
        i64::try_from(magnitude).ok()
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Segment {
    Literal(Vec<u8>),
    /// A typed field. `slot` is its index among the kept fields, or
    /// `None` for `<_>`.
    Field {
        ty: FieldType,
        slot: Option<usize>,
    },
}

/// The most named fields a pattern may have.
pub const MAX_FIELDS: usize = 16;

/// A compiled `pattern:`.
#[derive(Debug, Clone)]
pub struct Pattern {
    segments: Vec<Segment>,
    /// Index into `segments` of the anchor literal.
    anchor: usize,
    starts_line: bool,
    ends_line: bool,
    fields: Vec<(String, FieldType)>,
}

/// What matching one line against a pattern found.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// The line does not have the pattern's shape.
    NoMatch,
    /// The line matched and every field parsed.
    Match(Vec<Val>),
    /// The line has the shape, but the field at this index did not
    /// parse as its type.
    FieldError(usize),
}

impl Pattern {
    /// Compile a pattern's text.
    pub fn compile(text: &str) -> Result<Self, String> {
        let mut source = text;
        let starts_line = source.starts_with('^');
        if starts_line {
            source = &source[1..];
        }
        let ends_line = source.ends_with('$') && !source.ends_with("\\$");
        if ends_line {
            source = &source[..source.len() - 1];
        }

        let mut segments: Vec<Segment> = Vec::new();
        let mut fields: Vec<(String, FieldType)> = Vec::new();
        let mut literal: Vec<u8> = Vec::new();
        let mut chars = source.char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            match c {
                '\\' => match chars.next() {
                    Some((_, escaped)) => {
                        let mut buf = [0u8; 4];
                        literal.extend_from_slice(escaped.encode_utf8(&mut buf).as_bytes());
                    }
                    None => return Err("a pattern cannot end with a lone `\\`".into()),
                },
                '<' => {
                    let close = source[at..]
                        .find('>')
                        .ok_or_else(|| format!("the field opened at column {} is never closed with `>`; write `\\<` for a literal `<`", at + 1))?;
                    let body = &source[at + 1..at + close];
                    while chars.peek().is_some_and(|(i, _)| *i <= at + close) {
                        chars.next();
                    }
                    if !literal.is_empty() {
                        segments.push(Segment::Literal(std::mem::take(&mut literal)));
                    } else if matches!(segments.last(), Some(Segment::Field { .. })) {
                        return Err(format!(
                            "the field `<{body}>` follows another field with no literal text between them, so nothing says where the first ends"
                        ));
                    }
                    let (name, ty) = if body == "_" {
                        (None, FieldType::Str)
                    } else {
                        let (name, ty) = body.split_once(':').ok_or_else(|| {
                            format!("the field `<{body}>` needs a type, as in `<{body}:u64>`")
                        })?;
                        if !is_identifier(name) {
                            return Err(format!("the field name '{name}' is not an identifier"));
                        }
                        (Some(name.to_string()), FieldType::parse(ty)?)
                    };
                    let slot = match name {
                        Some(name) => {
                            if fields.iter().any(|(n, _)| *n == name) {
                                return Err(format!("the field '{name}' appears twice"));
                            }
                            if fields.len() == MAX_FIELDS {
                                return Err(format!(
                                    "a pattern may name at most {MAX_FIELDS} fields; use `<_>` for text that is not needed"
                                ));
                            }
                            fields.push((name, ty));
                            Some(fields.len() - 1)
                        }
                        None => None,
                    };
                    segments.push(Segment::Field { ty, slot });
                }
                other => {
                    let mut buf = [0u8; 4];
                    literal.extend_from_slice(other.encode_utf8(&mut buf).as_bytes());
                }
            }
        }
        if !literal.is_empty() {
            segments.push(Segment::Literal(literal));
        }

        let anchor = segments
            .iter()
            .enumerate()
            .filter_map(|(i, s)| match s {
                Segment::Literal(l) => Some((i, l.len())),
                Segment::Field { .. } => None,
            })
            .max_by_key(|(i, len)| (*len, std::cmp::Reverse(*i)))
            .map(|(i, _)| i)
            .ok_or("a pattern needs some literal text; fields alone match any line")?;

        Ok(Self {
            segments,
            anchor,
            starts_line,
            ends_line,
            fields,
        })
    }

    /// The literal a matching line must hold. The chunk scan searches
    /// for it.
    pub fn anchor(&self) -> &[u8] {
        match &self.segments[self.anchor] {
            Segment::Literal(l) => l,
            Segment::Field { .. } => unreachable!("the anchor is chosen among literals"),
        }
    }

    /// The pattern's named fields, in order.
    pub fn fields(&self) -> &[(String, FieldType)] {
        &self.fields
    }

    /// Match one line, which carries no newline.
    pub fn match_line(&self, line: &[u8]) -> Outcome {
        let anchor = self.anchor();
        let mut field_error: Option<usize> = None;
        for at in memmem::find_iter(line, anchor) {
            // On the stack: matching a line allocates nothing but the
            // values it yields.
            let mut slots: [Option<&[u8]>; MAX_FIELDS] = [None; MAX_FIELDS];
            let raw = &mut slots[..self.fields.len()];
            if !self.backward(line, at, raw) || !self.forward(line, at + anchor.len(), raw) {
                continue;
            }
            let mut vals = Vec::with_capacity(raw.len());
            let mut failed = None;
            for (i, text) in raw.iter().enumerate() {
                match text.and_then(|t| self.fields[i].1.read(t)) {
                    Some(v) => vals.push(v),
                    None => {
                        failed = Some(i);
                        break;
                    }
                }
            }
            match failed {
                None => return Outcome::Match(vals),
                Some(i) => field_error = field_error.or(Some(i)),
            }
        }
        match field_error {
            Some(i) => Outcome::FieldError(i),
            None => Outcome::NoMatch,
        }
    }

    /// Match the segments after the anchor, from `pos`.
    fn forward<'l>(&self, line: &'l [u8], mut pos: usize, raw: &mut [Option<&'l [u8]>]) -> bool {
        let after = &self.segments[self.anchor + 1..];
        for (i, segment) in after.iter().enumerate() {
            match segment {
                Segment::Literal(l) => {
                    if !line[pos..].starts_with(l) {
                        return false;
                    }
                    pos += l.len();
                }
                Segment::Field { ty, slot } => {
                    let end = match (ty, after.get(i + 1)) {
                        (FieldType::Str, Some(Segment::Literal(next))) => {
                            match memmem::find(&line[pos..], next) {
                                Some(offset) => pos + offset,
                                None => return false,
                            }
                        }
                        (FieldType::Str, _) => line.len(),
                        _ => pos + token_len(*ty, &line[pos..]),
                    };
                    if end == pos && *ty != FieldType::Str {
                        return false;
                    }
                    if let Some(slot) = slot {
                        raw[*slot] = Some(&line[pos..end]);
                    }
                    pos = end;
                }
            }
        }
        !self.ends_line || pos == line.len()
    }

    /// Match the segments before the anchor, backward from `pos`.
    fn backward<'l>(&self, line: &'l [u8], mut pos: usize, raw: &mut [Option<&'l [u8]>]) -> bool {
        let before = &self.segments[..self.anchor];
        for (i, segment) in before.iter().enumerate().rev() {
            match segment {
                Segment::Literal(l) => {
                    if !line[..pos].ends_with(l) {
                        return false;
                    }
                    pos -= l.len();
                }
                Segment::Field { ty, slot } => {
                    let start = match (ty, i.checked_sub(1).map(|p| &before[p])) {
                        (FieldType::Str, Some(Segment::Literal(prev))) => {
                            match memmem::rfind(&line[..pos], prev) {
                                Some(offset) => offset + prev.len(),
                                None => return false,
                            }
                        }
                        (FieldType::Str, _) => 0,
                        _ => pos - token_len_backward(*ty, &line[..pos]),
                    };
                    if start == pos && *ty != FieldType::Str {
                        return false;
                    }
                    if let Some(slot) = slot {
                        raw[*slot] = Some(&line[start..pos]);
                    }
                    pos = start;
                }
            }
        }
        !self.starts_line || pos == 0
    }
}

/// Whether `name` is an identifier: a letter or `_`, then letters,
/// digits and `_`.
pub fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The length of the longest prefix of `text` that reads as `ty`.
fn token_len(ty: FieldType, text: &[u8]) -> usize {
    let digits = |from: usize| {
        text[from..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count()
    };
    match ty {
        FieldType::U64 => digits(0),
        FieldType::I64 => {
            let sign = usize::from(matches!(text.first(), Some(b'-' | b'+')));
            match digits(sign) {
                0 => 0,
                n => sign + n,
            }
        }
        FieldType::F64 => {
            let sign = usize::from(matches!(text.first(), Some(b'-' | b'+')));
            let whole = digits(sign);
            if whole == 0 {
                return 0;
            }
            let mut end = sign + whole;
            if text.get(end) == Some(&b'.') {
                let fraction = digits(end + 1);
                if fraction > 0 {
                    end += 1 + fraction;
                }
            }
            if matches!(text.get(end), Some(b'e' | b'E')) {
                let exp_sign = usize::from(matches!(text.get(end + 1), Some(b'-' | b'+')));
                let exponent = digits(end + 1 + exp_sign);
                if exponent > 0 {
                    end += 1 + exp_sign + exponent;
                }
            }
            end
        }
        FieldType::Bool => {
            if text.starts_with(b"true") {
                4
            } else if text.starts_with(b"false") {
                5
            } else {
                0
            }
        }
        FieldType::Str => text.len(),
    }
}

/// The length of the longest suffix of `text` that reads as `ty`.
fn token_len_backward(ty: FieldType, text: &[u8]) -> usize {
    match ty {
        FieldType::Bool => {
            if text.ends_with(b"true") {
                4
            } else if text.ends_with(b"false") {
                5
            } else {
                0
            }
        }
        FieldType::Str => text.len(),
        _ => {
            // The widest run of characters a number can hold, then the
            // longest suffix of it that is one whole number.
            let run = text
                .iter()
                .rev()
                .take_while(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E'))
                .count();
            let candidate = &text[text.len() - run..];
            (0..run)
                .find(|skip| token_len(ty, &candidate[*skip..]) == run - skip)
                .map_or(0, |skip| run - skip)
        }
    }
}

#[cfg(test)]
mod tests;
