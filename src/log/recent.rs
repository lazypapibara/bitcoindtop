//! The in-app log: the last warnings and errors, kept in memory whether or not a log file is
//! written, for the log screen (`L`) and the footer's counter.
//!
//! The ring holds at most [`crate::limits::LOG_RECORDS_KEPT`] records, each cut to
//! 512 bytes, with secrets masked like every other record. The same message again
//! right after itself, as when a node stays unreachable for a while, adds to that record's count
//! instead of filling the ring, and counts once.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use super::Level;
use crate::limits;

/// The longest message kept, in bytes.
const MESSAGE_BYTES: usize = 512;

/// One warning or error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recent {
    /// When it was last recorded, seconds since 1970.
    pub time: u64,
    /// Warning or error.
    pub level: Level,
    /// The module that wrote it.
    pub target: String,
    /// What it said, secrets masked; may hold anything, so it is sanitised when drawn.
    pub message: String,
    /// How many times in a row it was recorded.
    pub count: u64,
}

/// The ring.
static RING: Mutex<VecDeque<Recent>> = Mutex::new(VecDeque::new());

/// Warnings and errors since startup, repeats counted once.
static ALERTS: AtomicU64 = AtomicU64::new(0);

/// Changes to the ring, so a reader can tell whether to copy it again.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// `message` cut to [`MESSAGE_BYTES`] at a character boundary.
fn cut(mut message: String) -> String {
    if message.len() > MESSAGE_BYTES {
        let end = (0..=MESSAGE_BYTES).rev().find(|&i| message.is_char_boundary(i)).unwrap_or(0);
        message.truncate(end);
        message.push('…');
    }
    message
}

/// Records a warning or an error.
pub(super) fn record(level: Level, target: &str, message: String, time: u64) {
    let message = cut(message);
    let mut ring = RING.lock().unwrap_or_else(PoisonError::into_inner);
    GENERATION.fetch_add(1, Ordering::Relaxed);
    if let Some(last) = ring.back_mut()
        && last.level == level
        && last.target == target
        && last.message == message
    {
        last.count = last.count.saturating_add(1);
        last.time = time;
        return;
    }
    ALERTS.fetch_add(1, Ordering::Relaxed);
    if ring.len() == limits::LOG_RECORDS_KEPT {
        ring.pop_front();
    }
    ring.push_back(Recent { time, level, target: target.to_owned(), message, count: 1 });
}

/// The records, oldest first.
pub fn recent() -> Vec<Recent> {
    RING.lock().unwrap_or_else(PoisonError::into_inner).iter().cloned().collect()
}

/// Warnings and errors since startup, repeats counted once.
pub fn alerts() -> u64 {
    ALERTS.load(Ordering::Relaxed)
}

/// A number that changes whenever the ring does.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Records are kept, repeats fold into one, long messages are cut. The ring is shared by the
    /// whole test binary, so the test only looks at what it added.
    #[test]
    fn ring() {
        let before = alerts();
        record(Level::Warning, "test::ring", "first".into(), 10);
        record(Level::Warning, "test::ring", "first".into(), 11);
        record(Level::Error, "test::ring", "x".repeat(2000), 12);
        let mine: Vec<Recent> = recent().into_iter().filter(|r| r.target == "test::ring").collect();
        assert!(alerts() >= before + 2);
        let first = mine.iter().find(|r| r.message == "first").unwrap();
        assert_eq!((first.count, first.time), (2, 11));
        let long = mine.iter().find(|r| r.level == Level::Error).unwrap();
        assert!(long.message.len() <= MESSAGE_BYTES + '…'.len_utf8());
        assert!(recent().len() <= limits::LOG_RECORDS_KEPT);
    }
}
