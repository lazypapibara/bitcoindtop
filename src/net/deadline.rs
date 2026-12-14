//! A whole-request time limit on top of the per-read timeouts.
//!
//! A read timeout only bounds the wait for the next bytes: a server that sends one byte just before
//! each timeout keeps a request alive for as long as it likes, and pins the thread that made it.
//! [`Deadline`] wraps a connection and gives every read the smaller of its own timeout and the time
//! left until the deadline; once the deadline has passed, reads fail with [`io::ErrorKind::TimedOut`].
//! Every request bitcoindtop makes, with its SOCKS handshake, goes through one.

// Code reading outside input: no unchecked arithmetic.
#![deny(clippy::arithmetic_side_effects)]

use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

use super::connector::Stream;

/// A connection that must finish its request by a fixed time.
#[derive(Debug)]
pub struct Deadline<S> {
    /// The connection.
    inner: S,
    /// When the request must be over.
    until: Instant,
    /// How long one read or write may wait, as the caller set it.
    per_read: Duration,
}

impl<S: Stream> Deadline<S> {
    /// `inner`, which must finish within `total` from now; reads and writes wait at most `per_read`
    /// each.
    pub fn new(inner: S, total: Duration, per_read: Duration) -> Self {
        // A deadline past what the clock can hold has already passed: the request fails at once.
        let until = Instant::now().checked_add(total).unwrap_or_else(Instant::now);
        Self { inner, until, per_read }
    }

    /// The time left, or a timeout error once there is none.
    fn left(&self) -> io::Result<Duration> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "the request took longer than its time limit"));
        }
        Ok(left)
    }
}

impl<S: Stream> Read for Deadline<S> {
    /// Reads with the smaller of the per-read timeout and the time left.
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let wait = self.per_read.min(self.left()?);
        self.inner.set_read_timeout(Some(wait))?;
        let read = self.inner.read(buffer);
        self.timed_out(read)
    }
}

impl<S: Stream> Write for Deadline<S> {
    /// Writes with the smaller of the per-read timeout and the time left, as [`Read::read`] waits:
    /// a server that stops taking bytes can't hold the request past its deadline.
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let wait = self.per_read.min(self.left()?);
        self.inner.set_write_timeout(Some(wait))?;
        let written = self.inner.write(buffer);
        self.timed_out(written)
    }

    /// Flushes the connection.
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl<S: Stream> Deadline<S> {
    /// `result`, with a socket timeout said as what it is: some systems report it as
    /// `WouldBlock`, and the message tells a request over its limit from a server that went quiet.
    fn timed_out(&self, result: io::Result<usize>) -> io::Result<usize> {
        match result {
            Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                let what = if self.left().is_err() {
                    "the request took longer than its time limit"
                } else {
                    "no answer in time"
                };
                Err(io::Error::new(io::ErrorKind::TimedOut, what))
            }
            other => other,
        }
    }

    /// Sets how long one read may wait, within the deadline.
    pub fn set_per_read(&mut self, timeout: Duration) {
        self.per_read = timeout;
    }
}

#[cfg(test)]
#[expect(clippy::disallowed_methods, reason = "the test drains a stream that must time out")]
mod tests {
    use std::cell::Cell;

    use super::*;

    /// A connection that hands out one byte per read, each after the clock moved on.
    struct Trickle {
        /// The timeout the last read was given.
        last_timeout: Cell<Option<Duration>>,
        /// The timeout the last write was given.
        last_write_timeout: Cell<Option<Duration>>,
        /// Whether writes fail as a socket's write timeout does on some systems.
        stalled: bool,
        /// Bytes read so far.
        sent: usize,
    }

    impl Trickle {
        /// A connection that takes every write.
        fn new() -> Self {
            Self { last_timeout: Cell::new(None), last_write_timeout: Cell::new(None), stalled: false, sent: 0 }
        }
    }

    impl Read for Trickle {
        /// One byte, after a short pause.
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            std::thread::sleep(Duration::from_millis(5));
            self.sent = self.sent.saturating_add(1);
            if let Some(byte) = buffer.first_mut() {
                *byte = b'x';
                return Ok(1);
            }
            Ok(0)
        }
    }

    impl Write for Trickle {
        /// Takes everything, unless stalled.
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            if self.stalled {
                return Err(io::Error::from(io::ErrorKind::WouldBlock));
            }
            Ok(buffer.len())
        }

        /// Nothing to flush.
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Stream for Trickle {
        /// Remembers the timeout.
        fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
            self.last_timeout.set(timeout);
            Ok(())
        }

        /// Remembers the timeout.
        fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
            self.last_write_timeout.set(timeout);
            Ok(())
        }
    }

    /// A server that trickles bytes forever is cut off at the deadline, however short each wait.
    #[test]
    fn slow_drip_is_cut_off() {
        let trickle = Trickle::new();
        let mut stream = Deadline::new(trickle, Duration::from_millis(60), Duration::from_secs(30));
        let started = Instant::now();
        let mut sink = Vec::new();
        let error = io::copy(&mut Read::by_ref(&mut stream).take(1 << 20), &mut sink).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(stream.inner.sent > 0 && stream.inner.sent < 1000);
        // Each read waited at most the time left, not the 30 s per-read timeout.
        assert!(stream.inner.last_timeout.get().is_some_and(|t| t <= Duration::from_millis(60)));
        assert_eq!(stream.write(b"x").unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

    /// Within the deadline, reads keep the per-read timeout.
    #[test]
    fn per_read_timeout_kept() {
        let trickle = Trickle::new();
        let mut stream = Deadline::new(trickle, Duration::from_secs(60), Duration::from_secs(5));
        let mut byte = [0_u8; 1];
        assert_eq!(stream.read(&mut byte).unwrap(), 1);
        assert_eq!(stream.inner.last_timeout.get(), Some(Duration::from_secs(5)));
        stream.set_per_read(Duration::from_secs(1));
        assert_eq!(stream.read(&mut byte).unwrap(), 1);
        assert_eq!(stream.inner.last_timeout.get(), Some(Duration::from_secs(1)));
    }

    /// A write waits at most the time left when that is shorter than the per-read timeout, and a
    /// write that times out says so as a read does.
    #[test]
    fn writes_keep_to_the_deadline() {
        let mut stream = Deadline::new(Trickle::new(), Duration::from_secs(2), Duration::from_secs(30));
        assert_eq!(stream.write(b"x").unwrap(), 1);
        assert!(stream.inner.last_write_timeout.get().is_some_and(|t| t <= Duration::from_secs(2)));
        let mut stream = Deadline::new(Trickle::new(), Duration::from_secs(60), Duration::from_secs(5));
        assert_eq!(stream.write(b"x").unwrap(), 1);
        assert_eq!(stream.inner.last_write_timeout.get(), Some(Duration::from_secs(5)));
        stream.inner.stalled = true;
        let error = stream.write(b"x").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(error.to_string(), "no answer in time");
    }
}
