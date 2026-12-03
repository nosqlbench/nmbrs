// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Where the reader's wait gets its reason to check the log again
//! (SRD-117 §3.8, §9.5).
//!
//! The reader works in rounds: check the log, read what the check
//! found, wait. Only the wait differs by platform, and it is behind
//! the [`ChangeSource`] trait so the reader loop is written once.
//!
//! A source hints that the log *may* have changed. It never says what
//! changed, and the reader never acts on a hint without checking. That
//! is why the sources are interchangeable: a source that hints when
//! nothing happened costs a check, and one that never hints costs
//! delay bounded by the wait's limit. Neither costs a line.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Why a wait ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wake {
    /// The log may have changed. A hint, never a fact.
    Hint,
    /// The time limit passed with no hint.
    Elapsed,
    /// The tail is closing.
    Closed,
}

/// Ends a source's wait from another thread, with [`Wake::Closed`].
pub type Closer = Arc<dyn Fn() + Send + Sync>;

/// Where the reader's wait gets its reason to check again.
pub trait ChangeSource: Send {
    /// The mechanism's name, for `logfile_watch` and the log.
    fn kind(&self) -> &'static str;
    /// Watch this directory and this live file from now on, in place
    /// of whatever was watched before. Called when the tail opens and
    /// after each rotation.
    fn watch(&mut self, dir: &Path, live: Option<&Path>) -> std::io::Result<()>;
    /// Wait until the log may have changed, `limit` passes, or the
    /// tail closes. Never returns later than `limit`.
    fn wait(&mut self, limit: Duration) -> Wake;
    /// What the previous check found, so a source that paces itself
    /// can choose its next wait.
    fn observed(&mut self, new_bytes: bool);
    /// A handle that ends the current and every later wait.
    fn closer(&self) -> Closer;
}

/// `watch:` as the workload writes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Watch {
    /// Kernel notification where the platform has it, else polling.
    Auto,
    Poll,
}

impl Watch {
    pub fn parse(text: &str) -> Result<Self, String> {
        match text {
            "auto" => Ok(Self::Auto),
            "poll" => Ok(Self::Poll),
            other => Err(format!("`watch: {other}` is not `auto` or `poll`")),
        }
    }
}

/// A closed flag a waiting thread can sleep on.
#[derive(Default)]
struct Latch {
    closed: Mutex<bool>,
    wake: Condvar,
}

impl Latch {
    fn close(&self) {
        *self.closed.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.wake.notify_all();
    }

    /// Sleep for `time`. `true` when closed.
    fn sleep(&self, time: Duration) -> bool {
        let guard = self.closed.lock().unwrap_or_else(|e| e.into_inner());
        let (guard, _) = self
            .wake
            .wait_timeout_while(guard, time, |closed| !*closed)
            .unwrap_or_else(|e| e.into_inner());
        *guard
    }
}

/// Polling: the wait is a timed sleep, short while the log grows and
/// lengthening while it does not. Works everywhere.
pub struct PollSource {
    busy: Duration,
    idle: Duration,
    next: Duration,
    latch: Arc<Latch>,
}

impl PollSource {
    pub fn new(busy: Duration, idle: Duration) -> Self {
        Self {
            busy,
            idle: idle.max(busy),
            next: busy,
            latch: Arc::new(Latch::default()),
        }
    }
}

impl ChangeSource for PollSource {
    fn kind(&self) -> &'static str {
        "poll"
    }

    fn watch(&mut self, _dir: &Path, _live: Option<&Path>) -> std::io::Result<()> {
        Ok(())
    }

    fn wait(&mut self, limit: Duration) -> Wake {
        if self.latch.sleep(self.next.min(limit)) {
            Wake::Closed
        } else {
            Wake::Elapsed
        }
    }

    fn observed(&mut self, new_bytes: bool) {
        self.next = if new_bytes {
            self.busy
        } else {
            (self.next * 2).min(self.idle)
        };
    }

    fn closer(&self) -> Closer {
        let latch = self.latch.clone();
        Arc::new(move || latch.close())
    }
}

/// A source that returns a chosen sequence of wakes, then [`Wake::Elapsed`]
/// for ever. It never looks at the file system. The reader's tests use
/// it to show that what is read does not depend on the wakes.
pub struct ScriptedSource {
    script: std::collections::VecDeque<Wake>,
    closed: Arc<AtomicBool>,
    pause: Duration,
}

impl ScriptedSource {
    /// `pause` is slept on each wait, so a test loop does not spin.
    pub fn new(script: impl IntoIterator<Item = Wake>, pause: Duration) -> Self {
        Self {
            script: script.into_iter().collect(),
            closed: Arc::new(AtomicBool::new(false)),
            pause,
        }
    }
}

impl ChangeSource for ScriptedSource {
    fn kind(&self) -> &'static str {
        "scripted"
    }

    fn watch(&mut self, _dir: &Path, _live: Option<&Path>) -> std::io::Result<()> {
        Ok(())
    }

    fn wait(&mut self, limit: Duration) -> Wake {
        if self.closed.load(Ordering::Acquire) {
            return Wake::Closed;
        }
        std::thread::sleep(self.pause.min(limit));
        if self.closed.load(Ordering::Acquire) {
            return Wake::Closed;
        }
        self.script.pop_front().unwrap_or(Wake::Elapsed)
    }

    fn observed(&mut self, _new_bytes: bool) {}

    fn closer(&self) -> Closer {
        let closed = self.closed.clone();
        Arc::new(move || closed.store(true, Ordering::Release))
    }
}

/// The intervals a tail's waits use.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Intervals {
    pub busy: Duration,
    pub idle: Duration,
    pub guard: Duration,
}

/// Build the source `watch` asks for. With [`Watch::Auto`] that is the
/// platform's notifying source when one exists and can be set up, and
/// otherwise polling, with the reason it was not.
pub fn select(watch: Watch, intervals: Intervals) -> (Box<dyn ChangeSource>, Option<String>) {
    let poll =
        || Box::new(PollSource::new(intervals.busy, intervals.idle)) as Box<dyn ChangeSource>;
    match watch {
        Watch::Poll => (poll(), None),
        Watch::Auto => match notifying() {
            Ok(source) => (source, None),
            Err(reason) => (poll(), Some(reason)),
        },
    }
}

#[cfg(target_os = "linux")]
fn notifying() -> Result<Box<dyn ChangeSource>, String> {
    crate::change_inotify::InotifySource::new()
        .map(|s| Box::new(s) as Box<dyn ChangeSource>)
        .map_err(|e| format!("inotify could not be set up: {e}"))
}

#[cfg(target_os = "macos")]
fn notifying() -> Result<Box<dyn ChangeSource>, String> {
    crate::change_kqueue::KqueueSource::new()
        .map(|s| Box::new(s) as Box<dyn ChangeSource>)
        .map_err(|e| format!("kqueue could not be set up: {e}"))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn notifying() -> Result<Box<dyn ChangeSource>, String> {
    Err("this platform has no change notification the adapter uses".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn polling_shortens_after_new_bytes_and_lengthens_without() {
        let mut source = PollSource::new(Duration::from_millis(2), Duration::from_millis(16));
        assert_eq!(source.next, Duration::from_millis(2));
        source.observed(false);
        source.observed(false);
        assert_eq!(source.next, Duration::from_millis(8));
        source.observed(false);
        source.observed(false);
        assert_eq!(
            source.next,
            Duration::from_millis(16),
            "capped at the idle interval"
        );
        source.observed(true);
        assert_eq!(source.next, Duration::from_millis(2));
        assert_eq!(source.wait(Duration::from_secs(1)), Wake::Elapsed);
    }

    #[test]
    fn a_wait_never_outlasts_its_limit() {
        let mut source = PollSource::new(Duration::from_secs(60), Duration::from_secs(60));
        let started = Instant::now();
        assert_eq!(source.wait(Duration::from_millis(5)), Wake::Elapsed);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn closing_ends_a_wait_at_once_and_every_wait_after() {
        let mut source = PollSource::new(Duration::from_secs(60), Duration::from_secs(60));
        let close = source.closer();
        let closer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            close();
        });
        let started = Instant::now();
        assert_eq!(source.wait(Duration::from_secs(60)), Wake::Closed);
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(source.wait(Duration::from_secs(60)), Wake::Closed);
        closer.join().unwrap();
    }

    #[test]
    fn a_scripted_source_plays_its_wakes_then_elapses() {
        let mut source =
            ScriptedSource::new([Wake::Hint, Wake::Elapsed, Wake::Hint], Duration::ZERO);
        let limit = Duration::from_millis(1);
        assert_eq!(source.wait(limit), Wake::Hint);
        assert_eq!(source.wait(limit), Wake::Elapsed);
        assert_eq!(source.wait(limit), Wake::Hint);
        assert_eq!(source.wait(limit), Wake::Elapsed);
        (source.closer())();
        assert_eq!(source.wait(limit), Wake::Closed);
    }

    #[test]
    fn auto_selects_a_source_and_poll_selects_polling() {
        let intervals = Intervals {
            busy: Duration::from_millis(1),
            idle: Duration::from_millis(2),
            guard: Duration::from_millis(5),
        };
        let (source, reason) = select(Watch::Poll, intervals);
        assert_eq!(source.kind(), "poll");
        assert!(reason.is_none());
        let (source, reason) = select(Watch::Auto, intervals);
        let native = if cfg!(target_os = "linux") {
            "inotify"
        } else if cfg!(target_os = "macos") {
            "kqueue"
        } else {
            "poll"
        };
        // The native source, or polling with the reason it was not
        // used: a host can be out of notification capacity, which is a
        // per-user limit shared with every other process.
        match reason {
            None => assert_eq!(source.kind(), native),
            Some(reason) => {
                assert_eq!(source.kind(), "poll");
                assert!(!reason.is_empty());
            }
        }
        assert!(native != "poll" || source.kind() == "poll");
    }
}
