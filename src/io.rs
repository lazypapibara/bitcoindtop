//! Reading with a size limit.
//!
//! Every file and stream bitcoindtop reads goes through this module, so no input can make it read, or
//! hold in memory, more than the limit chosen for it in [`crate::limits`]. The standard library's
//! unbounded readers (`std::fs::read`, `Read::read_to_end` and similar) are forbidden everywhere else by
//! `clippy.toml`.

// Code reading outside input: no unchecked arithmetic.
#![deny(clippy::arithmetic_side_effects)]

use std::error::Error;
use std::fmt;
use std::fs::File;
use std::io::{self as stdio, Read};
use std::path::{Path, PathBuf};

use zeroize::Zeroizing;

use crate::sanitize;

/// Why a limited read failed.
#[derive(Debug)]
pub enum ReadError {
    /// The operating system reported an error, such as a missing file or a denied permission.
    Io(stdio::Error),
    /// The input holds more bytes than the limit allows.
    TooLarge {
        /// The limit that was exceeded, in bytes.
        limit: u64,
    },
    /// The path names something other than a regular file: a directory, a FIFO, a device or a socket.
    /// Reading those could block forever or never end, so they are refused.
    NotAFile,
    /// The input was expected to be UTF-8 text and isn't.
    NotUtf8,
}

impl fmt::Display for ReadError {
    /// Describes the failure in a few words, for an error message or the log.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::TooLarge { limit } => write!(f, "larger than the limit of {limit} bytes"),
            Self::NotAFile => f.write_str("not a regular file"),
            Self::NotUtf8 => f.write_str("not valid UTF-8 text"),
        }
    }
}

impl Error for ReadError {
    /// The operating system's error, when there is one, so the whole chain can be logged.
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::TooLarge { .. } | Self::NotAFile | Self::NotUtf8 => None,
        }
    }
}

/// A failed read of a file, with the path that was being read (: every error carries its context).
#[derive(Debug)]
pub struct FileError {
    /// The file that was being read.
    pub path: PathBuf,
    /// What went wrong.
    pub error: ReadError,
}

impl fmt::Display for FileError {
    /// `cannot read <path>: <reason>`, with any control characters in the path made visible.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = self.path.to_string_lossy();
        write!(f, "cannot read {}: {}", sanitize::for_message(&path), self.error)
    }
}

impl Error for FileError {
    /// The underlying [`ReadError`].
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.error)
    }
}

/// Reads everything from `reader`, failing with [`ReadError::TooLarge`] if it holds more than `limit`
/// bytes. At most `limit + 1` bytes are ever read.
pub fn read_limited(reader: impl Read, limit: u64) -> Result<Vec<u8>, ReadError> {
    // Whatever the caller asks, nothing larger than this is held whole: larger inputs are streamed.
    let limit = limit.min(crate::limits::IN_MEMORY_BYTES);
    let mut bytes = Vec::new();
    // Read one byte more than allowed: if it arrives, the input is too large.
    #[expect(
        clippy::disallowed_methods,
        reason = "bounded by take(): this is the one place where read_to_end is made safe"
    )]
    let read = reader.take(limit.saturating_add(1)).read_to_end(&mut bytes);
    read.map_err(ReadError::Io)?;
    // On every supported platform a usize fits in a u64; if it ever didn't, the input is too large.
    let too_large = u64::try_from(bytes.len()).map_or(true, |len| len > limit);
    if too_large {
        return Err(ReadError::TooLarge { limit });
    }
    Ok(bytes)
}

/// Like [`read_limited`], for input that must be UTF-8 text.
pub fn read_limited_to_string(reader: impl Read, limit: u64) -> Result<String, ReadError> {
    String::from_utf8(read_limited(reader, limit)?).map_err(|_| ReadError::NotUtf8)
}

/// Reads the regular file at `path`, failing if it holds more than `limit` bytes.
///
/// The file is opened without blocking (`O_NONBLOCK`), so a FIFO or a device planted at the path
/// can't hang the open, then checked on the open descriptor: anything that isn't a regular file is
/// refused before a byte is read. Checking the path first and opening it after would leave a moment
/// for it to be swapped. Symbolic links are followed: the node's data
/// directory is often a link to an external disk.
pub fn read_file(path: &Path, limit: u64) -> Result<Vec<u8>, FileError> {
    let file = open_regular(path).map_err(|error| FileError { path: path.to_path_buf(), error })?;
    read_limited(file, limit).map_err(|error| FileError { path: path.to_path_buf(), error })
}

/// Opens `path` for reading as [`read_file`] does: read-only, without blocking, and refused unless
/// it is a regular file, checked on the open descriptor. For a file read a little at a time, such
/// as the node's log (`nodelog`).
pub fn open_regular(path: &Path) -> Result<File, ReadError> {
    use rustix::fs::{Mode, OFlags};
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let descriptor = rustix::fs::open(path, flags, Mode::empty()).map_err(|e| ReadError::Io(e.into()))?;
    let file = File::from(descriptor);
    if !file.metadata().map_err(ReadError::Io)?.is_file() {
        return Err(ReadError::NotAFile);
    }
    Ok(file)
}

/// Like [`read_file`], for a file that must be UTF-8 text.
pub fn read_file_to_string(path: &Path, limit: u64) -> Result<String, FileError> {
    let bytes = read_file(path, limit)?;
    String::from_utf8(bytes).map_err(|_| FileError { path: path.to_path_buf(), error: ReadError::NotUtf8 })
}

/// Like [`read_file_to_string`], for a file holding a secret, such as `bitcoin.conf` with its
/// `rpcpassword`: read into one buffer allocated for the whole limit up front, so growing it leaves
/// no copy behind, and wiped when dropped, after an error too.
pub fn read_file_to_secret_string(path: &Path, limit: u64) -> Result<Zeroizing<String>, FileError> {
    let fail = |error| FileError { path: path.to_path_buf(), error };
    let limit = limit.min(crate::limits::IN_MEMORY_BYTES);
    let file = open_regular(path).map_err(fail)?;
    let capacity = usize::try_from(limit.saturating_add(1)).map_err(|_| fail(ReadError::TooLarge { limit }))?;
    let mut bytes = Zeroizing::new(Vec::with_capacity(capacity));
    // One byte more than allowed fits too: if it arrives, the file is too large.
    #[expect(clippy::disallowed_methods, reason = "bounded by take(), into a buffer that already holds it")]
    let read = file.take(limit.saturating_add(1)).read_to_end(&mut bytes);
    read.map_err(|error| fail(ReadError::Io(error)))?;
    if u64::try_from(bytes.len()).map_or(true, |len| len > limit) {
        return Err(fail(ReadError::TooLarge { limit }));
    }
    match String::from_utf8(std::mem::take(&mut *bytes)) {
        Ok(text) => Ok(Zeroizing::new(text)),
        Err(error) => {
            drop(Zeroizing::new(error.into_bytes()));
            Err(fail(ReadError::NotUtf8))
        }
    }
}

/// The first `limit` bytes of the regular file at `path`, or all of it if shorter: cut, not refused,
/// for a file only the start of which is wanted, such as a process's command line. Read into one
/// buffer allocated for the whole limit up front, so growing it leaves no copy behind, and wiped
/// when dropped, since the rest of a command line may hold a password.
pub fn read_file_start(path: &Path, limit: u64) -> Result<Zeroizing<Vec<u8>>, FileError> {
    let fail = |error| FileError { path: path.to_path_buf(), error };
    let limit = limit.min(crate::limits::IN_MEMORY_BYTES);
    let file = open_regular(path).map_err(fail)?;
    let capacity = usize::try_from(limit).map_err(|_| fail(ReadError::TooLarge { limit }))?;
    let mut bytes = Zeroizing::new(Vec::with_capacity(capacity));
    #[expect(clippy::disallowed_methods, reason = "bounded by take(), into a buffer that already holds it")]
    let read = file.take(limit).read_to_end(&mut bytes);
    read.map_err(|error| fail(ReadError::Io(error)))?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// This crate's own manifest, a regular file that is always there during tests.
    fn manifest() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")
    }

    /// Input exactly at the limit is accepted.
    #[test]
    fn input_at_the_limit_is_read() {
        assert_eq!(read_limited(Cursor::new(b"12345"), 5).unwrap(), b"12345");
    }

    /// A file with a secret reads as the plain reader does: whole up to the limit, refused past it
    /// or when it isn't UTF-8.
    #[test]
    fn secret_string_files() {
        let dir = crate::test_util::TempDir::new("io-secret");
        let path = dir.path().join("bitcoin.conf");
        #[expect(clippy::disallowed_methods, reason = "the test writes the files to read")]
        let write = |bytes: &[u8]| std::fs::write(&path, bytes).unwrap();
        write(b"rpcpassword=s3cret\n");
        assert_eq!(read_file_to_secret_string(&path, 19).unwrap().as_str(), "rpcpassword=s3cret\n");
        assert!(matches!(
            read_file_to_secret_string(&path, 18),
            Err(FileError { error: ReadError::TooLarge { .. }, .. })
        ));
        write(b"rpcpassword=\xff\n");
        assert!(matches!(read_file_to_secret_string(&path, 100), Err(FileError { error: ReadError::NotUtf8, .. })));
    }

    /// The start of a file is cut at the limit rather than refused, and a shorter file is read
    /// whole, into a buffer that never grew.
    #[test]
    fn file_start() {
        let dir = crate::test_util::TempDir::new("io-start");
        let path = dir.path().join("cmdline");
        #[expect(clippy::disallowed_methods, reason = "the test writes the file to read")]
        std::fs::write(&path, b"/usr/bin/bitcoind\0-rpcpassword=s3cret\0").unwrap();
        let start = read_file_start(&path, 18).unwrap();
        assert_eq!(start.as_slice(), b"/usr/bin/bitcoind\0");
        assert_eq!(start.capacity(), 18);
        assert_eq!(read_file_start(&path, 100).unwrap().as_slice(), b"/usr/bin/bitcoind\0-rpcpassword=s3cret\0");
        assert!(read_file_start(dir.path(), 10).is_err());
    }

    /// One byte over the limit is refused.
    #[test]
    fn one_byte_over_the_limit_is_refused() {
        assert!(matches!(read_limited(Cursor::new(b"123456"), 5), Err(ReadError::TooLarge { limit: 5 })));
    }

    /// No more than `limit + 1` bytes are taken from an endless source.
    #[test]
    fn endless_input_stops_at_the_limit() {
        let mut endless = stdio::repeat(b'x');
        assert!(matches!(read_limited(&mut endless, 1000), Err(ReadError::TooLarge { .. })));
    }

    /// A limit of zero accepts only empty input, and the largest limit doesn't overflow.
    #[test]
    fn extreme_limits() {
        assert_eq!(read_limited(Cursor::new(b""), 0).unwrap(), b"");
        assert!(read_limited(Cursor::new(b"x"), 0).is_err());
        assert_eq!(read_limited(Cursor::new(b"x"), u64::MAX).unwrap(), b"x");
    }

    /// Text that isn't UTF-8 is refused by the text readers.
    #[test]
    fn invalid_utf8_is_refused() {
        assert!(matches!(read_limited_to_string(Cursor::new(b"\xff\xfe"), 10), Err(ReadError::NotUtf8)));
        assert_eq!(read_limited_to_string(Cursor::new("€".as_bytes()), 10).unwrap(), "€");
    }

    /// A regular file is read; the same file with a smaller limit is refused, naming the path.
    #[test]
    fn files_are_read_with_their_limit() {
        let text = read_file_to_string(&manifest(), 64 * 1024).unwrap();
        assert!(text.contains("name = \"bitcoindtop\""));
        let error = read_file(&manifest(), 10).unwrap_err();
        assert!(matches!(error.error, ReadError::TooLarge { limit: 10 }));
        assert!(error.to_string().contains("Cargo.toml: larger than the limit of 10 bytes"));
    }

    /// No limit lets more than [`crate::limits::IN_MEMORY_BYTES`] be read whole.
    #[test]
    fn whole_reads_are_capped() {
        let over = usize::try_from(crate::limits::IN_MEMORY_BYTES).unwrap() + 1;
        let error = read_limited(stdio::repeat(b'x').take(u64::try_from(over).unwrap()), u64::MAX).unwrap_err();
        assert!(matches!(error, ReadError::TooLarge { limit } if limit == crate::limits::IN_MEMORY_BYTES));
    }

    /// A directory is refused before it is read.
    #[test]
    fn directories_are_refused() {
        let error = read_file(Path::new(env!("CARGO_MANIFEST_DIR")), 1024).unwrap_err();
        assert!(matches!(error.error, ReadError::NotAFile));
    }

    /// A missing file gives the operating system's error, with the path.
    #[test]
    fn missing_files_report_the_os_error() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("no-such-file");
        let error = read_file(&path, 1024).unwrap_err();
        assert!(matches!(&error.error, ReadError::Io(e) if e.kind() == stdio::ErrorKind::NotFound));
        assert!(error.source().is_some());
    }

    /// Control characters in a path are made visible in the message.
    #[test]
    fn paths_in_messages_are_sanitised() {
        let error = read_file(Path::new("/nonexistent/\x1b[2J"), 1024).unwrap_err();
        assert!(error.to_string().starts_with("cannot read /nonexistent/\\u{1b}[2J: "));
    }

    /// A FIFO is refused at once, without waiting for a writer, even though nothing checked it before
    /// it was opened.
    #[cfg(target_os = "linux")]
    #[test]
    fn fifos_are_refused_without_blocking() {
        let dir = crate::test_util::TempDir::new("io-fifo");
        let path = dir.path().join("cookie");
        let mode = rustix::fs::Mode::from_raw_mode(0o600);
        rustix::fs::mknodat(rustix::fs::CWD, &path, rustix::fs::FileType::Fifo, mode, 0).unwrap();
        let started = std::time::Instant::now();
        let error = read_file(&path, 1024).unwrap_err();
        assert!(matches!(error.error, ReadError::NotAFile));
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }

    /// On Unix, character devices such as `/dev/zero` are refused instead of read forever.
    #[cfg(unix)]
    #[test]
    fn devices_are_refused() {
        let error = read_file(Path::new("/dev/zero"), 1024).unwrap_err();
        assert!(matches!(error.error, ReadError::NotAFile));
    }
}
