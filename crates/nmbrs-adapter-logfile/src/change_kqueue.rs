// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The macOS change source: kqueue (SRD-117 §9.5).
//!
//! A vnode filter on the directory reports entries appearing and
//! going, which is how rotation shows. A vnode filter on the live file
//! reports writes, growth, renames and deletion. A user filter is the
//! closer's way to end a wait.
//!
//! Which descriptor an event named is not passed on: the reader's
//! check establishes what changed.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::change::{ChangeSource, Closer, Wake};

/// The identifier of the user filter the closer triggers.
const CLOSE_IDENT: libc::uintptr_t = 1;

const DIR_EVENTS: u32 = libc::NOTE_WRITE | libc::NOTE_RENAME | libc::NOTE_DELETE;
const FILE_EVENTS: u32 = libc::NOTE_WRITE
    | libc::NOTE_EXTEND
    | libc::NOTE_RENAME
    | libc::NOTE_DELETE
    | libc::NOTE_ATTRIB;

pub struct KqueueSource {
    queue: Arc<OwnedFd>,
    /// Open descriptors of what is watched. Closing one removes its filter.
    dir: Option<OwnedFd>,
    live: Option<OwnedFd>,
    closed: bool,
}

fn cvt(result: i32) -> io::Result<i32> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

/// One change to a kqueue's filters, or one event read from it.
fn event(ident: libc::uintptr_t, filter: i16, flags: u16, fflags: u32) -> libc::kevent {
    libc::kevent {
        ident,
        filter,
        flags,
        fflags,
        data: 0,
        udata: std::ptr::null_mut(),
    }
}

/// Apply one change to a kqueue.
fn apply(queue: i32, change: libc::kevent) -> io::Result<()> {
    // SAFETY: `change` is one valid `kevent`; no events are requested,
    // so the null event list of length 0 is never written.
    cvt(unsafe { libc::kevent(queue, &change, 1, std::ptr::null_mut(), 0, std::ptr::null()) })
        .map(|_| ())
}

impl KqueueSource {
    pub fn new() -> io::Result<Self> {
        // SAFETY: a plain system call returning a new descriptor or -1,
        // owned by exactly one `OwnedFd` from here.
        let queue = unsafe { OwnedFd::from_raw_fd(cvt(libc::kqueue())?) };
        apply(
            queue.as_raw_fd(),
            event(
                CLOSE_IDENT,
                libc::EVFILT_USER,
                libc::EV_ADD | libc::EV_CLEAR,
                0,
            ),
        )?;
        Ok(Self {
            queue: Arc::new(queue),
            dir: None,
            live: None,
            closed: false,
        })
    }

    /// Open `path` for event notification only and add a vnode filter on it.
    fn add(&self, path: &Path, fflags: u32) -> io::Result<OwnedFd> {
        let c_path = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path holds a NUL byte"))?;
        // SAFETY: `c_path` is a valid NUL-terminated string that
        // outlives the call; the result is a new descriptor or -1,
        // owned by exactly one `OwnedFd`.
        let fd = unsafe {
            OwnedFd::from_raw_fd(cvt(libc::open(
                c_path.as_ptr(),
                libc::O_EVTONLY | libc::O_CLOEXEC,
            ))?)
        };
        apply(
            self.queue.as_raw_fd(),
            event(
                fd.as_raw_fd() as libc::uintptr_t,
                libc::EVFILT_VNODE,
                libc::EV_ADD | libc::EV_CLEAR,
                fflags,
            ),
        )?;
        Ok(fd)
    }
}

impl ChangeSource for KqueueSource {
    fn kind(&self) -> &'static str {
        "kqueue"
    }

    fn watch(&mut self, dir: &Path, live: Option<&Path>) -> io::Result<()> {
        // Dropping the old descriptors removes their filters.
        self.dir = None;
        self.live = None;
        self.dir = Some(self.add(dir, DIR_EVENTS)?);
        if let Some(live) = live {
            self.live = Some(self.add(live, FILE_EVENTS)?);
        }
        Ok(())
    }

    fn wait(&mut self, limit: Duration) -> Wake {
        if self.closed {
            return Wake::Closed;
        }
        let timeout = libc::timespec {
            tv_sec: limit.as_secs().min(i32::MAX as u64) as libc::time_t,
            tv_nsec: libc::c_long::from(limit.subsec_nanos() as i32),
        };
        let mut events = [event(0, 0, 0, 0); 8];
        // SAFETY: no changes are passed, so the null change list of
        // length 0 is never read; `events` is valid for writes of its
        // length; `timeout` is a valid `timespec` for the call.
        let ready = unsafe {
            libc::kevent(
                self.queue.as_raw_fd(),
                std::ptr::null(),
                0,
                events.as_mut_ptr(),
                events.len() as i32,
                &timeout,
            )
        };
        if ready <= 0 {
            // A timeout, or a signal: either way the reader checks.
            return Wake::Elapsed;
        }
        let closing = events[..ready as usize]
            .iter()
            .any(|e| e.filter == libc::EVFILT_USER && e.ident == CLOSE_IDENT);
        if closing {
            self.closed = true;
            return Wake::Closed;
        }
        Wake::Hint
    }

    fn observed(&mut self, _new_bytes: bool) {}

    fn closer(&self) -> Closer {
        let queue = self.queue.clone();
        Arc::new(move || {
            // An error here means the queue is gone, and with it the wait.
            let _ = apply(
                queue.as_raw_fd(),
                event(CLOSE_IDENT, libc::EVFILT_USER, 0, libc::NOTE_TRIGGER),
            );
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
            "nmbrs-logfile-kqueue-{label}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const LIMIT: Duration = Duration::from_secs(20);

    #[test]
    fn a_write_a_create_and_a_rename_each_end_a_wait() {
        let dir = dir("events");
        let live = dir.join("app.log");
        let mut file = std::fs::File::create(&live).unwrap();
        let mut source = KqueueSource::new().unwrap();
        source.watch(&dir, Some(&live)).unwrap();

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
        let mut source = KqueueSource::new().unwrap();
        source.watch(&dir, None).unwrap();
        assert_eq!(source.wait(Duration::from_millis(30)), Wake::Elapsed);
    }

    #[test]
    fn closing_ends_the_wait() {
        let dir = dir("close");
        let mut source = KqueueSource::new().unwrap();
        source.watch(&dir, None).unwrap();
        let close = source.closer();
        let closer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            close();
        });
        assert_eq!(source.wait(LIMIT), Wake::Closed);
        assert_eq!(source.wait(LIMIT), Wake::Closed);
        closer.join().unwrap();
    }
}
