// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! How a log stamps its lines (SRD-117 §3.3).
//!
//! A [`Stamp`] is a format, the byte position it sits at in a line, and
//! the zone to read a zoneless stamp in. It is either inferred from a
//! sample of the log's first lines against a fixed catalogue, or built
//! from a format string the workload states. Reading a stamp is a parse
//! at one known position: no search, and no allocation.
//!
//! Times are nanoseconds since the Unix epoch.

/// How far into a line a stamp may begin.
const SEARCH_WINDOW: usize = 64;

/// The share of sampled lines that must carry a format at one position
/// for it to be taken as the log's format.
const AGREEMENT: (usize, usize) = (3, 4);

/// The zone a stamp with no zone of its own is read in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    /// The host's zone, with its daylight-saving rules.
    Local,
    Utc,
    /// A fixed offset east of UTC, in seconds.
    Fixed(i32),
}

impl Zone {
    /// Parse `timezone:`: `local`, `UTC`, or an offset such as `+05:30`.
    pub fn parse(text: &str) -> Result<Self, String> {
        match text.trim() {
            "local" => Ok(Self::Local),
            "UTC" | "utc" | "Z" => Ok(Self::Utc),
            other => match read_offset(other.as_bytes()) {
                Some((seconds, used)) if used == other.len() => Ok(Self::Fixed(seconds)),
                _ => Err(format!(
                    "`timezone: {text}` is not `local`, `UTC` or an offset such as `+05:30`"
                )),
            },
        }
    }
}

/// A stamp format.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Format {
    /// ISO 8601 / RFC 3339: `2026-12-03 14:07:55,123`, `T` or space,
    /// fraction after `.` or `,`, optional zone.
    Iso,
    /// Common log format: `03/Dec/2026:14:07:55 +0000`.
    CommonLog,
    /// Epoch seconds or milliseconds as the line's first token.
    Epoch,
    /// A format the workload stated.
    Stated(Vec<Token>),
}

impl Format {
    /// The catalogue, in the order inference tries it.
    const CATALOGUE: [Format; 3] = [Format::Iso, Format::CommonLog, Format::Epoch];

    fn name(&self) -> &'static str {
        match self {
            Self::Iso => "ISO 8601",
            Self::CommonLog => "common log format",
            Self::Epoch => "epoch",
            Self::Stated(_) => "the stated format",
        }
    }

    /// Read this format at the start of `text`.
    fn read(&self, text: &[u8], zone: Zone) -> Option<i64> {
        match self {
            Self::Iso => read_iso(text, zone),
            Self::CommonLog => read_common_log(text, zone),
            Self::Epoch => read_epoch(text),
            Self::Stated(tokens) => read_stated(tokens, text, zone),
        }
    }
}

/// A format at a position: everything needed to read a line's stamp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamp {
    format: Format,
    position: usize,
    zone: Zone,
}

impl Stamp {
    /// Infer the format from a sample of lines, or `None` when no
    /// catalogue format is carried by enough of them at one position.
    pub fn infer(lines: &[&[u8]], zone: Zone) -> Option<Self> {
        Format::CATALOGUE
            .iter()
            .find_map(|format| Self::locate(format.clone(), lines, zone))
    }

    /// Build a stamp from a stated `strftime`-style format, placed by
    /// the same sample.
    pub fn stated(format: &str, lines: &[&[u8]], zone: Zone) -> Result<Self, String> {
        let tokens = parse_format(format)?;
        Self::locate(Format::Stated(tokens), lines, zone).ok_or_else(|| {
            format!(
                "the stated format `{format}` is not carried at one position by at least {} in {} of the first {} line(s)",
                AGREEMENT.0,
                AGREEMENT.1,
                lines.len()
            )
        })
    }

    /// Find the position at which enough of `lines` carry `format`.
    fn locate(format: Format, lines: &[&[u8]], zone: Zone) -> Option<Self> {
        if lines.is_empty() {
            return None;
        }
        let window = if format == Format::Epoch {
            1
        } else {
            SEARCH_WINDOW
        };
        let mut votes: Vec<(usize, usize)> = Vec::new();
        for line in lines {
            let found =
                (0..window.min(line.len())).find(|at| format.read(&line[*at..], zone).is_some());
            if let Some(at) = found {
                match votes.iter_mut().find(|(p, _)| *p == at) {
                    Some((_, n)) => *n += 1,
                    None => votes.push((at, 1)),
                }
            }
        }
        let (position, count) = votes
            .into_iter()
            .max_by_key(|(p, n)| (*n, std::cmp::Reverse(*p)))?;
        (count * AGREEMENT.1 >= lines.len() * AGREEMENT.0).then_some(Self {
            format,
            position,
            zone,
        })
    }

    /// The stamp of `line`, or `None` when it carries none here.
    pub fn read(&self, line: &[u8]) -> Option<i64> {
        self.format.read(line.get(self.position..)?, self.zone)
    }

    /// A short description, for the log.
    pub fn describe(&self) -> String {
        format!("{} at column {}", self.format.name(), self.position + 1)
    }
}

/// The current time, in nanoseconds since the epoch.
pub fn now_ns() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as i64)
}

/// The calendar fields of a stamp, before a zone is applied.
#[derive(Debug, Clone, Copy)]
struct Civil {
    year: i64,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    nanos: u32,
}

impl Civil {
    fn valid(&self) -> bool {
        (1..=12).contains(&self.month)
            && (1..=31).contains(&self.day)
            && self.hour < 24
            && self.minute < 60
            && self.second < 61
    }

    /// Nanoseconds since the epoch, given the stamp's own offset or,
    /// lacking one, the zone to read it in.
    fn to_ns(self, own_offset: Option<i32>, zone: Zone) -> Option<i64> {
        if !self.valid() {
            return None;
        }
        let as_utc = days_from_civil(self.year, self.month, self.day) * 86_400
            + i64::from(self.hour) * 3600
            + i64::from(self.minute) * 60
            + i64::from(self.second);
        let seconds = match (own_offset, zone) {
            (Some(offset), _) | (None, Zone::Fixed(offset)) => as_utc - i64::from(offset),
            (None, Zone::Utc) => as_utc,
            (None, Zone::Local) => local_to_epoch(self)?,
        };
        seconds
            .checked_mul(1_000_000_000)?
            .checked_add(i64::from(self.nanos))
    }
}

/// Days from 1970-01-01 to a proleptic Gregorian date.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let year_of_era = y.rem_euclid(400);
    let shifted_month = (i64::from(month) + 9) % 12;
    let day_of_year = (153 * shifted_month + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Epoch seconds of a wall-clock time in the host's zone, by the C
/// library's rules for it.
fn local_to_epoch(civil: Civil) -> Option<i64> {
    // SAFETY: `tm` is plain data; zeroed is a valid value for every
    // field, and `mktime` reads only the fields set below.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = i32::try_from(civil.year - 1900).ok()?;
    tm.tm_mon = civil.month as i32 - 1;
    tm.tm_mday = civil.day as i32;
    tm.tm_hour = civil.hour as i32;
    tm.tm_min = civil.minute as i32;
    tm.tm_sec = civil.second as i32;
    tm.tm_isdst = -1;
    // SAFETY: `tm` is a valid, exclusively borrowed `tm`.
    let seconds = unsafe { libc::mktime(&mut tm) };
    (seconds != -1 || (civil.year == 1969 && civil.month == 12)).then_some(seconds as i64)
}

/// Exactly `n` decimal digits at the start of `text`.
fn digits(text: &[u8], n: usize) -> Option<u32> {
    let run = text.get(..n)?;
    run.iter().all(u8::is_ascii_digit).then(|| {
        run.iter()
            .fold(0u32, |acc, b| acc * 10 + u32::from(b - b'0'))
    })
}

/// A fraction of a second after `.` or `,`: nanoseconds and bytes used.
fn read_fraction(text: &[u8]) -> (u32, usize) {
    if !matches!(text.first(), Some(b'.' | b',')) {
        return (0, 0);
    }
    let count = text[1..].iter().take_while(|b| b.is_ascii_digit()).count();
    if count == 0 {
        return (0, 0);
    }
    let mut nanos = 0u32;
    for i in 0..9 {
        nanos = nanos * 10
            + text
                .get(1 + i)
                .filter(|_| i < count)
                .map_or(0, |b| u32::from(b - b'0'));
    }
    (nanos, 1 + count)
}

/// A zone offset: `Z`, `+HH`, `+HHMM` or `+HH:MM`. Seconds east and
/// bytes used.
fn read_offset(text: &[u8]) -> Option<(i32, usize)> {
    match text.first()? {
        b'Z' => Some((0, 1)),
        sign @ (b'+' | b'-') => {
            let hours = digits(&text[1..], 2)?;
            let (minutes, used) = match text.get(3) {
                Some(b':') => (digits(text.get(4..)?, 2)?, 6),
                Some(b) if b.is_ascii_digit() => (digits(&text[3..], 2)?, 5),
                _ => (0, 3),
            };
            if hours > 14 || minutes > 59 {
                return None;
            }
            let seconds = (hours * 3600 + minutes * 60) as i32;
            Some((if *sign == b'-' { -seconds } else { seconds }, used))
        }
        _ => None,
    }
}

fn read_iso(text: &[u8], zone: Zone) -> Option<i64> {
    if text.len() < 19 || text[4] != b'-' || text[7] != b'-' {
        return None;
    }
    if !matches!(text[10], b'T' | b' ') || text[13] != b':' || text[16] != b':' {
        return None;
    }
    let mut civil = Civil {
        year: i64::from(digits(text, 4)?),
        month: digits(&text[5..], 2)?,
        day: digits(&text[8..], 2)?,
        hour: digits(&text[11..], 2)?,
        minute: digits(&text[14..], 2)?,
        second: digits(&text[17..], 2)?,
        nanos: 0,
    };
    let (nanos, used) = read_fraction(&text[19..]);
    civil.nanos = nanos;
    let rest = &text[19 + used..];
    let rest = rest
        .strip_prefix(b" ")
        .filter(|r| matches!(r.first(), Some(b'+' | b'-')))
        .unwrap_or(rest);
    civil.to_ns(read_offset(rest).map(|(offset, _)| offset), zone)
}

const MONTHS: [&[u8; 3]; 12] = [
    b"Jan", b"Feb", b"Mar", b"Apr", b"May", b"Jun", b"Jul", b"Aug", b"Sep", b"Oct", b"Nov", b"Dec",
];

fn month_by_name(text: &[u8]) -> Option<u32> {
    let name = text.get(..3)?;
    MONTHS
        .iter()
        .position(|m| m.eq_ignore_ascii_case(name))
        .map(|i| i as u32 + 1)
}

fn read_common_log(text: &[u8], zone: Zone) -> Option<i64> {
    if text.len() < 20 || text[2] != b'/' || text[6] != b'/' || text[11] != b':' {
        return None;
    }
    if text[14] != b':' || text[17] != b':' {
        return None;
    }
    let civil = Civil {
        day: digits(text, 2)?,
        month: month_by_name(&text[3..])?,
        year: i64::from(digits(&text[7..], 4)?),
        hour: digits(&text[12..], 2)?,
        minute: digits(&text[15..], 2)?,
        second: digits(&text[18..], 2)?,
        nanos: 0,
    };
    let offset = text
        .get(20)
        .filter(|b| **b == b' ')
        .and_then(|_| read_offset(&text[21..]));
    civil.to_ns(offset.map(|(o, _)| o), zone)
}

fn read_epoch(text: &[u8]) -> Option<i64> {
    let count = text.iter().take_while(|b| b.is_ascii_digit()).count();
    let whole: i64 = std::str::from_utf8(&text[..count]).ok()?.parse().ok()?;
    match count {
        10 => {
            let (nanos, _) = read_fraction(&text[10..]);
            whole
                .checked_mul(1_000_000_000)?
                .checked_add(i64::from(nanos))
        }
        13 => whole.checked_mul(1_000_000),
        _ => None,
    }
}

mod stated;
use stated::{Token, parse_format, read_stated};

#[cfg(test)]
mod tests;
