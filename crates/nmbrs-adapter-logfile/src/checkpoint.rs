// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The last-seen checkpoint (SRD-117 §3.6).
//!
//! A tail records where it has read to, so a later one can go on from
//! there. A [`Position`] names the file by identity, which survives a
//! rename by rotation, and carries a hash of the bytes just before the
//! offset, which catches a file that was rewritten or replaced at the
//! same identity. A position that fails either test is not trusted.
//!
//! It is kept in two places: the session's checkpoint log, for a
//! resumed session, and a state file per tail under the sessions root,
//! for the next new session.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::fileset::FileId;

/// How many bytes before the offset the hash covers.
const HASH_SPAN: u64 = 256;

/// Where a tail has read to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    /// The tail's key (§3.6).
    pub key: String,
    /// The file's name when it was read. For the log; identity finds it.
    pub file: String,
    pub id: FileId,
    /// Just past the last complete line read.
    pub offset: u64,
    /// That line's timestamp, when the log's format is known.
    pub last_at: Option<i64>,
    /// A hash of the bytes before `offset`.
    pub hash: u64,
}

/// FNV-1a, 64 bit. Stable across builds and platforms, which a hash
/// kept in a file must be.
pub fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// The key a tail's position is kept under: a digest of its name,
/// directory and file pattern.
pub fn tail_key(name: &str, file: &str) -> String {
    format!("{:016x}", fnv1a(format!("{name}\0{file}").as_bytes()))
}

/// The hash of the bytes of `file` just before `offset`.
pub fn hash_before(file: &mut std::fs::File, offset: u64) -> std::io::Result<u64> {
    let span = offset.min(HASH_SPAN);
    let mut bytes = vec![0u8; span as usize];
    file.seek(SeekFrom::Start(offset - span))?;
    file.read_exact(&mut bytes)?;
    Ok(fnv1a(&bytes))
}

/// The session's side of the checkpoint: its own checkpoint log.
pub trait SessionLog: Send + Sync {
    /// Write a position to the session's checkpoint log.
    fn record(&self, position: &Position);
    /// The latest position this session recorded under `key`, when the
    /// session is a resumed one.
    fn resumed(&self, key: &str) -> Option<Position>;
}

/// Where a tail's position is read from and written to.
#[derive(Clone, Default)]
pub struct Store {
    /// The state file directory, `<sessions-root>/.logfile`.
    state_dir: Option<PathBuf>,
    session: Option<Arc<dyn SessionLog>>,
}

impl Store {
    pub fn new(state_dir: Option<PathBuf>, session: Option<Arc<dyn SessionLog>>) -> Self {
        Self { state_dir, session }
    }

    fn state_file(&self, key: &str) -> Option<PathBuf> {
        self.state_dir
            .as_ref()
            .map(|dir| dir.join(format!("{key}.json")))
    }

    /// The position to resume from: this session's own when it has
    /// one, else the last any session left.
    pub fn load(&self, key: &str) -> Result<Option<Position>, String> {
        if let Some(position) = self.session.as_ref().and_then(|s| s.resumed(key)) {
            return Ok(Some(position));
        }
        let Some(path) = self.state_file(key) else {
            return Ok(None);
        };
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| {
                format!(
                    "the position file '{}' is not readable: {e}",
                    path.display()
                )
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!(
                "reading the position file '{}': {e}",
                path.display()
            )),
        }
    }

    /// Record a position in both places. The state file is replaced by
    /// rename, so a reader never sees half of one.
    pub fn save(&self, position: &Position) -> Result<(), String> {
        if let Some(session) = &self.session {
            session.record(position);
        }
        let Some(path) = self.state_file(&position.key) else {
            return Ok(());
        };
        write_replacing(&path, position)
            .map_err(|e| format!("writing the position file '{}': {e}", path.display()))
    }
}

fn write_replacing(path: &Path, position: &Position) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let staged = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(
        &staged,
        serde_json::to_vec_pretty(position).map_err(std::io::Error::other)?,
    )?;
    std::fs::rename(&staged, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nmbrs-logfile-checkpoint-{label}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn position(offset: u64) -> Position {
        Position {
            key: tail_key("server", "/var/log/app.log"),
            file: "app.log".into(),
            id: FileId { dev: 1, ino: 2 },
            offset,
            last_at: Some(42),
            hash: 7,
        }
    }

    #[test]
    fn a_position_survives_the_state_file() {
        let store = Store::new(Some(dir("state").join(".logfile")), None);
        let key = position(0).key;
        store.save(&position(10)).unwrap();
        store.save(&position(20)).unwrap();
        assert_eq!(store.load(&key).unwrap(), Some(position(20)));
        assert_eq!(store.load("0000000000000000").unwrap(), None);
    }

    #[test]
    fn a_resumed_session_reads_its_own_position_first() {
        struct Log(Mutex<Vec<Position>>);
        impl SessionLog for Log {
            fn record(&self, position: &Position) {
                self.0.lock().unwrap().push(position.clone());
            }
            fn resumed(&self, key: &str) -> Option<Position> {
                self.0
                    .lock()
                    .unwrap()
                    .iter()
                    .rev()
                    .find(|p| p.key == key)
                    .cloned()
            }
        }
        let log = Arc::new(Log(Mutex::new(vec![position(5)])));
        let state_dir = dir("resumed").join(".logfile");
        Store::new(Some(state_dir.clone()), None)
            .save(&position(99))
            .unwrap();
        let store = Store::new(Some(state_dir), Some(log.clone()));
        assert_eq!(store.load(&position(0).key).unwrap(), Some(position(5)));
        store.save(&position(6)).unwrap();
        assert_eq!(
            log.0.lock().unwrap().len(),
            2,
            "a save reaches the session log"
        );
    }

    #[test]
    fn a_store_with_nowhere_to_keep_a_position_keeps_none() {
        let store = Store::default();
        store.save(&position(1)).unwrap();
        assert_eq!(store.load(&position(0).key).unwrap(), None);
    }

    #[test]
    fn the_hash_covers_the_bytes_before_the_offset() {
        let path = dir("hash").join("app.log");
        std::fs::write(&path, b"first line\nsecond line\n").unwrap();
        let mut file = std::fs::File::open(&path).unwrap();
        let at_first = hash_before(&mut file, 11).unwrap();
        assert_eq!(at_first, fnv1a(b"first line\n"));
        assert_ne!(at_first, hash_before(&mut file, 23).unwrap());
        assert_eq!(hash_before(&mut file, 0).unwrap(), fnv1a(b""));
    }

    #[test]
    fn the_key_depends_on_the_name_and_the_pattern() {
        assert_eq!(tail_key("a", "/x/y"), tail_key("a", "/x/y"));
        assert_ne!(tail_key("a", "/x/y"), tail_key("b", "/x/y"));
        assert_ne!(tail_key("a", "/x/y"), tail_key("a", "/x/z"));
        assert_eq!(tail_key("a", "/x/y").len(), 16);
    }
}
