//! The node's own log, `debug.log`: read, never written.
//!
//! [`Tail`] reads the file a little at a time, from where it stopped: at most
//! [`NODE_LOG_READ_BYTES`] a poll, lines cut at [`NODE_LOG_LINE_BYTES`], and at the start only the
//! last [`NODE_LOG_TAIL_BYTES`]. It follows rotation: a new file at the path is read from its start,
//! and so is a file that got shorter. It is opened read-only, without blocking, and checked to be a
//! regular file on the open descriptor, as `io::read_file` does.
//!
//! [`parse`] splits a line into its time, level and message; [`classify`] picks the lines worth an
//! event with one table of patterns, [`PATTERNS`], checked on lines recorded from a current Core
//! release (`tests/fixtures/core/debug.log`). New blocks, reorganisations and peers' connections
//! come from RPC, which sees them with more detail (`model::events`), so their log lines are only in
//! the raw tail. With `--hide-addresses`, [`mask`] takes addresses out of every line kept.

// Code reading outside input: no unchecked arithmetic.
#![deny(clippy::arithmetic_side_effects)]

use std::borrow::Cow;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::limits::{MASKED_BYTES, NODE_LOG_LINE_BYTES, NODE_LOG_READ_BYTES, NODE_LOG_TAIL_BYTES};
use crate::model::events::{self, Severity};

/// What stands for an address in a masked line.
pub const HIDDEN: &str = "(hidden)";

/// Reads a log file incrementally, following rotation.
#[derive(Debug)]
pub struct Tail {
    /// The file's path.
    path: PathBuf,
    /// The file open now, with its device and inode.
    file: Option<(File, (u64, u64))>,
    /// Where the next read starts.
    position: u64,
    /// The start of a line not yet ended, at most [`NODE_LOG_LINE_BYTES`].
    partial: Vec<u8>,
    /// Whether that line was cut.
    cut: bool,
    /// Whether the bytes up to the next newline are the end of a line read before, to be skipped.
    skip: bool,
    /// Whether the file has been opened before: a new file found later is read from its start.
    opened: bool,
}

impl Tail {
    /// A reader of the log at `path`; nothing is opened until the first [`Tail::poll`].
    pub fn new(path: PathBuf) -> Self {
        Self { path, file: None, position: 0, partial: Vec::new(), cut: false, skip: false, opened: false }
    }

    /// The path read.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The whole lines added since the last poll, at most [`NODE_LOG_READ_BYTES`] of them; the rest
    /// waits for the next poll. The first poll starts [`NODE_LOG_TAIL_BYTES`] before the end. After a
    /// rotation the old file is read to its end, over as many polls as that takes, before the new.
    pub fn poll(&mut self) -> io::Result<Vec<String>> {
        let mut lines = Vec::new();
        let at_path = std::fs::metadata(&self.path).map(|m| (m.dev(), m.ino()));
        let rotated = match (&self.file, &at_path) {
            (Some((_, id)), Ok(now)) => id != now,
            (Some(_), Err(_)) => false,
            (None, _) => true,
        };
        let mut budget = NODE_LOG_READ_BYTES;
        if rotated {
            // What the old file got before it was moved, then the new one from its start, with
            // what the old one left of this poll's bytes.
            if self.file.is_some() {
                budget = budget.saturating_sub(self.read(&mut lines, budget)?);
                if self.unread()? {
                    return Ok(lines);
                }
            }
            if let Err(error) = self.open() {
                // The old file's last lines are kept; if the new one stays unopenable, the next
                // poll says so.
                return if lines.is_empty() { Err(error) } else { Ok(lines) };
            }
        }
        self.read(&mut lines, budget)?;
        Ok(lines)
    }

    /// Opens the file at the path: from the start if one was open before, otherwise near its end.
    fn open(&mut self) -> io::Result<()> {
        let file = crate::io::open_regular(&self.path).map_err(|error| match error {
            crate::io::ReadError::Io(error) => error,
            other => io::Error::new(io::ErrorKind::InvalidInput, other.to_string()),
        })?;
        let metadata = file.metadata()?;
        self.position = if self.opened { 0 } else { metadata.len().saturating_sub(NODE_LOG_TAIL_BYTES) };
        self.skip = self.position > 0;
        self.partial.clear();
        self.cut = false;
        self.opened = true;
        self.file = Some((file, (metadata.dev(), metadata.ino())));
        Ok(())
    }

    /// Whether the open file has more past the position than has been read.
    fn unread(&self) -> io::Result<bool> {
        let Some((file, _)) = &self.file else { return Ok(false) };
        Ok(file.metadata()?.len() > self.position)
    }

    /// Reads what the open file has past the position into `lines`, at most `budget` bytes; returns
    /// how many it read.
    fn read(&mut self, lines: &mut Vec<String>, budget: u64) -> io::Result<u64> {
        let Some((file, _)) = &mut self.file else { return Ok(0) };
        let length = file.metadata()?.len();
        if length < self.position {
            // Truncated in place (copytruncate): read again from the start.
            self.position = 0;
            self.skip = false;
            self.partial.clear();
            self.cut = false;
        }
        file.seek(SeekFrom::Start(self.position))?;
        let chunk =
            crate::io::read_limited(file.take(budget), budget).map_err(|error| io::Error::other(error.to_string()))?;
        let read = u64::try_from(chunk.len()).unwrap_or(u64::MAX);
        self.position = self.position.saturating_add(read);
        for byte in chunk {
            self.byte(byte, lines);
        }
        Ok(read)
    }

    /// Takes one byte of the file.
    fn byte(&mut self, byte: u8, lines: &mut Vec<String>) {
        if byte == b'\n' {
            if !self.skip {
                let mut line = String::from_utf8_lossy(&self.partial).trim_end_matches('\r').to_owned();
                if self.cut {
                    line.push('…');
                }
                if !line.trim().is_empty() {
                    lines.push(line);
                }
            }
            self.skip = false;
            self.partial.clear();
            self.cut = false;
        } else if self.skip {
        } else if self.partial.len() < NODE_LOG_LINE_BYTES {
            self.partial.push(byte);
        } else {
            self.cut = true;
        }
    }
}

/// A line of the log, split.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line<'a> {
    /// When it was written, seconds since 1970, when the line starts with a time.
    pub time: Option<u64>,
    /// Its level, when the line names one: `[warning]`, `[net:error]`…
    pub level: Option<Severity>,
    /// The message, after the time and the bracketed prefixes.
    pub message: &'a str,
}

/// A line of the node's log as kept for the screens, with its time, read once when it is kept
/// rather than at every frame that looks for lines near an event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLine {
    /// When it was written, as [`parse`] reads it.
    pub time: Option<u64>,
    /// The line.
    pub text: Box<str>,
}

impl LogLine {
    /// `text`, with its time.
    pub fn new(text: Box<str>) -> Self {
        Self { time: parse(&text).time, text }
    }
}

impl From<String> for LogLine {
    /// [`LogLine::new`].
    fn from(text: String) -> Self {
        Self::new(text.into())
    }
}

impl std::ops::Deref for LogLine {
    type Target = str;

    /// The line.
    fn deref(&self) -> &str {
        &self.text
    }
}

/// Splits `line`: an optional time as Core writes it (`2026-11-12T06:25:48Z`, with microseconds
/// under `-logtimemicros`), then bracketed prefixes (thread, source location, category and level),
/// then the message.
pub fn parse(line: &str) -> Line<'_> {
    let (time, mut rest) = match line.split_once(' ') {
        Some((first, rest)) => match timestamp(first) {
            Some(time) => (Some(time), rest),
            None => (None, line),
        },
        None => match timestamp(line) {
            Some(time) => (Some(time), ""),
            None => (None, line),
        },
    };
    let mut level = None;
    while let Some(inner) = rest.strip_prefix('[') {
        let Some((token, after)) = inner.split_once(']') else { break };
        let word = token.rsplit(':').next().unwrap_or(token);
        level = match word {
            "warning" => Some(Severity::Warning),
            "error" => Some(Severity::Error),
            _ => level,
        };
        rest = after.trim_start();
    }
    Line { time, level, message: rest }
}

/// `text` read as `YYYY-MM-DDTHH:MM:SS` with optional fractions and a final `Z`, in seconds since
/// 1970.
fn timestamp(text: &str) -> Option<u64> {
    let text = text.strip_suffix('Z')?;
    let (date, clock) = text.split_once('T')?;
    let clock = clock.split_once('.').map_or(clock, |(whole, _)| whole);
    let mut date = date.splitn(3, '-').map(|part| part.parse::<u64>().ok());
    let (year, month, day) = (date.next()??, date.next()??, date.next()??);
    let mut clock = clock.splitn(3, ':').map(|part| part.parse::<u64>().ok());
    let (hour, minute, second) = (clock.next()??, clock.next()??, clock.next()??);
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let days = crate::time::days_from_civil(year, month, day)?;
    let in_day = hour.checked_mul(3600)?.checked_add(minute.checked_mul(60)?)?.checked_add(second)?;
    days.checked_mul(86_400)?.checked_add(in_day)
}

/// What a pattern looks for at the start of a message, or anywhere in it.
#[derive(Clone, Copy, Debug)]
pub enum Find {
    /// The message starts with this.
    Starts(&'static str),
    /// The message contains this.
    Contains(&'static str),
}

/// A kind of log line worth an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    /// No new block for a while; the node looks for another peer.
    StaleTip,
    /// The node started.
    Starting,
    /// The node finished loading.
    Started,
    /// The node began shutting down.
    ShuttingDown,
    /// The node stopped.
    Stopped,
    /// Tor published the node's onion service.
    TorPublished,
    /// An I2P session was created or destroyed.
    I2pSession,
    /// A peer misbehaved (with `-debug=net`).
    Misbehaving,
    /// A peer was discouraged and disconnected (with `-debug=net`).
    Discouraged,
    /// Disk space is low.
    DiskSpace,
    /// Old blocks were pruned (with `-debug=prune`).
    Pruned,
}

/// The kind of `message` by [`PATTERNS`], the first that matches.
pub fn seen(message: &str) -> Option<Seen> {
    let message = message.trim();
    PATTERNS.iter().find_map(|&(find, seen)| {
        let found = match find {
            Find::Starts(prefix) => message.starts_with(prefix),
            Find::Contains(part) => message.contains(part),
        };
        found.then_some(seen)
    })
}

/// Every pattern, in the order they are tried; the first that matches decides. The wordings marked
/// *seen* were in lines recorded from a running node; the others come from Core's sources, to be checked
/// against the node's log when they first appear there.
pub const PATTERNS: [(Find, Seen); 11] = [
    // Seen: "Potential stale tip detected, will try using extra outbound peer (last tip update: 2041 seconds ago)".
    (Find::Starts("Potential stale tip detected"), Seen::StaleTip),
    // From Core's sources: "Bitcoin Core version v…".
    (Find::Starts("Bitcoin Core version"), Seen::Starting),
    // Seen: "init message: Done loading".
    (Find::Starts("init message: Done loading"), Seen::Started),
    // Seen: "Shutdown in progress...".
    (Find::Starts("Shutdown in progress"), Seen::ShuttingDown),
    // Seen: "Shutdown done".
    (Find::Starts("Shutdown done"), Seen::Stopped),
    // Seen: "Got tor service ID …, advertising service ….onion:8333".
    (Find::Starts("Got tor service ID"), Seen::TorPublished),
    // Seen: "Persistent I2P SAM session … created, my address=….b32.i2p:0", "Destroying I2P SAM session …".
    (Find::Contains("I2P SAM session"), Seen::I2pSession),
    // From Core's sources, with -debug=net: "Misbehaving: peer=12 (…)".
    (Find::Starts("Misbehaving: peer="), Seen::Misbehaving),
    // From Core's sources, with -debug=net: "Disconnecting and discouraging peer 12!".
    (Find::Starts("Disconnecting and discouraging peer"), Seen::Discouraged),
    // From Core's sources: "Disk space is too low!", "Disk space for … may not accommodate…".
    (Find::Contains("Disk space"), Seen::DiskSpace),
    // From Core's sources, with -debug=prune: "Prune: target=…MiB actual=…MiB … removed 3 blk/rev pairs".
    (Find::Starts("Prune: target="), Seen::Pruned),
];

/// The event for `line`, if it is worth one: a line matching [`PATTERNS`], or any other line of
/// level warning or error, as the node wrote it. I2P sessions destroyed at shutdown are left to the
/// raw tail.
pub fn classify(line: &Line<'_>) -> Option<(Severity, String)> {
    let message = line.message.trim();
    let seen = seen(message);
    let number = |text: &str| -> String {
        let digits: String =
            text.chars().skip_while(|c| !c.is_ascii_digit()).take_while(char::is_ascii_digit).collect();
        if digits.is_empty() { "?".to_owned() } else { digits }
    };
    let event = match seen {
        Some(Seen::StaleTip) => {
            let seconds = between(message, "last tip update: ", " seconds").and_then(|s| s.parse::<u64>().ok());
            let text = match seconds {
                Some(seconds) => format!("Potential stale tip: no new block for {} minutes", seconds / 60),
                None => "Potential stale tip detected".to_owned(),
            };
            (Severity::Warning, text)
        }
        Some(Seen::Starting) => (Severity::Info, "Node starting".to_owned()),
        Some(Seen::Started) => (Severity::Info, "Node started: done loading".to_owned()),
        Some(Seen::ShuttingDown) => (Severity::Warning, "Node shutting down".to_owned()),
        Some(Seen::Stopped) => (Severity::Warning, "Node stopped".to_owned()),
        Some(Seen::TorPublished) => (Severity::Info, "Tor: onion service published".to_owned()),
        Some(Seen::I2pSession) if message.contains("created") => (Severity::Info, "I2P: session created".to_owned()),
        Some(Seen::I2pSession) => return None,
        Some(Seen::Misbehaving) => {
            let id = number(between(message, "peer=", " ").unwrap_or(""));
            let reason = message.split_once('(').map_or("", |(_, r)| r.trim_end_matches(')'));
            let text = if reason.is_empty() {
                format!("Peer {id} misbehaving")
            } else {
                format!("Peer {id} misbehaving: {reason}")
            };
            (Severity::Warning, text)
        }
        Some(Seen::Discouraged) => {
            (Severity::Warning, format!("Peer {} discouraged and disconnected", number(message)))
        }
        Some(Seen::DiskSpace) => (Severity::Error, message.to_owned()),
        Some(Seen::Pruned) => {
            let files = between(message, "removed ", " blk/rev").map_or_else(|| "some".to_owned(), number);
            (Severity::Info, format!("Pruned {files} old block files"))
        }
        None => match line.level {
            Some(severity @ (Severity::Warning | Severity::Error)) => (severity, message.to_owned()),
            _ => return None,
        },
    };
    Some(event)
}

/// The text of `message` between `start` and the next `end`, or to its end.
fn between<'a>(message: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let (_, after) = message.split_once(start)?;
    Some(after.split_once(end).map_or(after, |(inside, _)| inside))
}

/// `text` with every address replaced by [`HIDDEN`]: IPv4 and IPv6 addresses with or without a
/// port, onion and I2P names, and Tor's service ids without their suffix. Words are split at
/// anything other than letters, digits, `.`, `:`, `[`, `]` and `%`.
///
/// Masking again changes nothing: the text is masked until it stops changing, since the
/// parentheses of [`HIDDEN`] split a word and the pieces left may be addresses themselves, as
/// `::1` is after `2001:db8::fe80`.
pub fn mask(text: &str) -> String {
    /// Passes at most; each hides at least one address, and real lines need one or two.
    const PASSES: usize = 32;
    let mut current = mask_once(text);
    // A pass that changes nothing would change nothing the next time either: most lines have no
    // address, and stop here.
    if current == text {
        return current;
    }
    for _ in 1..PASSES {
        let next = mask_once(&current);
        if next == current {
            break;
        }
        current = next;
    }
    current
}

/// Whether `c` is part of a word [`mask`] looks at.
fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '[' | ']' | '%')
}

/// One pass of [`mask`] over the words of `text`.
fn mask_once(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    for c in text.chars() {
        if is_word_char(c) {
            word.push(c);
        } else {
            out.push_str(&mask_word(&word));
            word.clear();
            out.push(c);
        }
    }
    out.push_str(&mask_word(&word));
    out
}

/// The most colon-separated pieces an address spans: eight IPv6 groups and a port.
const ADDRESS_PIECES: usize = 9;

/// `word` with [`HIDDEN`] in place of every address in it: the whole word, which may end in `::`
/// as an IPv6 prefix does; or, past any `[` that opens it and any `.`, `:` or `]` that ends it, each
/// longest run of its colon-separated pieces that is an address, from the left, as in
/// `peer:203.0.113.7`, `203.0.113.7:8333:8333` or `203.0.113.7:203.0.113.8`.
fn mask_word(word: &str) -> Cow<'_, str> {
    // Every address has a dot or a colon, except an onion or I2P key without its suffix, 56 or 52
    // characters: a word with neither, of another length, is most of a line and has none.
    if !word.contains(['.', ':']) && !matches!(word.trim_start_matches('[').trim_end_matches(']').len(), 52 | 56) {
        return Cow::Borrowed(word);
    }
    let has_text = |text: &str| text.chars().any(|c| c.is_ascii_alphanumeric());
    // A word of colons alone, such as `::`, is punctuation, not the unspecified address.
    if has_text(word) && is_address(word) {
        return Cow::Borrowed(HIDDEN);
    }
    let opened = word.find(|c| c != '[').unwrap_or(word.len());
    let (lead, rest) = word.split_at_checked(opened).unwrap_or(("", word));
    let trimmed = rest.trim_end_matches(['.', ':', ']']);
    // The `::` that ends an IPv6 prefix belongs to it, as in `peer:2001:db8:abcd::.`.
    let core = rest
        .get(trimmed.len()..)
        .filter(|t| t.starts_with("::"))
        .map_or(trimmed, |_| rest.get(..trimmed.len().saturating_add(2)).unwrap_or(trimmed));
    let tail = rest.get(core.len()..).unwrap_or("");
    let pieces: Vec<&str> = core.split(':').collect();
    let mut out: Vec<String> = Vec::with_capacity(pieces.len());
    let mut start = 0;
    while let Some(first) = pieces.get(start) {
        let longest = (start..pieces.len().min(start.saturating_add(ADDRESS_PIECES))).rev().find(|&end| {
            let candidate = pieces.get(start..=end).map(|run| run.join(":")).unwrap_or_default();
            has_text(&candidate) && is_address(&candidate)
        });
        match longest {
            Some(end) => {
                out.push(HIDDEN.to_owned());
                start = end.saturating_add(1);
            }
            None => {
                out.push((*first).to_owned());
                start = start.saturating_add(1);
            }
        }
    }
    Cow::Owned(format!("{lead}{}{tail}", out.join(":")))
}

/// Whether `word` is an address, with or without a port.
fn is_address(word: &str) -> bool {
    if word.is_empty() {
        return false;
    }
    let lower = word.to_ascii_lowercase();
    let without_port = |text: &str| -> String {
        match text.rsplit_once(':') {
            Some((host, port)) if port.parse::<u16>().is_ok() && (host.ends_with(']') || !host.contains(':')) => {
                host.to_owned()
            }
            _ => text.to_owned(),
        }
    };
    let host = without_port(&lower);
    let host = host.trim_start_matches('[').trim_end_matches(']');
    // A name has no colon left once its port is off: `peer:x.onion` is a label and a name.
    if !host.contains(':') && (host.ends_with(".onion") || host.ends_with(".i2p")) {
        return true;
    }
    let base32 = |s: &str| s.bytes().all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b));
    if (host.len() == 56 || host.len() == 52) && base32(host) {
        return true;
    }
    let host = host.split_once('%').map_or(host, |(ip, _)| ip);
    if host.parse::<std::net::Ipv4Addr>().is_ok() {
        return true;
    }
    host.contains(':') && host.parse::<std::net::Ipv6Addr>().is_ok()
}

/// [`mask`] of the start of `text`: all of it within `bytes`, else up to the last character
/// before `bytes` that ends a word, then `…`. A hostile line of one long word costs little, and
/// no part of an address is left at the cut.
pub fn mask_bounded(text: &str, bytes: usize) -> String {
    if text.len() <= bytes {
        return mask(text);
    }
    let cut = text
        .char_indices()
        .take_while(|&(at, _)| at < bytes)
        .filter(|&(_, c)| !is_word_char(c))
        .last()
        .map_or(0, |(at, _)| at);
    let mut masked = mask(text.get(..cut).unwrap_or(""));
    masked.push('…');
    masked
}

/// What an event from a log line says, cut to the length events keep, with addresses taken out
/// when `hide`.
pub fn event_text(text: &str, hide: bool) -> Box<str> {
    if hide { events::bounded(&mask_bounded(text, MASKED_BYTES)) } else { events::bounded(text) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lines recorded from a running node, anonymised there and generalised.
    const RECORDED: &str = include_str!("../tests/fixtures/core/debug.log");

    use crate::test_util::TempDir;

    /// Times, levels and prefixes are taken off; the message stays.
    #[test]
    fn lines_are_split() {
        let line = parse("2026-11-12T06:25:48Z [warning] Ignoring unknown configuration value nosuchoption");
        assert_eq!(line.time, Some(1_794_464_748));
        assert_eq!(line.level, Some(Severity::Warning));
        assert_eq!(line.message, "Ignoring unknown configuration value nosuchoption");
        let line = parse("2026-11-12T06:25:48.123456Z [msghand] [net:error] something");
        assert_eq!((line.time, line.level, line.message), (Some(1_794_464_748), Some(Severity::Error), "something"));
        let line = parse("no time here [warning] x");
        assert_eq!((line.time, line.level, line.message), (None, None, "no time here [warning] x"));
        assert_eq!(parse("2026-13-40T99:00:00Z x").time, None);
        assert_eq!(parse("").message, "");
    }

    /// Every recorded line splits, and those worth an event are found as the table says.
    #[test]
    fn recorded_lines() {
        let found: Vec<(Severity, String)> = RECORDED.lines().filter_map(|l| classify(&parse(l))).collect();
        assert!(RECORDED.lines().all(|l| parse(l).time.is_some()));
        let has = |severity: Severity, text: &str| found.iter().any(|(s, t)| *s == severity && t == text);
        assert!(has(Severity::Warning, "Potential stale tip: no new block for 34 minutes"));
        assert!(has(Severity::Info, "Node started: done loading"));
        assert!(has(Severity::Warning, "Node shutting down"));
        assert!(has(Severity::Warning, "Node stopped"));
        assert!(has(Severity::Info, "Tor: onion service published"));
        assert!(has(Severity::Info, "I2P: session created"));
        assert!(has(Severity::Error, "Couldn't listen: Cannot connect to 127.0.0.1:7656"));
        assert!(has(Severity::Warning, "Ignoring unknown configuration value nosuchoption"));
        // New tips, peers and debug lines are left to RPC and the raw tail.
        for quiet in ["UpdateTip", "peer connected", "[net]", "Saw new", "Destroying I2P", "Loading banlist"] {
            assert!(RECORDED.lines().filter(|l| l.contains(quiet)).all(|l| classify(&parse(l)).is_none()), "{quiet}");
        }
    }

    /// The wordings not yet seen in recorded lines, from Core's sources.
    #[test]
    fn source_wordings() {
        let event = |line: &str| classify(&parse(line));
        let warning = |text: &str| Some((Severity::Warning, text.to_owned()));
        assert_eq!(
            event("2026-01-01T00:00:00Z [net] Misbehaving: peer=12 (invalid header received)"),
            warning("Peer 12 misbehaving: invalid header received")
        );
        assert_eq!(
            event("2026-01-01T00:00:00Z [net] Disconnecting and discouraging peer 12!"),
            warning("Peer 12 discouraged and disconnected")
        );
        assert_eq!(
            event("2026-01-01T00:00:00Z [error] Disk space is too low!"),
            Some((Severity::Error, "Disk space is too low!".to_owned()))
        );
        let prune = "2026-01-01T00:00:00Z [prune] Prune: target=550MiB actual=549MiB diff=1MiB \
                     max_prune_height=900000 removed 3 blk/rev pairs";
        assert_eq!(event(prune), Some((Severity::Info, "Pruned 3 old block files".to_owned())));
        let start = event("2026-01-01T00:00:00Z Bitcoin Core version v31.0.0 (release build)");
        assert_eq!(start.map(|e| e.1).as_deref(), Some("Node starting"));
    }

    /// Addresses of every kind are masked; times, heights and hashes are not.
    #[test]
    fn addresses_are_masked() {
        let onion = format!("{}.onion", "a".repeat(56));
        let text = format!(
            "peer 203.0.113.7:8333 and [2001:db8::1]:8333, 2001:db8::2. {onion}:8333 {} x.b32.i2p:0 \
             at 12:34:56 height=975537 hash=00ab 127.0.0.1:7656: refused",
            "b".repeat(56)
        );
        assert_eq!(
            mask(&text),
            "peer (hidden) and (hidden), (hidden). (hidden) (hidden) (hidden) at 12:34:56 height=975537 \
             hash=00ab (hidden): refused"
        );
        assert_eq!(&*event_text("Cannot connect to 127.0.0.1:7656", true), "Cannot connect to (hidden)");
        for line in RECORDED.lines().chain([text.as_str(), "a.onion:abc [::1]:x ::", "1.2.3.4.5 :8333"]) {
            assert_eq!(mask(&mask(line)), mask(line), "{line}");
        }
        assert_eq!(&*event_text("Cannot connect to 127.0.0.1:7656", false), "Cannot connect to 127.0.0.1:7656");
        // Keys without their suffix, bracketed too, are found by their length; a line with no
        // address comes back as it was.
        assert_eq!(mask(&format!("[{}] {}", "c".repeat(52), "d".repeat(56))), "(hidden) (hidden)");
        assert_eq!(mask(&"e".repeat(53)), "e".repeat(53));
        assert_eq!(mask("UpdateTip: new best height=975537"), "UpdateTip: new best height=975537");
    }

    /// An address after a label and a colon, an IPv6 prefix, and an address with two ports are
    /// masked too; a colon between words is left alone.
    #[test]
    fn labelled_addresses_are_masked() {
        let table = [
            ("Added connection peer:203.0.113.7", "Added connection peer:(hidden)"),
            ("addr:203.0.113.7:8333 sent", "addr:(hidden) sent"),
            ("from:[2001:db8::1]:8333", "from:(hidden)"),
            ("address:2001:db8::1", "address:(hidden)"),
            ("connected to:203.0.113.7:8333", "connected to:(hidden)"),
            ("banned 2001:db8:abcd::/48 until", "banned (hidden)/48 until"),
            ("peer 203.0.113.7:8333:8333", "peer (hidden):8333"),
            ("onion:abcd.onion:8333.", "onion:(hidden)."),
            ("time 12:34:56 note: done :: ok", "time 12:34:56 note: done :: ok"),
            ("203.0.113.7:203.0.113.8", "(hidden):(hidden)"),
            ("203.0.113.7:8333::1", "(hidden)(hidden)"),
            ("2001:db8::fe80::1", "(hidden)(hidden)"),
            ("203.0.113.7:8333:203.0.113.8:8333", "(hidden):(hidden)"),
            ("addr:203.0.113.7:addr:203.0.113.8", "addr:(hidden):addr:(hidden)"),
            ("peer:203.0.113.7:8333:8333", "peer:(hidden):8333"),
            ("x:203.0.113.7:8333]", "x:(hidden)]"),
            ("[peer:203.0.113.7:8333]", "[peer:(hidden)]"),
            ("log peer:2001:db8:abcd:: end", "log peer:(hidden) end"),
            ("log addr=2001:db8:abcd:: end", "log addr=(hidden) end"),
            ("log 2001:db8:abcd::. end", "log (hidden). end"),
            ("log 2001:db8:abcd::, end", "log (hidden), end"),
            ("(2001:db8:abcd::)", "((hidden))"),
            ("peer:2001:db8:abcd::: end", "peer:(hidden): end"),
            ("peer:203.0.113.7::", "peer:(hidden)::"),
        ];
        for (line, masked) in table {
            assert_eq!(mask(line), masked, "{line}");
            assert_eq!(mask(masked), masked, "{line}");
            for leak in ["203.0.113", "2001:db8", "abcd.onion"] {
                assert!(!mask(line).contains(leak), "{line}");
            }
        }
    }

    /// A long line is masked up to a word's end before [`MASKED_BYTES`], then cut, leaving no part
    /// of an address; a short one is masked whole.
    #[test]
    fn long_lines_are_masked_in_part() {
        assert_eq!(mask_bounded("peer 203.0.113.7 ok", MASKED_BYTES), "peer (hidden) ok");
        let line = format!("{} 203.0.113.7", "x ".repeat(MASKED_BYTES));
        let masked = mask_bounded(&line, MASKED_BYTES);
        assert!(masked.ends_with('…') && masked.len() <= MASKED_BYTES + '…'.len_utf8());
        assert!(!masked.contains("203.0"));
        let word = "::1".repeat(MASKED_BYTES);
        assert_eq!(mask_bounded(&word, MASKED_BYTES), "…");
        let glued = format!("a {}", "203.0.113.7".repeat(MASKED_BYTES));
        assert_eq!(mask_bounded(&glued, MASKED_BYTES), "a…");
    }

    /// Masking twice changes nothing more than masking once, on lines glued from address fragments
    /// at random, as the `node_log` fuzz target asserts.
    #[test]
    fn masking_is_idempotent() {
        const FRAGMENTS: [&str; 22] = [
            "203.0.113.7",
            "203.0.113.8",
            "8333",
            "::",
            ":",
            "[",
            "]",
            "2001:db8",
            "::1",
            "fe80",
            "addr",
            "peer",
            ".",
            " ",
            "abcd.onion",
            "1.2",
            "%",
            "x",
            "0",
            "(",
            ")",
            "ffff",
        ];
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |bound: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            usize::try_from(state % u64::try_from(bound).unwrap()).unwrap()
        };
        for _ in 0..100_000 {
            let count = 1 + next(12);
            let line: String = (0..count).map(|_| FRAGMENTS[next(FRAGMENTS.len())]).collect();
            let masked = mask(&line);
            assert_eq!(mask(&masked), masked, "{line}");
        }
    }

    /// The tail reads what is there at first, then what is added, cuts long lines and follows a
    /// rotation and a truncation.
    #[test]
    #[expect(clippy::disallowed_methods, reason = "the test writes, moves and truncates the log it follows")]
    fn tail_follows_the_file() {
        use std::io::Write;
        let dir = TempDir::new("nodelog-follow");
        let path = dir.path().join("debug.log");
        let mut file = File::create(&path).unwrap();
        writeln!(file, "old line").unwrap();
        let mut tail = Tail::new(path.clone());
        assert_eq!(tail.poll().unwrap(), ["old line"]);
        write!(file, "second").unwrap();
        assert!(tail.poll().unwrap().is_empty());
        writeln!(file, " half").unwrap();
        writeln!(file, "{}", "x".repeat(NODE_LOG_LINE_BYTES + 10)).unwrap();
        let lines = tail.poll().unwrap();
        assert_eq!(lines.first().map(String::as_str), Some("second half"));
        assert!(lines.get(1).is_some_and(|l| l.ends_with('…') && l.len() == NODE_LOG_LINE_BYTES + '…'.len_utf8()));
        // Rotation: the file moved away and a new one at the path.
        writeln!(file, "last of the old file").unwrap();
        std::fs::rename(&path, path.with_extension("1")).unwrap();
        let mut new = File::create(&path).unwrap();
        writeln!(new, "first of the new file").unwrap();
        assert_eq!(tail.poll().unwrap(), ["last of the old file", "first of the new file"]);
        // More of the old file than one poll reads: all of it, then the new one.
        let line = format!("{}\n", "z".repeat(999));
        let count = usize::try_from(NODE_LOG_READ_BYTES * 5 / 2 / 1000).unwrap();
        new.write_all(line.repeat(count).as_bytes()).unwrap();
        std::fs::rename(&path, path.with_extension("2")).unwrap();
        let mut new = File::create(&path).unwrap();
        writeln!(new, "newest").unwrap();
        let mut read = Vec::new();
        for _ in 0..4 {
            read.extend(tail.poll().unwrap());
        }
        assert_eq!(read.len(), count + 1);
        assert_eq!(read.last().map(String::as_str), Some("newest"));
        // Truncation in place.
        drop(new);
        let mut new = std::fs::OpenOptions::new().write(true).truncate(true).open(&path).unwrap();
        writeln!(new, "after").unwrap();
        assert_eq!(tail.poll().unwrap(), ["after"]);
    }

    /// The poll that finishes a rotated file reads the new one only with the bytes left of its
    /// limit: no poll reads more than that, across the two files.
    #[test]
    #[expect(clippy::disallowed_methods, reason = "the test writes the log it reads")]
    fn rotation_keeps_the_poll_limit() {
        let dir = TempDir::new("nodelog-rotation-limit");
        let path = dir.path().join("debug.log");
        std::fs::write(&path, "start\n").unwrap();
        let mut tail = Tail::new(path.clone());
        assert_eq!(tail.poll().unwrap(), ["start"]);
        let line = format!("{}\n", "o".repeat(999));
        let old_lines = usize::try_from(NODE_LOG_READ_BYTES * 3 / 2 / 1000).unwrap();
        let mut old = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        io::Write::write_all(&mut old, line.repeat(old_lines).as_bytes()).unwrap();
        std::fs::rename(&path, path.with_extension("1")).unwrap();
        let new_lines = usize::try_from(NODE_LOG_READ_BYTES / 1000).unwrap();
        std::fs::write(&path, line.replace('o', "n").repeat(new_lines)).unwrap();
        // Lines of 1000 bytes: a poll within the limit gives at most this many.
        let most = usize::try_from(NODE_LOG_READ_BYTES / 1000 + 1).unwrap();
        let mut read = Vec::new();
        for _ in 0..4 {
            let lines = tail.poll().unwrap();
            assert!(lines.len() <= most, "{} lines in one poll", lines.len());
            read.extend(lines);
        }
        assert_eq!(read.len(), old_lines + new_lines);
        assert!(read.iter().take(old_lines).all(|l| l.starts_with('o')));
        assert!(read.iter().skip(old_lines).all(|l| l.starts_with('n')));
    }

    /// At the start only the end of a long file is read, from a whole line; a poll reads a bounded
    /// amount; a missing file and a directory are errors.
    #[test]
    #[expect(clippy::disallowed_methods, reason = "the test writes the log it reads")]
    fn reads_are_bounded() {
        let dir = TempDir::new("nodelog-bounded");
        let path = dir.path().join("debug.log");
        let line = format!("{}\n", "y".repeat(999));
        let count = usize::try_from(NODE_LOG_TAIL_BYTES * 3 / 1000).unwrap();
        std::fs::write(&path, line.repeat(count)).unwrap();
        let mut tail = Tail::new(path.clone());
        let lines = tail.poll().unwrap();
        assert!(!lines.is_empty() && lines.iter().all(|l| l.len() == 999));
        assert!(lines.len() <= usize::try_from(NODE_LOG_TAIL_BYTES / 1000).unwrap());
        assert!(tail.poll().unwrap().is_empty());
        assert!(Tail::new(path.with_extension("missing")).poll().is_err());
        assert!(Tail::new(dir.path().to_path_buf()).poll().is_err());
    }
}
