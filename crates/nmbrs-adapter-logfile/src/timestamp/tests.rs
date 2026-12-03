// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Tests of stamp inference and reading.

use super::*;

const SECOND: i64 = 1_000_000_000;
/// 2026-12-03T14:07:55Z.
const BASE: i64 = 1_796_306_875 * SECOND;

fn sample(lines: &[&str]) -> Vec<Vec<u8>> {
    lines.iter().map(|l| l.as_bytes().to_vec()).collect()
}

fn infer(lines: &[&str]) -> Option<Stamp> {
    let owned = sample(lines);
    let refs: Vec<&[u8]> = owned.iter().map(Vec::as_slice).collect();
    Stamp::infer(&refs, Zone::Utc)
}

#[test]
fn iso_stamps_are_inferred_and_read() {
    let stamp = infer(&[
        "2026-12-03 14:07:55,123 INFO a",
        "2026-12-03 14:07:56,000 INFO b",
    ])
    .expect("inferred");
    assert_eq!(stamp.describe(), "ISO 8601 at column 1");
    assert_eq!(
        stamp.read(b"2026-12-03 14:07:55,123 INFO a"),
        Some(BASE + 123_000_000)
    );
    assert_eq!(
        stamp.read(b"2026-12-03T14:07:55.5Z x"),
        Some(BASE + 500_000_000)
    );
    assert_eq!(stamp.read(b"2026-12-03T16:07:55+02:00 x"), Some(BASE));
    assert_eq!(stamp.read(b"    at com.example.Frame(File.java:10)"), None);
}

#[test]
fn a_stamp_inside_a_prefix_is_found_at_its_position() {
    let stamp = infer(&["[2026-12-03T14:07:55Z] up", "[2026-12-03T14:07:56Z] up"]).unwrap();
    assert_eq!(stamp.describe(), "ISO 8601 at column 2");
    assert_eq!(stamp.read(b"[2026-12-03T14:07:55Z] up"), Some(BASE));
    let stamp = infer(&["INFO  2026-12-03 14:07:55 x", "WARN  2026-12-03 14:07:55 y"]).unwrap();
    assert_eq!(stamp.read(b"INFO  2026-12-03 14:07:55 x"), Some(BASE));
}

#[test]
fn common_log_and_epoch_formats_are_in_the_catalogue() {
    let stamp = infer(&[r#"10.0.0.1 - - [03/Dec/2026:14:07:55 +0000] "GET /""#]).unwrap();
    assert_eq!(
        stamp.read(br#"10.0.0.1 - - [03/Dec/2026:14:07:55 +0000] "GET /""#),
        Some(BASE)
    );
    let stamp = infer(&["1796306875.250 start", "1796306876.000 next"]).unwrap();
    assert_eq!(
        stamp.read(b"1796306875.250 start"),
        Some(BASE + 250_000_000)
    );
    let stamp = infer(&["1796306875000 start"]).unwrap();
    assert_eq!(stamp.read(b"1796306875000 start"), Some(BASE));
}

#[test]
fn a_format_most_lines_lack_is_not_taken() {
    assert!(
        infer(&[
            "no stamp",
            "none here",
            "2026-12-03 14:07:55 one",
            "still none"
        ])
        .is_none()
    );
    assert!(infer(&[]).is_none());
    // Three in four is enough: a continuation line among stamped ones.
    assert!(
        infer(&[
            "2026-12-03 14:07:55 a",
            "2026-12-03 14:07:55 b",
            "   continuation",
            "2026-12-03 14:07:55 c",
        ])
        .is_some()
    );
}

#[test]
fn a_stated_format_is_placed_by_the_sample() {
    let owned = sample(&[
        "host app 03-12-2026 14.07.55 up",
        "host app 03-12-2026 14.07.56 up",
    ]);
    let refs: Vec<&[u8]> = owned.iter().map(Vec::as_slice).collect();
    let stamp = Stamp::stated("%d-%m-%Y %H.%M.%S", &refs, Zone::Utc).unwrap();
    assert_eq!(stamp.read(b"host app 03-12-2026 14.07.55 up"), Some(BASE));
    let err = Stamp::stated("%d-%m-%Y", &[b"nothing".as_slice()], Zone::Utc).unwrap_err();
    assert!(err.contains("not carried at one position"), "{err}");
    let err = Stamp::stated("%H:%M", &refs, Zone::Utc).unwrap_err();
    assert!(err.contains("does not give a whole date"), "{err}");
    let err = Stamp::stated("%Q", &refs, Zone::Utc).unwrap_err();
    assert!(err.contains("uses `%Q`"), "{err}");
}

#[test]
fn a_zoneless_stamp_is_read_in_the_given_zone() {
    let line = b"2026-12-03 14:07:55 x";
    let read = |zone| Stamp::infer(&[line.as_slice()], zone).unwrap().read(line);
    assert_eq!(read(Zone::Utc), Some(BASE));
    assert_eq!(read(Zone::Fixed(3600)), Some(BASE - 3600 * SECOND));
    assert!(read(Zone::Local).is_some());
    assert_eq!(Zone::parse("+05:30"), Ok(Zone::Fixed(19_800)));
    assert_eq!(Zone::parse("UTC"), Ok(Zone::Utc));
    assert!(Zone::parse("Europe/Paris").is_err());
}

#[test]
fn impossible_dates_are_not_stamps() {
    let stamp = infer(&["2026-12-03 14:07:55 x"]).unwrap();
    assert_eq!(stamp.read(b"2026-13-03 14:07:55 x"), None);
    assert_eq!(stamp.read(b"2026-12-03 25:07:55 x"), None);
}
