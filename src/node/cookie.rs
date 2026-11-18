//! The node's authentication cookie.
//!
//! Bitcoin Core writes `__cookie__:<64 hexadecimal characters>` to `.cookie` in the network's data
//! directory each time it starts, readable by its user and, if configured, its group. bitcoindtop
//! reads it with a size limit, checks it is `user:password` in printable ASCII, and keeps it only as
//! a [`Secret`]; the buffer it was read into is wiped.

// Code reading outside input: no unchecked arithmetic.
#![deny(clippy::arithmetic_side_effects)]

use std::fmt;
use std::path::Path;

use zeroize::Zeroizing;

use crate::io::{self, FileError};
use crate::limits;
use crate::secret::Secret;

/// Why the cookie couldn't be used.
#[derive(Debug)]
pub enum CookieError {
    /// The file couldn't be read: missing, not readable, too large or not a regular file.
    File(FileError),
    /// The contents aren't `user:password` in printable ASCII.
    Malformed,
}

impl fmt::Display for CookieError {
    /// One line naming the problem; never the cookie's contents.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(error) => write!(f, "{error}"),
            Self::Malformed => f.write_str("the cookie file isn't user:password in printable characters"),
        }
    }
}

impl std::error::Error for CookieError {
    /// The file error, if that was the cause.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::File(error) => Some(error),
            Self::Malformed => None,
        }
    }
}

/// Reads the cookie at `path` and returns `user:password`, trimmed, as a [`Secret`].
pub fn read(path: &Path) -> Result<Secret, CookieError> {
    let bytes = Zeroizing::new(io::read_file(path, limits::COOKIE_BYTES).map_err(CookieError::File)?);
    parse(&bytes)
}

/// Checks the bytes of a cookie file: `user:password`, both non-empty, printable ASCII without spaces.
pub fn parse(bytes: &[u8]) -> Result<Secret, CookieError> {
    let text = bytes.trim_ascii();
    let colon = text.iter().position(|&b| b == b':').ok_or(CookieError::Malformed)?;
    if colon == 0 || colon.saturating_add(1) >= text.len() || !text.iter().all(u8::is_ascii_graphic) {
        return Err(CookieError::Malformed);
    }
    let text = std::str::from_utf8(text).map_err(|_| CookieError::Malformed)?;
    Ok(Secret::new(text.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cookie as Bitcoin Core writes it, with or without a final newline.
    #[test]
    fn reads_core_cookies() {
        let cookie = format!("__cookie__:{}", "ab12".repeat(16));
        assert_eq!(parse(cookie.as_bytes()).unwrap().expose(), cookie);
        assert_eq!(parse(format!("{cookie}\n").as_bytes()).unwrap().expose(), cookie);
    }

    /// Anything that isn't `user:password` in printable characters is refused.
    #[test]
    fn refuses_malformed() {
        for bad in [&b""[..], b"nocolon", b":password", b"user:", b"us er:pw", b"user:p\x1bw", b"user:\xff"] {
            assert!(matches!(parse(bad), Err(CookieError::Malformed)), "{}", String::from_utf8_lossy(bad));
        }
    }
}
