//! Panics: always logged, the terminal always restored, never silent.
//!
//! [`install`] replaces the default panic hook, which would print over the full-screen UI. On a
//! panic, in any thread, the hook:
//!
//! 1. restores the terminal, through the function the UI registered with [`set_restore`];
//! 2. remembers the first panic, so `main` can report it on exit and the UI can stop: background
//!    threads don't die silently, they leave a crash the main thread sees through [`crashed`];
//! 3. writes the panic to the log, if logging is on: message, place, thread and backtrace.
//!
//! The hook never waits on a lock another thread or the panicking code may hold: if the log or the
//! restore function is busy, that step is skipped rather than risk a deadlock while crashing.

use std::io;
use std::panic::PanicHookInfo;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, TryLockError};
use std::thread::{self, JoinHandle};

use super::Level;

/// A function that puts the terminal back as it was before the UI started.
type Restore = Box<dyn FnOnce() + Send>;

/// The terminal's restore function, taken and run at most once.
static RESTORE: Mutex<Option<Restore>> = Mutex::new(None);

/// A one-line description of the first panic.
static FIRST_PANIC: OnceLock<String> = OnceLock::new();

/// Whether the hook is installed, so installing twice keeps one hook.
static INSTALLED: AtomicBool = AtomicBool::new(false);

/// The most backtrace lines written to the log for one panic.
const BACKTRACE_LINES: usize = 200;

/// Installs the panic hook. Called first thing in `main`, before logging starts, so a panic during
/// startup is reported too.
pub fn install() {
    if INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::panic::set_hook(Box::new(hook));
}

/// Registers the function that restores the terminal; replaces any earlier one.
pub fn set_restore(restore: impl FnOnce() + Send + 'static) {
    let mut slot = RESTORE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    *slot = Some(Box::new(restore));
}

/// Runs the restore function if it hasn't run yet. Called by the hook and on every way out of `main`.
pub fn restore() {
    let restore = match RESTORE.try_lock() {
        Ok(mut slot) => slot.take(),
        Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner().take(),
        Err(TryLockError::WouldBlock) => None,
    };
    if let Some(restore) = restore {
        restore();
    }
}

/// The first panic, as one line, if any thread has panicked.
pub fn crashed() -> Option<&'static str> {
    FIRST_PANIC.get().map(String::as_str)
}

/// Starts a named thread. The name appears in the log's records and in a panic's report, so every
/// background thread is started this way.
pub fn spawn<F, T>(name: &str, work: F) -> io::Result<JoinHandle<T>>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    thread::Builder::new().name(name.to_owned()).spawn(work)
}

/// The panic hook itself.
fn hook(info: &PanicHookInfo<'_>) {
    restore();
    let summary = describe(info);
    FIRST_PANIC.get_or_init(|| summary.clone());
    if super::enabled(Level::Error) {
        log_panic(&summary);
    }
}

/// One line saying which thread panicked, where and why, with registered secrets masked. If
/// the secrets can't be checked without waiting, the message is left out rather than shown unchecked.
fn describe(info: &PanicHookInfo<'_>) -> String {
    let thread = thread::current();
    let name = thread.name().unwrap_or("?");
    let message = info.payload_as_str().unwrap_or("(no message)");
    let message = super::try_mask(message).unwrap_or_else(|| "(message withheld)".to_owned());
    match info.location() {
        Some(place) => {
            format!("thread '{name}' panicked at {}:{}:{}: {message}", place.file(), place.line(), place.column())
        }
        None => format!("thread '{name}' panicked: {message}"),
    }
}

/// Writes the panic and its backtrace to the log without waiting for the lock.
fn log_panic(summary: &str) {
    let Some(logger) = super::LOGGER.get() else { return };
    logger.try_log(Level::Error, "bitcoindtop::crash", summary);
    // Captured even when RUST_BACKTRACE is unset: a crash report without it is rarely enough.
    let backtrace = std::backtrace::Backtrace::force_capture().to_string();
    for line in backtrace.lines().take(BACKTRACE_LINES) {
        logger.try_log(Level::Error, "bitcoindtop::crash", &format!("backtrace: {}", line.trim_start()));
    }
}
