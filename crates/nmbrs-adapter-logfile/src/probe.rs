// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Looking into a file without reading it through (SRD-117 §3.3 to
//! §3.5): the first lines, for inferring the stamp format; the first
//! and last stamps, for the order check; and the offset of the first
//! line at or after a time, found by bisection.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use memchr::{memchr, memrchr};

use crate::timestamp::Stamp;

/// How much of a file's head or tail is read to find a stamped line.
const WINDOW: u64 = 64 << 10;

/// How many lines the format inference samples.
pub const SAMPLE_LINES: usize = 32;

/// Read up to `length` bytes of `file` from `offset`.
fn read_at(file: &mut File, offset: u64, length: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(length as usize);
    file.seek(SeekFrom::Start(offset))?;
    file.take(length).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The first lines of a file, without their newlines.
pub fn head_lines(path: &Path, max_lines: usize) -> io::Result<Vec<Vec<u8>>> {
    let bytes = read_at(&mut File::open(path)?, 0, WINDOW)?;
    Ok(bytes
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
        .take(max_lines)
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line).to_vec())
        .collect())
}

/// The stamp of the first stamped line in a file's head.
pub fn first_stamp(path: &Path, stamp: &Stamp) -> io::Result<Option<i64>> {
    let bytes = read_at(&mut File::open(path)?, 0, WINDOW)?;
    Ok(bytes
        .split(|b| *b == b'\n')
        .find_map(|line| stamp.read(line)))
}

/// The stamp of the last stamped line in a file's tail.
pub fn last_stamp(path: &Path, stamp: &Stamp) -> io::Result<Option<i64>> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    let from = length.saturating_sub(WINDOW);
    let bytes = read_at(&mut file, from, WINDOW)?;
    // When the window starts mid-file, its first piece is the tail of
    // a line and not a line.
    let skip = usize::from(from > 0);
    Ok(bytes
        .split(|b| *b == b'\n')
        .skip(skip)
        .filter_map(|line| stamp.read(line))
        .last())
}

/// The offset of the first line of `path` stamped at or after
/// `target`, or the file's length when there is none. Lines with no
/// stamp belong to the stamped line before them and are not counted.
///
/// The file is bisected on byte offsets, each probe reading forward to
/// the next stamped line, so a large file is not scanned.
pub fn first_offset_at_or_after(path: &Path, stamp: &Stamp, target: i64) -> io::Result<u64> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    // `low` is always the start of a line known to precede the answer,
    // or 0. `high` is at or beyond the answer.
    let (mut low, mut high) = (0u64, length);
    while high - low > 2 * WINDOW {
        let middle = low + (high - low) / 2;
        let block = read_at(&mut file, middle, WINDOW)?;
        let Some(probe) = first_stamped_line(&block, stamp, true) else {
            // No stamped line within reach of the probe: stop bisecting
            // and read forward from what is known.
            break;
        };
        let line_start = middle + probe.offset as u64;
        if probe.at >= target {
            high = line_start;
        } else {
            low = line_start + probe.length as u64;
        }
    }
    scan_forward(&mut file, low, length, stamp, target)
}

/// A stamped line found in a block.
struct Probe {
    /// Where the line starts in the block.
    offset: usize,
    /// The line's length with its newline.
    length: usize,
    at: i64,
}

/// The first stamped line in `block`. With `skip_first`, the block's
/// first piece is taken as the tail of a line and passed over.
fn first_stamped_line(block: &[u8], stamp: &Stamp, skip_first: bool) -> Option<Probe> {
    let mut start = if skip_first {
        memchr(b'\n', block)? + 1
    } else {
        0
    };
    while start < block.len() {
        let end = memchr(b'\n', &block[start..]).map_or(block.len(), |i| start + i);
        if let Some(at) = stamp.read(&block[start..end]) {
            return Some(Probe {
                offset: start,
                length: (end - start + 1).min(block.len() - start),
                at,
            });
        }
        start = end + 1;
    }
    None
}

/// Read forward from the line start `from` for the first line stamped
/// at or after `target`.
fn scan_forward(
    file: &mut File,
    from: u64,
    length: u64,
    stamp: &Stamp,
    target: i64,
) -> io::Result<u64> {
    let mut offset = from;
    while offset < length {
        let block = read_at(file, offset, WINDOW)?;
        if block.is_empty() {
            break;
        }
        // Only whole lines are judged; a line cut by the block's end
        // is read again from its start. A block with no newline at all
        // is one line longer than the window, taken as it stands.
        let whole = match memrchr(b'\n', &block) {
            Some(last) => last + 1,
            None => block.len(),
        };
        let mut start = 0;
        while start < whole {
            let end = memchr(b'\n', &block[start..whole]).map_or(whole, |i| start + i);
            if stamp
                .read(&block[start..end])
                .is_some_and(|at| at >= target)
            {
                return Ok(offset + start as u64);
            }
            start = end + 1;
        }
        offset += whole as u64;
    }
    Ok(length)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timestamp::Zone;
    use std::io::Write;
    use std::path::PathBuf;

    fn dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nmbrs-logfile-probe-{label}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const SECOND: i64 = 1_000_000_000;
    /// 2026-12-03T00:00:00Z.
    const DAY: i64 = 1_796_256_000 * SECOND;

    fn stamp() -> Stamp {
        Stamp::infer(&[b"2026-12-03 00:00:00 x".as_slice()], Zone::Utc).unwrap()
    }

    /// A line stamped `second` seconds into the day, padded to `width`.
    fn line(second: u64, width: usize) -> String {
        let text = format!(
            "2026-12-03 {:02}:{:02}:{:02} event {second}",
            second / 3600,
            (second / 60) % 60,
            second % 60
        );
        format!("{text:<width$}\n")
    }

    #[test]
    fn head_lines_and_bounding_stamps() {
        let path = dir("bounds").join("app.log");
        let mut file = File::create(&path).unwrap();
        for second in 10..20 {
            file.write_all(line(second, 40).as_bytes()).unwrap();
            file.write_all(b"    a continuation line\n").unwrap();
        }
        let lines = head_lines(&path, 3).unwrap();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with(b"2026-12-03 00:00:10"));
        assert_eq!(
            first_stamp(&path, &stamp()).unwrap(),
            Some(DAY + 10 * SECOND)
        );
        assert_eq!(
            last_stamp(&path, &stamp()).unwrap(),
            Some(DAY + 19 * SECOND)
        );
    }

    #[test]
    fn a_file_with_no_stamps_has_no_bounds() {
        let path = dir("unstamped").join("app.log");
        std::fs::write(&path, b"plain\nlines\n").unwrap();
        assert_eq!(first_stamp(&path, &stamp()).unwrap(), None);
        assert_eq!(last_stamp(&path, &stamp()).unwrap(), None);
    }

    #[test]
    fn the_first_line_at_or_after_a_time_is_found_in_a_small_file() {
        let path = dir("small").join("app.log");
        let text: String = (0..10).map(|s| line(s * 10, 40)).collect();
        std::fs::write(&path, &text).unwrap();
        let at =
            |second: i64| first_offset_at_or_after(&path, &stamp(), DAY + second * SECOND).unwrap();
        assert_eq!(at(0), 0);
        assert_eq!(at(30), 3 * 41);
        assert_eq!(at(31), 4 * 41, "between two lines, the later one");
        assert_eq!(at(1000), text.len() as u64, "after every line, the end");
    }

    #[test]
    fn bisection_finds_the_line_in_a_file_much_larger_than_its_window() {
        let path = dir("large").join("app.log");
        let width = 200;
        let count = 20_000u64;
        let mut file = std::io::BufWriter::new(File::create(&path).unwrap());
        for second in 0..count {
            file.write_all(line(second, width).as_bytes()).unwrap();
            if second % 7 == 0 {
                file.write_all(b"    a continuation line with no stamp of its own\n")
                    .unwrap();
            }
        }
        file.flush().unwrap();
        drop(file);
        assert!(std::fs::metadata(&path).unwrap().len() > 20 * WINDOW);

        for wanted in [0u64, 1, 6999, 7000, 7001, 13_337, count - 1] {
            let offset =
                first_offset_at_or_after(&path, &stamp(), DAY + wanted as i64 * SECOND).unwrap();
            let found = read_at(&mut File::open(&path).unwrap(), offset, 64).unwrap();
            let expected = line(wanted, width);
            assert!(
                found.starts_with(&expected.as_bytes()[..40]),
                "second {wanted}: found {:?}",
                String::from_utf8_lossy(&found)
            );
        }
        let end =
            first_offset_at_or_after(&path, &stamp(), DAY + (count as i64 + 5) * SECOND).unwrap();
        assert_eq!(end, std::fs::metadata(&path).unwrap().len());
    }
}
