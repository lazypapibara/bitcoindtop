//! The process-wide logger: lazy formatting, panics in background threads and redaction.
//! One test, because the logger and the panic hook are set once per process.

mod common;

use std::fmt;
use std::sync::atomic::{AtomicU32, Ordering};

use bitcoindtop::log::{self, Level, Settings};
use bitcoindtop::secret::Secret;
use common::TempDir;

/// A value that counts how often it is formatted.
struct Counted<'a>(&'a AtomicU32);

impl fmt::Display for Counted<'_> {
    /// Counts the call and writes a fixed text.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fetch_add(1, Ordering::SeqCst);
        f.write_str("counted")
    }
}

/// Credentials as an RPC client would hold them, formatted with `Debug` in an error.
#[derive(Debug)]
#[expect(dead_code, reason = "only formatted, never read")]
struct Credentials {
    /// The RPC user, which isn't secret.
    user: String,
    /// The RPC password.
    password: Secret,
}

#[test]
fn process_logger() {
    let dir = TempDir::new("logger");
    let path = dir.path().join("state/bitcoindtop/bitcoindtop.log");

    // Off by default: below warnings nothing is enabled or formatted, and no file exists. Warnings
    // and errors are always formatted, once, for the in-app log.
    let count = AtomicU32::new(0);
    assert!(!log::enabled(Level::Info));
    bitcoindtop::info!("{}", Counted(&count));
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert!(log::enabled(Level::Error));
    bitcoindtop::error!("{}", Counted(&count));
    assert_eq!(count.load(Ordering::SeqCst), 1);
    count.store(0, Ordering::SeqCst);
    assert!(!dir.path().join("state").exists());

    log::crash::install();
    let own_dir = path.parent().map(ToOwned::to_owned);
    log::init(&Settings { level: Level::Info, path: path.clone(), own_dir }).unwrap();
    assert_eq!(log::path(), Some(path.as_path()));

    // A disabled level doesn't format its arguments; an enabled one does, once.
    bitcoindtop::debug!("{}", Counted(&count));
    assert_eq!(count.load(Ordering::SeqCst), 0);
    bitcoindtop::info!("{}", Counted(&count));
    assert_eq!(count.load(Ordering::SeqCst), 1);

    // Redaction: a fake password and cookie, logged every way a mistake could, never appear.
    let password = Secret::new("fake-rpc-password-31d9".to_owned());
    let cookie = Secret::new("__cookie__:4e0f2b7c9a1d".to_owned());
    log::register_secret(&password);
    log::register_secret(&cookie);
    let credentials = Credentials { user: "satoshi".to_owned(), password: password.clone() };
    bitcoindtop::warn!("authentication failed for {credentials:?}");
    bitcoindtop::warn!("raw header Basic {}:{}", "satoshi", password.expose());
    bitcoindtop::error!("cookie file read: {}", cookie.expose());

    // A panic in a named background thread is logged and left for the main thread to see.
    let worker = log::crash::spawn("collector", || panic!("simulated crash in the collector")).unwrap();
    assert!(worker.join().is_err());
    let crash = log::crash::crashed().unwrap();
    assert!(crash.starts_with("thread 'collector' panicked at tests/log.rs:"), "{crash}");
    assert!(crash.ends_with("simulated crash in the collector"), "{crash}");

    assert_eq!(log::finish(), None);
    let text = common::read(&path);
    assert!(!text.contains("fake-rpc-password-31d9"), "{text}");
    assert!(!text.contains("4e0f2b7c9a1d"), "{text}");
    assert!(text.contains("authentication failed for Credentials { user: \"satoshi\", password: *** }"));
    assert!(text.contains("raw header Basic satoshi:***"));
    assert!(text.contains(" INFO [process_logger] log: counted\n"), "{text}");
    assert!(text.contains(" ERROR [collector] bitcoindtop::crash: thread 'collector' panicked at"), "{text}");
    assert!(text.contains("bitcoindtop::crash: backtrace: "), "{text}");
    for line in text.lines() {
        assert!(line.len() > 25 && line.as_bytes()[23] == b'Z', "not a record: {line}");
    }
}
