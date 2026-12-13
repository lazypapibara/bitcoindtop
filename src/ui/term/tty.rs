//! Talking to the real terminal for the palette query: raw mode, one write, a bounded wait.
//!
//! The terminal is put in raw mode for the query only, so its replies aren't echoed or held back for
//! a line, and is put back however the query ends, panics included, by a guard. The wait ends at the
//! timeout, at the end marker (DA1, outside tmux), or when every colour has come, whichever is first;
//! at most [`crate::limits::TERMINAL_REPLY_BYTES`] are read.
//!
//! A reply that comes after the wait would reach the dashboard as key presses: the
//! input already queued is discarded before the terminal is put back, and [`Query::complete`] tells
//! the dashboard whether more may still come, so it can ignore keys that arrive in a burst for a
//! moment. While the query runs, a signal or a panic puts the terminal's settings back too.

use std::io::{self, IsTerminal, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::termios::{OptionalActions, QueueSelector, Termios, tcflush, tcgetattr, tcsetattr};

use super::palette::{self, Palette};
use crate::limits;

/// The default wait for the replies.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(200);

/// What the palette query gave.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Query {
    /// The colours that came back.
    pub palette: Palette,
    /// Whether the replies ended, so no more can come: the end marker or every colour arrived, or
    /// nothing was asked.
    pub complete: bool,
}

/// Asks the terminal for its palette and returns what came back within `timeout`. Returns an empty,
/// complete query, without writing anything, when stdin or stdout isn't a terminal.
pub fn query_palette(in_tmux: bool, timeout: Duration) -> io::Result<Query> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    if !stdin.is_terminal() || !stdout.is_terminal() {
        return Ok(Query { palette: Palette::default(), complete: true });
    }
    let input = stdin.as_fd();
    let _raw = RawMode::enter(input)?;
    let mut out = stdout.lock();
    out.write_all(palette::query(in_tmux).as_bytes())?;
    out.flush()?;
    let read = read_replies(input, in_tmux, timeout);
    // Whatever else is queued, a reply's tail included, is dropped rather than read as keys later,
    // also when reading failed.
    if let Err(error) = tcflush(input, QueueSelector::IFlush) {
        crate::debug!("couldn't discard the terminal's input after the palette query: {error}");
    }
    let (replies, complete) = read?;
    Ok(Query { palette: palette::parse(&replies), complete })
}

/// Reads replies from `input` until the end marker, every colour, the byte limit or `timeout`;
/// returns them and whether they ended (the end marker or every colour), rather than the wait. A
/// signal, such as a window resize, interrupts neither the wait nor the read.
fn read_replies(input: BorrowedFd<'_>, in_tmux: bool, timeout: Duration) -> io::Result<(Vec<u8>, bool)> {
    let deadline = Instant::now() + timeout;
    let limit = usize::try_from(limits::TERMINAL_REPLY_BYTES).unwrap_or(4096);
    let mut replies = Vec::with_capacity(1024);
    let mut chunk = [0_u8; 512];
    while replies.len() < limit {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        let wait = Timespec {
            tv_sec: i64::try_from(left.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: i64::from(left.subsec_nanos()),
        };
        let mut fds = [PollFd::new(&input, PollFlags::IN)];
        match poll(&mut fds, Some(&wait)) {
            Ok(0) => break,
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(error) => return Err(error.into()),
        }
        let room = chunk.len().min(limit - replies.len());
        let n = match rustix::io::read(input, chunk.get_mut(..room).unwrap_or_default()) {
            Ok(n) => n,
            Err(rustix::io::Errno::INTR) => continue,
            Err(error) => return Err(error.into()),
        };
        if n == 0 {
            break;
        }
        replies.extend_from_slice(chunk.get(..n).unwrap_or_default());
        let done = if in_tmux { palette::parse(&replies).complete() } else { palette::has_da1_reply(&replies) };
        if done {
            return Ok((replies, true));
        }
    }
    Ok((replies, false))
}

/// The terminal in raw mode until dropped, when its previous settings come back.
struct RawMode<'fd> {
    /// The terminal.
    fd: BorrowedFd<'fd>,
    /// Its settings before.
    saved: Termios,
}

impl<'fd> RawMode<'fd> {
    /// Puts the terminal on `fd` in raw mode. Until the dashboard registers its own, the settings
    /// before are what a signal or a panic restores.
    fn enter(fd: BorrowedFd<'fd>) -> io::Result<Self> {
        let saved = tcgetattr(fd)?;
        let mut raw = saved.clone();
        raw.make_raw();
        let restore = saved.clone();
        crate::log::crash::set_restore(move || {
            if let Err(error) = tcsetattr(io::stdin().as_fd(), OptionalActions::Now, &restore) {
                crate::warn!("couldn't restore the terminal's settings: {error}");
            }
        });
        tcsetattr(fd, OptionalActions::Now, &raw)?;
        Ok(Self { fd, saved })
    }
}

impl Drop for RawMode<'_> {
    /// Puts the previous settings back; a failure is logged, since nothing else can be done here.
    fn drop(&mut self) {
        if let Err(error) = tcsetattr(self.fd, OptionalActions::Now, &self.saved) {
            crate::warn!("couldn't restore the terminal's settings after the palette query: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wait of more than a second waits the whole time: a reply after one second still arrives.
    #[test]
    fn waits_past_a_second() {
        let (reader, mut writer) = io::pipe().unwrap();
        let writing = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1100));
            writer.write_all(b"\x1b[?62;22c").unwrap();
        });
        let start = Instant::now();
        let (replies, complete) = read_replies(reader.as_fd(), false, Duration::from_secs(5)).unwrap();
        writing.join().unwrap();
        assert!(complete, "{replies:?} after {:?}", start.elapsed());
        assert!(start.elapsed() < Duration::from_secs(4));
    }
}
