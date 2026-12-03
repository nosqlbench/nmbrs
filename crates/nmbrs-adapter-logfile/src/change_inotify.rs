// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The Linux change source: inotify (SRD-117 §9.5).
//!
//! The directory is watched for files appearing, moving and going,
//! which is how rotation shows. The live file is watched for writes.
//! The directory is deliberately not watched for writes, since that
//! would hint on every write to every other file in it.
//!
//! Event payloads are read and discarded. Which file an event named is
//! not passed on: the reader's check establishes what changed.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::change::{ChangeSource, Closer, Wake};

const DIR_EVENTS: u32 = libc::IN_CREATE | libc::IN_MOVED_FROM | libc::IN_MOVED_TO | libc::IN_DELETE;
const FILE_EVENTS: u32 =
    libc::IN_MODIFY | libc::IN_MOVE_SELF | libc::IN_DELETE_SELF | libc::IN_ATTRIB;

pub struct InotifySource {
    inotify: OwnedFd,
    /// An eventfd the closer writes to, ending a wait.
    wake: Arc<OwnedFd>,
    dir_watch: Option<i32>,
    file_watch: Option<i32>,
    closed: bool,
}

fn cvt(result: i32) -> io::Result<i32> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

impl InotifySource {
    pub fn new() -> io::Result<Self> {
        // SAFETY: plain system calls returning a new descriptor or -1;
        // each descriptor is owned by exactly one `OwnedFd` from here.
        let inotify = unsafe {
            OwnedFd::from_raw_fd(cvt(libc::inotify_init1(
                libc::IN_NONBLOCK | libc::IN_CLOEXEC,
            ))?)
        };
        // SAFETY: as above.
        let wake = unsafe {
            OwnedFd::from_raw_fd(cvt(libc::eventfd(
                0,
                libc::EFD_NONBLOCK | libc::EFD_CLOEXEC,
            ))?)
        };
        Ok(Self {
            inotify,
            wake: Arc::new(wake),
            dir_watch: None,
            file_watch: None,
            closed: false,
        })
    }

    fn add(&self, path: &Path, mask: u32) -> io::Result<i32> {
        let c_path = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path holds a NUL byte"))?;
        // SAFETY: `c_path` is a valid NUL-terminated string that
        // outlives the call, and the descriptor is open.
        cvt(unsafe { libc::inotify_add_watch(self.inotify.as_raw_fd(), c_path.as_ptr(), mask) })
    }

    fn remove(&self, watch: Option<i32>) {
        if let Some(watch) = watch {
            // SAFETY: the descriptor is open. A watch the kernel has
            // already dropped (its file was deleted) fails with EINVAL,
            // which is the outcome wanted.
            unsafe { libc::inotify_rm_watch(self.inotify.as_raw_fd(), watch) };
        }
    }

    /// Read and discard everything queued on a descriptor.
    fn drain(fd: i32) {
        let mut buffer = [0u8; 4096];
        loop {
            // SAFETY: `buffer` is valid for writes of its length, and
            // the descriptor is open and non-blocking.
            let read = unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
            if read <= 0 {
                return;
            }
        }
    }
}

impl ChangeSource for InotifySource {
    fn kind(&self) -> &'static str {
        "inotify"
    }

    fn watch(&mut self, dir: &Path, live: Option<&Path>) -> io::Result<()> {
        let (old_dir, old_file) = (self.dir_watch.take(), self.file_watch.take());
        self.remove(old_dir);
        self.remove(old_file);
        self.dir_watch = Some(self.add(dir, DIR_EVENTS)?);
        if let Some(live) = live {
            self.file_watch = Some(self.add(live, FILE_EVENTS)?);
        }
        Ok(())
    }

    fn wait(&mut self, limit: Duration) -> Wake {
        if self.closed {
            return Wake::Closed;
        }
        let mut fds = [
            libc::pollfd {
                fd: self.inotify.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: self.wake.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let timeout = i32::try_from(limit.as_millis()).unwrap_or(i32::MAX).max(1);
        // SAFETY: `fds` is a valid array of two `pollfd` for the call.
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
        if fds[1].revents != 0 {
            self.closed = true;
            return Wake::Closed;
        }
        if ready > 0 && fds[0].revents != 0 {
            Self::drain(self.inotify.as_raw_fd());
            return Wake::Hint;
        }
        // A timeout, or a signal: either way the reader checks.
        Wake::Elapsed
    }

    fn observed(&mut self, _new_bytes: bool) {}

    fn closer(&self) -> Closer {
        let wake = self.wake.clone();
        Arc::new(move || {
            let one: u64 = 1;
            // SAFETY: `one` is eight valid bytes, which is what an
            // eventfd write takes; the descriptor is kept open by the Arc.
            unsafe { libc::write(wake.as_raw_fd(), (&raw const one).cast(), 8) };
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;

    fn dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nmbrs-logfile-inotify-{label}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const LIMIT: Duration = Duration::from_secs(20);

    /// A source watching `dir` and `live`, or `None` when the host has
    /// no inotify instance or watch left to give. Those are per-user
    /// limits shared with every other process of the user, so a busy
    /// machine can be out of them through no fault of this code. A
    /// tail answers that by polling, which `tests/following.rs`
    /// covers; these tests are about a source that is watching.
    fn watching(dir: &Path, live: Option<&Path>) -> Option<InotifySource> {
        let exhausted = |e: &io::Error| {
            matches!(
                e.raw_os_error(),
                Some(libc::ENOSPC | libc::EMFILE | libc::ENFILE)
            )
        };
        let attempt = InotifySource::new().and_then(|mut source| {
            source.watch(dir, live)?;
            Ok(source)
        });
        match attempt {
            Ok(source) => Some(source),
            Err(e) if exhausted(&e) => {
                eprintln!("not run: the host has no inotify capacity left ({e})");
                None
            }
            Err(e) => panic!("inotify could not watch {}: {e}", dir.display()),
        }
    }

    #[test]
    fn a_write_a_create_and_a_rename_each_end_a_wait() {
        let dir = dir("events");
        let live = dir.join("app.log");
        let mut file = std::fs::File::create(&live).unwrap();
        let Some(mut source) = watching(&dir, Some(&live)) else {
            return;
        };

        file.write_all(b"line\n").unwrap();
        assert_eq!(source.wait(LIMIT), Wake::Hint, "a write to the live file");

        std::fs::write(dir.join("app.log.new"), b"").unwrap();
        assert_eq!(
            source.wait(LIMIT),
            Wake::Hint,
            "a file created in the directory"
        );

        std::fs::rename(&live, dir.join("app.log.1")).unwrap();
        assert_eq!(source.wait(LIMIT), Wake::Hint, "the live file renamed");
    }

    #[test]
    fn with_nothing_happening_a_wait_elapses_at_its_limit() {
        let dir = dir("quiet");
        let Some(mut source) = watching(&dir, None) else {
            return;
        };
        assert_eq!(source.wait(Duration::from_millis(30)), Wake::Elapsed);
    }

    #[test]
    fn closing_ends_the_wait() {
        let dir = dir("close");
        let Some(mut source) = watching(&dir, None) else {
            return;
        };
        let close = source.closer();
        let closer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            close();
        });
        assert_eq!(source.wait(LIMIT), Wake::Closed);
        assert_eq!(source.wait(LIMIT), Wake::Closed);
        closer.join().unwrap();
    }

    #[test]
    fn a_directory_that_does_not_exist_cannot_be_watched() {
        let mut source = InotifySource::new().unwrap();
        assert!(
            source
                .watch(Path::new("/nonexistent-nmbrs-dir"), None)
                .is_err()
        );
    }
}
