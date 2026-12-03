// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Durations and sizes as the adapter's fields write them (SRD-117
//! §3.7).
//!
//! A duration always carries its unit. Elsewhere in nmbrs a bare
//! number in a time field means seconds; these values are mostly
//! sub-second, so a bare number is refused instead of guessed at.

use std::time::Duration;

/// Parse a duration written with a unit: `250ms`, `10s`, `5m`, `1h`.
pub fn parse_duration(field: &str, text: &str) -> Result<Duration, String> {
    let t = text.trim();
    let split = t
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(t.len());
    let (number, unit) = t.split_at(split);
    let value: f64 = number.parse().map_err(|_| {
        format!("`{field}: {text}` is not a duration; write a number and a unit, as in `250ms`")
    })?;
    let seconds = match unit.trim() {
        "ns" => value / 1e9,
        "us" => value / 1e6,
        "ms" => value / 1e3,
        "s" => value,
        "m" => value * 60.0,
        "h" => value * 3600.0,
        "" => {
            return Err(format!(
                "`{field}: {text}` has no unit; write `{text}ms`, `{text}s`, `{text}m` or `{text}h`"
            ));
        }
        other => {
            return Err(format!(
                "`{field}: {text}` has the unknown unit '{other}'; the units are ns, us, ms, s, m, h"
            ));
        }
    };
    if !seconds.is_finite() || seconds < 0.0 {
        return Err(format!("`{field}: {text}` is not a usable duration"));
    }
    Ok(Duration::from_secs_f64(seconds))
}

/// Parse a byte size: `4096`, `64KiB`, `1MiB`, `256KB`.
pub fn parse_size(field: &str, text: &str) -> Result<usize, String> {
    let t = text.trim();
    let split = t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
    let (number, unit) = t.split_at(split);
    let value: usize = number.parse().map_err(|_| {
        format!("`{field}: {text}` is not a size; write a whole number and a unit, as in `256KiB`")
    })?;
    let scale: usize = match unit.trim() {
        "" | "B" => 1,
        "KiB" | "K" => 1 << 10,
        "MiB" | "M" => 1 << 20,
        "GiB" | "G" => 1 << 30,
        "KB" => 1_000,
        "MB" => 1_000_000,
        "GB" => 1_000_000_000,
        other => {
            return Err(format!(
                "`{field}: {text}` has the unknown unit '{other}'; the units are B, KiB, MiB, GiB, KB, MB, GB"
            ));
        }
    };
    value
        .checked_mul(scale)
        .ok_or_else(|| format!("`{field}: {text}` is too large"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_carry_a_unit() {
        assert_eq!(
            parse_duration("t", "250ms").unwrap(),
            Duration::from_millis(250)
        );
        assert_eq!(parse_duration("t", "5m").unwrap(), Duration::from_secs(300));
        assert_eq!(
            parse_duration("t", "1.5s").unwrap(),
            Duration::from_millis(1500)
        );
        let err = parse_duration("idle_interval", "250").unwrap_err();
        assert!(err.contains("has no unit"), "{err}");
        assert!(parse_duration("t", "3 fortnights").is_err());
    }

    #[test]
    fn sizes_read_binary_and_decimal_units() {
        assert_eq!(parse_size("chunk", "256KiB").unwrap(), 256 * 1024);
        assert_eq!(parse_size("chunk", "4096").unwrap(), 4096);
        assert_eq!(parse_size("chunk", "1MB").unwrap(), 1_000_000);
        assert!(parse_size("chunk", "1 furlong").is_err());
    }
}
