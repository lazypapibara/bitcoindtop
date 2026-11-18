//! Summarising repeated messages.
//!
//! When the node is down, every polling cycle fails the same way. The first occurrence of a message is
//! written in full; the repeats within the next minute are only counted, and when the minute is over
//! one line says how many there were (`… repeated 118 times in the last 60 s`). A message that keeps
//! repeating gets one summary a minute; one that stops is forgotten after a quiet minute, and written
//! in full again if it comes back. Time is passed in by the caller, so tests use made-up instants.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use super::Level;

/// How long repeats are counted before they are summarised.
const WINDOW: Duration = Duration::from_secs(60);

/// How many different messages are tracked at once; past this, new messages are written without
/// throttling until old ones expire, so memory stays bounded.
const MAX_TRACKED: usize = 256;

/// What a message identifies by: the same level, module and text.
type Key = (Level, String, String);

/// What to do with a message.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Decision {
    /// Write it.
    Write,
    /// It repeats a recent one: count it and don't write it.
    Suppress,
}

/// A line saying how often a message repeated.
pub(super) struct Summary {
    /// The level of the repeated message.
    pub(super) level: Level,
    /// The module that wrote it.
    pub(super) target: String,
    /// Its text.
    text: String,
    /// How many times it repeated after being written.
    count: u64,
    /// Over how many seconds.
    seconds: u64,
}

impl Summary {
    /// The summary's message, such as `getnettotals failed … repeated 118 times in the last 60 s`.
    pub(super) fn message(&self) -> String {
        let times = if self.count == 1 { "time" } else { "times" };
        format!("{} … repeated {} {times} in the last {} s", self.text, self.count, self.seconds)
    }
}

/// A message being tracked.
struct Entry {
    /// When its current window started.
    since: Instant,
    /// Repeats counted in the current window.
    repeats: u64,
}

/// The messages seen in the last minute.
#[derive(Default)]
pub(super) struct Throttle {
    /// Each tracked message with its window.
    entries: HashMap<Key, Entry>,
}

impl Throttle {
    /// Whether to write a message now: the first in its window is written, repeats are counted.
    pub(super) fn check(&mut self, level: Level, target: &str, text: &str, now: Instant) -> Decision {
        let key = (level, target.to_owned(), text.to_owned());
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.repeats = entry.repeats.saturating_add(1);
            return Decision::Suppress;
        }
        if self.entries.len() < MAX_TRACKED {
            self.entries.insert(key, Entry { since: now, repeats: 0 });
        }
        Decision::Write
    }

    /// Ends every window that is over at `now`: messages that repeated get a summary and a new
    /// window; quiet ones are forgotten.
    pub(super) fn sweep(&mut self, now: Instant) -> Vec<Summary> {
        let mut summaries = Vec::new();
        self.entries.retain(|key, entry| {
            let elapsed = now.saturating_duration_since(entry.since);
            if elapsed < WINDOW {
                return true;
            }
            if entry.repeats == 0 {
                return false;
            }
            summaries.push(summary(key, entry, elapsed));
            *entry = Entry { since: now, repeats: 0 };
            true
        });
        summaries
    }

    /// Summaries of every message with uncounted repeats, whatever its window; used when the program
    /// ends. Everything is forgotten afterwards.
    pub(super) fn drain(&mut self, now: Instant) -> Vec<Summary> {
        self.entries
            .drain()
            .filter(|(_, entry)| entry.repeats > 0)
            .map(|(key, entry)| summary(&key, &entry, now.saturating_duration_since(entry.since)))
            .collect()
    }
}

/// The summary of `entry` after `elapsed`.
fn summary(key: &Key, entry: &Entry, elapsed: Duration) -> Summary {
    Summary {
        level: key.0,
        target: key.1.clone(),
        text: key.2.clone(),
        count: entry.repeats,
        seconds: elapsed.as_secs(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `seconds` after `start`.
    fn after(start: Instant, seconds: u64) -> Instant {
        start + Duration::from_secs(seconds)
    }

    /// The first occurrence is written, repeats are counted, and the window's end gives one summary.
    #[test]
    fn one_line_then_a_summary_a_minute() {
        let start = Instant::now();
        let mut throttle = Throttle::default();
        assert_eq!(throttle.check(Level::Warning, "t", "down", start), Decision::Write);
        for s in 1..60 {
            assert!(throttle.sweep(after(start, s)).is_empty());
            assert_eq!(throttle.check(Level::Warning, "t", "down", after(start, s)), Decision::Suppress);
        }
        let summaries = throttle.sweep(after(start, 60));
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].message(), "down … repeated 59 times in the last 60 s");
        // Still repeating: suppressed, and summarised again a minute later.
        assert_eq!(throttle.check(Level::Warning, "t", "down", after(start, 61)), Decision::Suppress);
        assert_eq!(throttle.sweep(after(start, 120))[0].message(), "down … repeated 1 time in the last 60 s");
        // A quiet minute: forgotten, so the next occurrence is written in full.
        assert!(throttle.sweep(after(start, 180)).is_empty());
        assert_eq!(throttle.check(Level::Warning, "t", "down", after(start, 181)), Decision::Write);
    }

    /// Level, module and text all identify a message.
    #[test]
    fn different_messages_are_independent() {
        let now = Instant::now();
        let mut throttle = Throttle::default();
        assert_eq!(throttle.check(Level::Warning, "a", "x", now), Decision::Write);
        assert_eq!(throttle.check(Level::Error, "a", "x", now), Decision::Write);
        assert_eq!(throttle.check(Level::Warning, "b", "x", now), Decision::Write);
        assert_eq!(throttle.check(Level::Warning, "a", "y", now), Decision::Write);
    }

    /// Past the tracking limit, new messages are written rather than tracked.
    #[test]
    fn bounded() {
        let now = Instant::now();
        let mut throttle = Throttle::default();
        for i in 0..MAX_TRACKED + 10 {
            assert_eq!(throttle.check(Level::Info, "t", &i.to_string(), now), Decision::Write);
        }
        assert_eq!(throttle.entries.len(), MAX_TRACKED);
        assert_eq!(throttle.check(Level::Info, "t", &(MAX_TRACKED + 5).to_string(), now), Decision::Write);
    }

    /// Draining summarises what is pending and forgets everything.
    #[test]
    fn drain_summarises_pending() {
        let start = Instant::now();
        let mut throttle = Throttle::default();
        throttle.check(Level::Error, "t", "a", start);
        throttle.check(Level::Error, "t", "a", start);
        throttle.check(Level::Error, "t", "b", start);
        let summaries = throttle.drain(after(start, 5));
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].message(), "a … repeated 1 time in the last 5 s");
        assert!(throttle.entries.is_empty());
    }
}
