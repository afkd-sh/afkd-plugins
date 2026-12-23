//! The seams the kind is written against, the [`Clock`] the claim settles on and the
//! [`Diag`] sink its lines go to, plus the call's and the poll's budgets.

use std::fmt::Display;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long one `poll`'s scan may run before it stops considering further candidates,
/// leaving them to the next beat. afkd ends the service if a call takes 60 seconds, and
/// each claim attempt settles for three seconds; this keeps the scan well inside it. A
/// claim already under way is always finished.
pub(crate) const POLL_BUDGET: Duration = Duration::from_secs(20);

/// The longest any one call afkd sends may take, request after request. afkd's reply
/// deadline is 60 seconds and a missed reply ends the service; the 15 seconds between the
/// two cover the claim's settle, building the reply and the pipe. Every request of the call
/// is clipped to what is left of it, and past it none is sent.
pub(crate) const CALL_BUDGET: Duration = Duration::from_secs(45);

/// A scan with less than this left of the call's [`CALL_BUDGET`] posts no claim: a claim cut
/// off after its comment lands leaves a live lease that keeps every service off the issue
/// for the lease's lifetime.
pub(crate) const CLAIM_RESERVE: Duration = Duration::from_secs(10);

/// Lock `m`, recovering the data from a poisoned lock rather than panicking.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `text` as one file name: every byte but `A-Z a-z 0-9 _ -` written `%XX`, so that no
/// claim key can name another path.
pub(crate) fn file_safe(text: &str) -> String {
    let mut safe = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-') {
            safe.push(char::from(b));
        } else {
            safe.push_str(&format!("%{b:02X}"));
        }
    }
    safe
}

/// Write `text` to `path`, in a file only its owner may read (mode 0600), making the folders
/// above it.
///
/// # Errors
///
/// Returns the I/O error of a folder that cannot be made or a file that cannot be written.
pub(crate) fn write_private(path: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?
        .write_all(text.as_bytes())
}

/// The time the claim settles on and the budgets are measured with.
pub(crate) trait Clock {
    /// Block for `d`.
    fn sleep(&self, d: Duration);
    /// The current monotonic instant.
    fn now(&self) -> Instant;
}

/// The real clock.
pub(crate) struct SystemClock;

impl Clock for SystemClock {
    fn sleep(&self, d: Duration) {
        std::thread::sleep(d);
    }

    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// Where the kind's lines go. stdout is afkd's protocol, so in the running plugin both
/// halves are stderr, which afkd streams into the service log.
pub(crate) trait Diag {
    /// Surface one problem.
    fn err(&self, err: &dyn Display);

    /// Narrate one success, such as a claimed issue.
    fn narrate(&self, line: &str);
}

/// The running plugin's [`Diag`]: one `afkd-jira: …` line per problem, and each success
/// line verbatim.
pub(crate) struct StderrDiag;

impl Diag for StderrDiag {
    fn err(&self, err: &dyn Display) {
        eprintln!("afkd-jira: {err}");
    }

    fn narrate(&self, line: &str) {
        eprintln!("{line}");
    }
}

/// A [`Clock`] for tests: `sleep` returns at once, records the wait and moves `now` on by
/// it, and [`advance`](Self::advance) moves `now` without a sleep.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct FakeClock {
    elapsed: Mutex<Duration>,
    sleeps: Mutex<Vec<Duration>>,
    base: std::sync::OnceLock<Instant>,
}

#[cfg(test)]
impl FakeClock {
    /// Every `sleep` asked for, in order.
    pub(crate) fn sleeps(&self) -> Vec<Duration> {
        lock(&self.sleeps).clone()
    }

    /// Move `now` on by `d`.
    pub(crate) fn advance(&self, d: Duration) {
        *lock(&self.elapsed) += d;
    }
}

#[cfg(test)]
impl Clock for FakeClock {
    fn sleep(&self, d: Duration) {
        lock(&self.sleeps).push(d);
        self.advance(d);
    }

    fn now(&self) -> Instant {
        *self.base.get_or_init(Instant::now) + *lock(&self.elapsed)
    }
}

/// A [`Diag`] for tests: every problem and every narrated line, kept apart.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct CaptureDiag {
    errs: Mutex<Vec<String>>,
    narrated: Mutex<Vec<String>>,
}

#[cfg(test)]
impl CaptureDiag {
    /// The problems, in order.
    pub(crate) fn errs(&self) -> Vec<String> {
        lock(&self.errs).clone()
    }

    /// The success lines, in order.
    pub(crate) fn narrated(&self) -> Vec<String> {
        lock(&self.narrated).clone()
    }
}

#[cfg(test)]
impl Diag for CaptureDiag {
    fn err(&self, err: &dyn Display) {
        lock(&self.errs).push(err.to_string());
    }

    fn narrate(&self, line: &str) {
        lock(&self.narrated).push(line.to_string());
    }
}
