// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A stamp format the workload states, `strftime`-style
//! (SRD-117 §3.3).

use super::{Civil, Zone, digits, month_by_name, read_offset};

/// One piece of a stated format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Token {
    Literal(Vec<u8>),
    Year,
    Month,
    MonthName,
    Day,
    Hour,
    Minute,
    Second,
    Fraction,
    Offset,
    EpochSeconds,
}

/// Parse a `strftime`-style format into tokens.
pub(super) fn parse_format(format: &str) -> Result<Vec<Token>, String> {
    let mut tokens: Vec<Token> = Vec::new();
    let mut literal: Vec<u8> = Vec::new();
    let mut bytes = format.bytes();
    while let Some(b) = bytes.next() {
        if b != b'%' {
            literal.push(b);
            continue;
        }
        let token = match bytes.next() {
            Some(b'%') => {
                literal.push(b'%');
                continue;
            }
            Some(b'Y') => Token::Year,
            Some(b'm') => Token::Month,
            Some(b'b') => Token::MonthName,
            Some(b'd') => Token::Day,
            Some(b'H') => Token::Hour,
            Some(b'M') => Token::Minute,
            Some(b'S') => Token::Second,
            Some(b'f') => Token::Fraction,
            Some(b'z') => Token::Offset,
            Some(b's') => Token::EpochSeconds,
            other => {
                return Err(format!(
                    "the timestamp format `{format}` uses `%{}`; the directives are %Y %m %b %d %H %M %S %f %z %s %%",
                    other.map_or(String::new(), |c| (c as char).to_string())
                ));
            }
        };
        if !literal.is_empty() {
            tokens.push(Token::Literal(std::mem::take(&mut literal)));
        }
        tokens.push(token);
    }
    if !literal.is_empty() {
        tokens.push(Token::Literal(literal));
    }
    let has = |t: &Token| tokens.contains(t);
    if !has(&Token::EpochSeconds)
        && !(has(&Token::Year)
            && (has(&Token::Month) || has(&Token::MonthName))
            && has(&Token::Day))
    {
        return Err(format!(
            "the timestamp format `{format}` does not give a whole date; it needs %Y, %m or %b, and %d, or %s"
        ));
    }
    Ok(tokens)
}

pub(super) fn read_stated(tokens: &[Token], text: &[u8], zone: Zone) -> Option<i64> {
    let mut civil = Civil {
        year: 1970,
        month: 1,
        day: 1,
        hour: 0,
        minute: 0,
        second: 0,
        nanos: 0,
    };
    let mut offset = None;
    let mut epoch = None;
    let mut pos = 0;
    for token in tokens {
        let rest = text.get(pos..)?;
        pos += match token {
            Token::Literal(l) => rest.starts_with(l).then_some(l.len())?,
            Token::Year => {
                civil.year = i64::from(digits(rest, 4)?);
                4
            }
            Token::Month => {
                civil.month = digits(rest, 2)?;
                2
            }
            Token::MonthName => {
                civil.month = month_by_name(rest)?;
                3
            }
            Token::Day => {
                civil.day = digits(rest, 2)?;
                2
            }
            Token::Hour => {
                civil.hour = digits(rest, 2)?;
                2
            }
            Token::Minute => {
                civil.minute = digits(rest, 2)?;
                2
            }
            Token::Second => {
                civil.second = digits(rest, 2)?;
                2
            }
            Token::Fraction => {
                let count = rest.iter().take_while(|b| b.is_ascii_digit()).count();
                if count == 0 {
                    return None;
                }
                civil.nanos = (0..9).fold(0u32, |acc, i| {
                    acc * 10
                        + rest
                            .get(i)
                            .filter(|_| i < count)
                            .map_or(0, |b| u32::from(b - b'0'))
                });
                count
            }
            Token::Offset => {
                let (seconds, used) = read_offset(rest)?;
                offset = Some(seconds);
                used
            }
            Token::EpochSeconds => {
                let count = rest.iter().take_while(|b| b.is_ascii_digit()).count();
                epoch = Some(
                    std::str::from_utf8(&rest[..count])
                        .ok()?
                        .parse::<i64>()
                        .ok()?,
                );
                count
            }
        };
    }
    match epoch {
        Some(seconds) => seconds
            .checked_mul(1_000_000_000)?
            .checked_add(i64::from(civil.nanos)),
        None => civil.to_ns(offset, zone),
    }
}
