//! The debug log: off by default, complete when on, never leaking a secret.
//!
//! A small logger of our own instead of `tracing`: levels, one target per module, a file with
//! rotation and safe creation ([`mod@file`]), redaction of secrets, throttling of repeated messages and a
//! panic hook ([`crash`]). The macros [`error!`](crate::error), [`warn!`](crate::warn),
//! [`info!`](crate::info), [`debug!`](crate::debug) and [`trace!`](crate::trace) check the level
//! with one atomic read before anything is formatted, so a disabled level costs almost nothing.
//!
//! Every record is one line of the file: the time in UTC, the level, the thread, the module and the
//! message, with the message's secrets masked and its control characters made visible, so nothing
//! in a message can forge a line or act on a terminal that shows the file:
//!
//! ```text
//! 2026-11-03T22:41:07.123Z WARN [collector] bitcoindtop::collector: getnettotals failed: …
//! ```
//!
//! The logger writes only to its file, never to stdout or stderr, so it can't disturb the full-screen
//! UI. It is set up once at startup with [`init`], from the [`Settings`] that [`resolve`] reads
//! from the command line and the environment; until then, and when logging is off, nothing is written
//! and no file or directory is created.

pub mod crash;
pub mod file;
mod format;
pub mod recent;
mod redact;
pub mod settings;
mod throttle;

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError, TryLockError};
use std::time::{Instant, SystemTime};

pub use file::OpenError;
pub use settings::{Requested, Settings, SettingsError, resolve};

use zeroize::Zeroizing;

use crate::sanitize;
use crate::secret::Secret;
use file::LogFile;
use redact::Redactor;
use throttle::{Decision, Throttle};

/// How serious a record is. A record is written when its level is at or above the configured one;
/// `Trace` is the most detailed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    /// Something failed and a feature is not working.
    Error = 1,
    /// Something unexpected that bitcoindtop worked around.
    Warning = 2,
    /// Milestones of a session: startup, the node found, a screen opened.
    Info = 3,
    /// Everything needed to follow what bitcoindtop does, such as each RPC call.
    Debug = 4,
    /// Full payloads, truncated.
    Trace = 5,
}

impl Level {
    /// Every level, from the least to the most detailed.
    pub const ALL: [Self; 5] = [Self::Error, Self::Warning, Self::Info, Self::Debug, Self::Trace];

    /// The level named `name` as on the command line (`error`, `warning`, `info`, `debug`, `trace`),
    /// or `None` for anything else.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|level| level.name() == name)
    }

    /// The name used on the command line and in the configuration.
    pub fn name(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Trace => "trace",
        }
    }

    /// The label written in each record.
    fn label(self) -> &'static str {
        match self {
            Self::Error => "ERROR",
            Self::Warning => "WARN",
            Self::Info => "INFO",
            Self::Debug => "DEBUG",
            Self::Trace => "TRACE",
        }
    }
}

impl fmt::Display for Level {
    /// The command-line name, such as `warning`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The most detailed level being written, as the number of [`Level`]; 0 while logging is off.
static MAX_LEVEL: AtomicU8 = AtomicU8::new(0);

/// The process's logger, set once by [`init`].
static LOGGER: OnceLock<Logger> = OnceLock::new();

/// The secrets masked in every record and in the crash report, registered whether or not logging is
/// on, since a crash is reported either way.
static SECRETS: Mutex<Redactor> = Mutex::new(Redactor::new());

/// Whether records mask peer and local addresses too (`--hide-addresses`).
static HIDE_ADDRESSES: AtomicBool = AtomicBool::new(false);

/// The longest message written, in bytes; longer ones are cut, after their secrets are masked. Keeps
/// a runaway message from filling the file or memory; trace payloads are cut much shorter
/// where they are logged.
const MESSAGE_BYTES: usize = 16 * 1024;

/// Whether records of `level` are being written. The macros check this before formatting anything.
/// Warnings and errors always are: the in-app log keeps them even without a file.
pub fn enabled(level: Level) -> bool {
    level <= Level::Warning || level as u8 <= MAX_LEVEL.load(Ordering::Relaxed)
}

/// Writes one record through the process's logger, if there is one. Use the macros instead: they
/// check [`enabled`] first and fill in the target.
pub fn write(level: Level, target: &str, args: fmt::Arguments<'_>) {
    let to_file = level as u8 <= MAX_LEVEL.load(Ordering::Relaxed);
    if level > Level::Warning && !to_file {
        return;
    }
    // Formatted once for both, and wiped once written, in case a secret was formatted into it.
    let raw = Zeroizing::new(fmt::format(args));
    if level <= Level::Warning {
        // Masked like the file's records; without the secrets' lock, the message is withheld.
        let message = try_mask(&raw).unwrap_or_else(|| "(message withheld)".to_owned());
        let time = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        recent::record(level, target, message, time);
    }
    if !to_file {
        return;
    }
    if let Some(logger) = LOGGER.get() {
        logger.log_text(level, target, &raw);
        if logger.failed() {
            // The file can't be written any more: stop formatting records nobody will see.
            MAX_LEVEL.store(0, Ordering::Relaxed);
        }
    }
}

/// Opens the log file of `settings` and starts writing records at its level and above.
///
/// Called once, at startup, before anything else that logs. Fails if the file can't be opened safely
/// ([`OpenError`]); a second call fails with [`InitError::AlreadyStarted`].
pub fn init(settings: &Settings) -> Result<(), InitError> {
    let logger = Logger::open(settings).map_err(InitError::Open)?;
    LOGGER.set(logger).map_err(|_| InitError::AlreadyStarted)?;
    MAX_LEVEL.store(settings.level as u8, Ordering::Relaxed);
    Ok(())
}

/// Adds `secret` to the values masked wherever they appear in a record or in the crash report.
/// Every password and cookie is registered as soon as it is read.
pub fn register_secret(secret: &Secret) {
    SECRETS.lock().unwrap_or_else(PoisonError::into_inner).add(secret, false);
}

/// Like [`register_secret`] for a configured credential, which stays masked for the whole session
/// however many cookies are registered after it.
pub fn register_lasting_secret(secret: &Secret) {
    SECRETS.lock().unwrap_or_else(PoisonError::into_inner).add(secret, true);
}

/// Masks addresses in every record from now on, as `--hide-addresses` does on the screens: the
/// payloads logged at TRACE carry the peers' addresses and the node's own. Called at
/// startup, before anything is logged.
pub fn hide_addresses() {
    HIDE_ADDRESSES.store(true, Ordering::Relaxed);
}

/// `text` with every registered secret masked, and its addresses under [`hide_addresses`].
pub(crate) fn mask(text: &str) -> String {
    let masked = SECRETS.lock().unwrap_or_else(PoisonError::into_inner).mask(text).into_owned();
    without_addresses(masked, HIDE_ADDRESSES.load(Ordering::Relaxed))
}

/// `text` with its addresses masked if `hide`, cut to [`MESSAGE_BYTES`] if longer, as the record
/// would be anyway.
fn without_addresses(text: String, hide: bool) -> String {
    if hide { crate::nodelog::mask_bounded(&text, MESSAGE_BYTES) } else { text }
}

/// Like [`mask`] for the panic hook, which must not wait: `None` if the secrets are busy, in which
/// case the text can't be checked and must not be shown.
fn try_mask(text: &str) -> Option<String> {
    let hide = HIDE_ADDRESSES.load(Ordering::Relaxed);
    let masked = match SECRETS.try_lock() {
        Ok(secrets) => Some(secrets.mask(text).into_owned()),
        Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner().mask(text).into_owned()),
        Err(TryLockError::WouldBlock) => None,
    };
    masked.map(|text| without_addresses(text, hide))
}

/// `message` cut to [`MESSAGE_BYTES`] at a character boundary, with a note saying so.
fn cut(message: String) -> String {
    if message.len() <= MESSAGE_BYTES {
        return message;
    }
    let end = message.floor_char_boundary(MESSAGE_BYTES);
    let kept = message.get(..end).unwrap_or_default();
    format!("{kept} … (cut, {} bytes in all)", message.len())
}

/// The path of the log file being written, if logging is on.
pub fn path() -> Option<&'static Path> {
    LOGGER.get().map(|logger| logger.path.as_path())
}

/// Writes the summaries of messages still being throttled and reports why the log stopped, if it
/// did. Called once on the way out of `main`.
pub fn finish() -> Option<String> {
    LOGGER.get().and_then(Logger::finish)
}

/// Why [`init`] failed.
#[derive(Debug)]
pub enum InitError {
    /// The log file couldn't be opened safely.
    Open(OpenError),
    /// The logger had already been started.
    AlreadyStarted,
}

impl fmt::Display for InitError {
    /// One line naming the problem.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open(error) => write!(f, "can't open the log file: {error}"),
            Self::AlreadyStarted => f.write_str("the log was already started"),
        }
    }
}

impl std::error::Error for InitError {
    /// The file error, if that was the cause.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Open(error) => Some(error),
            Self::AlreadyStarted => None,
        }
    }
}

/// Formats `error` with every cause after it, as `outer: inner: root`, for one-line records.
///
/// A cause whose text the line already contains is skipped: many errors include their cause in
/// their own message and also return it as `source`, and it should appear once. Stops after 16
/// causes, so a cycle in a badly written error can't loop forever.
pub fn chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    for _ in 0..16 {
        let Some(next) = cause else { break };
        let next_text = next.to_string();
        if !text.contains(&next_text) {
            text.push_str(": ");
            text.push_str(&next_text);
        }
        cause = next.source();
    }
    text
}

/// A log file with everything needed to write records to it. The process has one, set by [`init`];
/// tests make their own.
pub struct Logger {
    /// The file's path, for the message printed after a crash.
    path: PathBuf,
    /// Everything that changes as records are written, behind one lock so records never interleave.
    state: Mutex<State>,
}

/// The mutable part of a [`Logger`].
struct State {
    /// The file, or `None` once writing it has failed.
    file: Option<LogFile>,
    /// The messages seen recently, to summarise repeats.
    throttle: Throttle,
    /// Why writing stopped, if it did.
    failure: Option<String>,
}

impl Logger {
    /// Opens the file of `settings` safely ([`mod@file`]) and returns a logger writing to it.
    pub fn open(settings: &Settings) -> Result<Self, OpenError> {
        let file = LogFile::open(&settings.path, settings.own_dir.as_deref())?;
        Ok(Self::with_file(settings.path.clone(), file))
    }

    /// A logger writing to an already opened file.
    fn with_file(path: PathBuf, file: LogFile) -> Self {
        let state = State { file: Some(file), throttle: Throttle::default(), failure: None };
        Self { path, state: Mutex::new(state) }
    }

    /// Writes one record now, from the calling thread.
    pub fn log(&self, level: Level, target: &str, args: fmt::Arguments<'_>) {
        // Wiped once written, in case a secret was formatted into it by mistake.
        self.log_text(level, target, &Zeroizing::new(fmt::format(args)));
    }

    /// Like [`Logger::log`] for a message already formatted, `raw`: masked, cut and written.
    fn log_text(&self, level: Level, target: &str, raw: &str) {
        let message = cut(mask(raw));
        self.write_record(&mut self.lock(), level, target, &message, Instant::now(), SystemTime::now());
    }

    /// Like [`Logger::log`] for a message already masked, but gives up instead of waiting if another
    /// record is being written. Used by the panic hook, which may run in the thread that holds the
    /// lock. Nothing is throttled: a backtrace's repeated lines, as in a recursion, are all written,
    /// and the process may end before a summary would be.
    fn try_log(&self, level: Level, target: &str, masked: &str) {
        let mut state = match self.state.try_lock() {
            Ok(state) => state,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return,
        };
        Self::write_line(&mut state, level, target, masked, SystemTime::now());
    }

    /// Whether writing has failed and stopped.
    fn failed(&self) -> bool {
        self.lock().failure.is_some()
    }

    /// Writes what the throttle still holds and returns why writing stopped, if it did.
    pub fn finish(&self) -> Option<String> {
        let mut state = self.lock();
        let now = Instant::now();
        for summary in state.throttle.drain(now) {
            let line = summary.message();
            Self::write_line(&mut state, summary.level, &summary.target, &line, SystemTime::now());
        }
        state.failure.clone()
    }

    /// Takes the lock, carrying on if a thread panicked while holding it: the state is still usable,
    /// and losing the log after a crash is when it is needed most.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Applies the throttle to a message whose secrets are already masked and writes what remains:
    /// any summaries whose time has come, then the record itself unless it is a repeat.
    fn write_record(
        &self,
        state: &mut State,
        level: Level,
        target: &str,
        message: &str,
        now: Instant,
        time: SystemTime,
    ) {
        for summary in state.throttle.sweep(now) {
            let line = summary.message();
            Self::write_line(state, summary.level, &summary.target, &line, time);
        }
        // Trace records carry payloads that are each different; throttling them would only cost time.
        if level != Level::Trace && state.throttle.check(level, target, message, now) == Decision::Suppress {
            return;
        }
        Self::write_line(state, level, target, message, time);
    }

    /// Formats one record and appends it to the file; on failure, stops writing and remembers why.
    fn write_line(state: &mut State, level: Level, target: &str, message: &str, time: SystemTime) {
        let thread = std::thread::current();
        let line = format::record(
            &format::timestamp(time),
            level,
            &sanitize::for_message(thread.name().unwrap_or("?")),
            &sanitize::for_message(target),
            &sanitize::for_message(message),
        );
        let Some(file) = state.file.as_mut() else { return };
        match file.write_record(&line) {
            Ok(None) => {}
            Ok(Some(rotation_error)) => {
                // Rotation failed: the file keeps growing, and the record says why.
                let note = format::record(
                    &format::timestamp(time),
                    Level::Warning,
                    "log",
                    "bitcoindtop::log",
                    &sanitize::for_message(&format!("can't rotate the log, it keeps growing: {rotation_error}")),
                );
                if let Err(error) = file.write_record(&note) {
                    Self::stop(state, &error);
                }
            }
            Err(error) => Self::stop(state, &error),
        }
    }

    /// Stops writing after `error`, keeping the reason for the message printed on exit.
    fn stop(state: &mut State, error: &std::io::Error) {
        state.file = None;
        state.failure = Some(format!("writing the log failed, so it stopped: {error}"));
    }
}

/// Writes a record at [`Level::Error`] if errors are being logged. Takes `format!` arguments.
#[macro_export]
macro_rules! error {
    ($($arg:tt)+) => { $crate::log_at!($crate::log::Level::Error, $($arg)+) };
}

/// Writes a record at [`Level::Warning`] if warnings are being logged. Takes `format!` arguments.
#[macro_export]
macro_rules! warn {
    ($($arg:tt)+) => { $crate::log_at!($crate::log::Level::Warning, $($arg)+) };
}

/// Writes a record at [`Level::Info`] if it is being logged. Takes `format!` arguments.
#[macro_export]
macro_rules! info {
    ($($arg:tt)+) => { $crate::log_at!($crate::log::Level::Info, $($arg)+) };
}

/// Writes a record at [`Level::Debug`] if it is being logged. Takes `format!` arguments.
#[macro_export]
macro_rules! debug {
    ($($arg:tt)+) => { $crate::log_at!($crate::log::Level::Debug, $($arg)+) };
}

/// Writes a record at [`Level::Trace`] if it is being logged. Takes `format!` arguments.
#[macro_export]
macro_rules! trace {
    ($($arg:tt)+) => { $crate::log_at!($crate::log::Level::Trace, $($arg)+) };
}

/// Writes a record at the given level, with the calling module as its target, after checking that
/// the level is enabled: when it isn't, the arguments are never formatted.
#[macro_export]
macro_rules! log_at {
    ($level:expr, $($arg:tt)+) => {
        if $crate::log::enabled($level) {
            $crate::log::write($level, ::core::module_path!(), ::core::format_args!($($arg)+));
        }
    };
}

#[cfg(test)]
#[expect(clippy::string_slice, reason = "the tests slice ASCII records they wrote")]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::test_util::TempDir;

    /// A logger writing to a new file in `dir`.
    fn logger_in(dir: &TempDir) -> Logger {
        let settings = Settings { level: Level::Trace, path: dir.path().join("test.log"), own_dir: None };
        Logger::open(&settings).unwrap()
    }

    /// The file's records, one per line.
    fn lines(dir: &TempDir) -> Vec<String> {
        let text = crate::io::read_file_to_string(&dir.path().join("test.log"), 1 << 20).unwrap();
        text.lines().map(str::to_owned).collect()
    }

    /// Under `--hide-addresses`, a getpeerinfo or getnetworkinfo payload as TRACE logs it keeps no
    /// address of a peer or of the node; without the flag it is left as it is.
    #[test]
    fn addresses_hidden() {
        let peers = include_str!("../../tests/fixtures/core/getpeerinfo.json");
        let network = include_str!("../../tests/fixtures/core/getnetworkinfo.json");
        for payload in [peers, network] {
            let shown = payload.get(..4096).unwrap_or(payload);
            let hidden = without_addresses(shown.to_owned(), true);
            assert_eq!(crate::nodelog::mask(&hidden), hidden, "an address left: {hidden}");
            assert!(![".onion", "198.51.100.", "192.0.2."].iter().any(|a| hidden.contains(a)), "{hidden}");
            assert_eq!(without_addresses(shown.to_owned(), false), shown);
        }
        assert!(peers.contains("\"addr\""));
    }

    /// Level names round-trip and nothing else parses.
    #[test]
    fn level_names() {
        for level in Level::ALL {
            assert_eq!(Level::parse(level.name()), Some(level));
        }
        assert_eq!(Level::parse("warn"), None);
        assert_eq!(Level::parse("DEBUG"), None);
        assert!(Level::Error < Level::Trace);
    }

    /// A record has the time, level, thread, target and message, on one line.
    #[test]
    fn record_format() {
        let dir = TempDir::new("record");
        let logger = logger_in(&dir);
        std::thread::Builder::new()
            .name("collector".to_owned())
            .spawn(move || {
                logger.log(Level::Warning, "bitcoindtop::collector", format_args!("getnettotals failed: {}", 7))
            })
            .unwrap()
            .join()
            .unwrap();
        let lines = lines(&dir);
        assert_eq!(lines.len(), 1);
        let line = &lines[0];
        let (time, rest) = line.split_once(' ').unwrap();
        assert_eq!(rest, "WARN [collector] bitcoindtop::collector: getnettotals failed: 7");
        assert_eq!(time.len(), "2026-11-03T22:41:07.123Z".len(), "{time}");
        assert!(time.ends_with('Z'));
    }

    /// Escape sequences and line breaks in a message can't forge a record or act on a terminal.
    #[test]
    fn messages_are_sanitised() {
        let dir = TempDir::new("sanitise");
        let logger = logger_in(&dir);
        logger.log(Level::Info, "t", format_args!("peer said \x1b[2J\n2026-01-01T00:00:00.000Z ERROR fake"));
        let lines = lines(&dir);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].ends_with("peer said \\u{1b}[2J\\u{a}2026-01-01T00:00:00.000Z ERROR fake"));
    }

    /// Registered secrets are masked, in plain messages and inside formatted values.
    #[test]
    fn secrets_are_masked() {
        let dir = TempDir::new("secrets");
        let logger = logger_in(&dir);
        let password = Secret::new("fake-password-5f2a".to_owned());
        let cookie = Secret::new("__cookie__:9c1e77d0b2".to_owned());
        register_secret(&password);
        register_secret(&cookie);
        logger.log(Level::Debug, "t", format_args!("rpcpassword={} cookie {}", password.expose(), cookie.expose()));
        logger.log(Level::Debug, "t", format_args!("credentials {password:?}"));
        let text = lines(&dir).join("\n");
        assert!(!text.contains("fake-password-5f2a") && !text.contains("9c1e77d0b2"), "{text}");
        assert!(text.contains("rpcpassword=*** cookie ***"));
    }

    /// The same message repeated is written once, then summarised when its window ends.
    #[test]
    fn repeats_are_summarised() {
        let dir = TempDir::new("throttle");
        let logger = logger_in(&dir);
        let start = Instant::now();
        let time = SystemTime::now();
        let mut state = logger.lock();
        for i in 0..12 {
            let now = start + Duration::from_secs(5 * i);
            logger.write_record(&mut state, Level::Warning, "t", "getnettotals failed", now, time);
        }
        // A different message after the window ends brings out the summary first.
        logger.write_record(&mut state, Level::Info, "t", "other", start + Duration::from_secs(61), time);
        drop(state);
        let lines = lines(&dir);
        assert_eq!(lines.len(), 3, "{lines:#?}");
        assert!(lines[0].contains(" WARN [") && lines[0].ends_with("] t: getnettotals failed"), "{}", lines[0]);
        assert!(lines[1].contains("getnettotals failed … repeated 11 times in the last 61 s"), "{}", lines[1]);
        assert!(lines[2].ends_with("t: other"));
    }

    /// The panic hook's records aren't throttled: a backtrace's repeated lines are all written.
    #[test]
    fn crash_records_unthrottled() {
        let dir = TempDir::new("crash-lines");
        let logger = logger_in(&dir);
        for _ in 0..5 {
            logger.try_log(Level::Error, "bitcoindtop::crash", "backtrace: recurse");
        }
        assert_eq!(logger.finish(), None);
        let lines = lines(&dir);
        assert_eq!(lines.len(), 5, "{lines:#?}");
        assert!(lines.iter().all(|line| line.ends_with("backtrace: recurse")));
    }

    /// Whatever is still throttled is summarised by `finish`.
    #[test]
    fn finish_writes_pending_summaries() {
        let dir = TempDir::new("finish");
        let logger = logger_in(&dir);
        for _ in 0..3 {
            logger.log(Level::Error, "t", format_args!("same"));
        }
        assert_eq!(logger.finish(), None);
        let lines = lines(&dir);
        assert_eq!(lines.len(), 2);
        assert!(lines[1].contains("same … repeated 2 times in the last 0 s"), "{}", lines[1]);
    }

    /// A message longer than the limit is cut at a character boundary, with a note.
    #[test]
    fn long_messages_are_cut() {
        let long = "é".repeat(MESSAGE_BYTES);
        let cut = cut(long);
        assert!(cut.len() < MESSAGE_BYTES + 64);
        assert!(cut.ends_with(&format!(" … (cut, {} bytes in all)", 2 * MESSAGE_BYTES)), "{}", &cut[cut.len() - 40..]);
        assert_eq!(super::cut("short".to_owned()), "short");
    }

    /// Trace records are never throttled.
    #[test]
    fn trace_is_not_throttled() {
        let dir = TempDir::new("trace");
        let logger = logger_in(&dir);
        for _ in 0..3 {
            logger.log(Level::Trace, "t", format_args!("payload"));
        }
        assert_eq!(lines(&dir).len(), 3);
    }

    /// The error chain lists every cause.
    #[test]
    fn chain_lists_causes() {
        /// An error with an optional cause.
        #[derive(Debug)]
        struct Layer(&'static str, Option<Box<Layer>>);
        impl fmt::Display for Layer {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.0)
            }
        }
        impl std::error::Error for Layer {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                self.1.as_deref().map(|e| e as _)
            }
        }
        let error = Layer("getblockstats failed", Some(Box::new(Layer("timed out", None))));
        assert_eq!(chain(&error), "getblockstats failed: timed out");
        // A cause already in the message isn't repeated.
        let error = Layer(
            "can't connect: refused",
            Some(Box::new(Layer("can't connect: refused", Some(Box::new(Layer("refused", None)))))),
        );
        assert_eq!(chain(&error), "can't connect: refused");
    }
}
