//! A SOCKS5 client for the Tor proxy: RFC 1928, with RFC 1929 username and password.
//!
//! The host is always sent to the proxy as a name (address type 3), so it is resolved inside Tor and
//! never looked up locally. Tor gives each distinct username and password its own circuit, so the
//! random [`Credentials`] made once per session keep bitcoindtop's traffic apart from the node's.
//! Every reply has a size fixed by the RFCs, apart from a name of at most 255 bytes, so nothing the
//! proxy sends can make bitcoindtop read more than a few hundred bytes.

// Code reading outside input: no unchecked arithmetic.
#![deny(clippy::arithmetic_side_effects)]

use std::fmt;
use std::io::{self, Read, Write};

use crate::limits;
use crate::rand;
use crate::secret::Secret;

/// The protocol version.
const VERSION: u8 = 5;
/// The username and password method (RFC 1929).
const METHOD_PASSWORD: u8 = 2;
/// The proxy's answer when it accepts none of the offered methods.
const NO_ACCEPTABLE_METHOD: u8 = 0xff;
/// The version of the username and password sub-negotiation.
const AUTH_VERSION: u8 = 1;
/// The CONNECT command.
const CONNECT: u8 = 1;
/// Address types.
const ATYP_IPV4: u8 = 1;
/// A name, resolved by the proxy.
const ATYP_NAME: u8 = 3;
/// An IPv6 address.
const ATYP_IPV6: u8 = 4;

/// The username and password sent to the proxy, random for each session.
#[derive(Clone, Debug)]
pub struct Credentials {
    /// The username: 32 hexadecimal characters.
    pub username: String,
    /// The password: 32 hexadecimal characters.
    pub password: Secret,
}

impl Credentials {
    /// New random credentials, from 16 random bytes each.
    pub fn random() -> io::Result<Self> {
        Ok(Self { username: rand::hex(16)?, password: Secret::new(rand::hex(16)?) })
    }
}

/// Asks the proxy on `stream` to connect to `host`:`port`; afterwards `stream` carries that
/// connection. `host` must be a valid name of at most 255 bytes; it is never resolved locally.
pub fn connect(
    stream: &mut (impl Read + Write),
    host: &str,
    port: u16,
    credentials: &Credentials,
) -> Result<(), SocksError> {
    let host_length = u8::try_from(host.len()).ok().filter(|&n| n > 0 && usize::from(n) <= limits::SOCKS_HOST_BYTES);
    let Some(host_length) = host_length.filter(|_| crate::net::addr::is_valid_name(host)) else {
        return Err(SocksError::InvalidHost);
    };

    // Greeting: version 5, one method offered, username and password.
    stream.write_all(&[VERSION, 1, METHOD_PASSWORD])?;
    let reply = read_array::<2>(stream)?;
    match reply {
        [VERSION, METHOD_PASSWORD] => {}
        [VERSION, NO_ACCEPTABLE_METHOD] => return Err(SocksError::NoAcceptableMethod),
        _ => return Err(SocksError::Malformed("the reply to the greeting")),
    }

    // Username and password (RFC 1929). Both are 32 ASCII characters, so their lengths fit a byte.
    let username = credentials.username.as_bytes();
    let password = credentials.password.expose().as_bytes();
    let (Ok(user_length), Ok(password_length)) = (u8::try_from(username.len()), u8::try_from(password.len())) else {
        return Err(SocksError::Malformed("credentials longer than 255 bytes"));
    };
    let mut auth =
        zeroize::Zeroizing::new(Vec::with_capacity(username.len().saturating_add(password.len()).saturating_add(3)));
    auth.push(AUTH_VERSION);
    auth.push(user_length);
    auth.extend_from_slice(username);
    auth.push(password_length);
    auth.extend_from_slice(password);
    stream.write_all(&auth)?;
    match read_array::<2>(stream)? {
        [AUTH_VERSION, 0] => {}
        [AUTH_VERSION, _] => return Err(SocksError::AuthenticationFailed),
        _ => return Err(SocksError::Malformed("the reply to the credentials")),
    }

    // CONNECT to the host by name.
    let mut request = vec![VERSION, CONNECT, 0, ATYP_NAME, host_length];
    request.extend_from_slice(host.as_bytes());
    request.extend_from_slice(&port.to_be_bytes());
    stream.write_all(&request)?;
    stream.flush()?;

    let [version, code, reserved, address_type] = read_array::<4>(stream)?;
    if version != VERSION || reserved != 0 {
        return Err(SocksError::Malformed("the reply to the connect request"));
    }
    // The bound address that follows is read and dropped, so the stream is left at the start of the
    // connection's data; its length depends on its type.
    let address_length = match address_type {
        ATYP_IPV4 => 4,
        ATYP_IPV6 => 16,
        ATYP_NAME => usize::from(read_array::<1>(stream)?[0]),
        _ => return Err(SocksError::Malformed("an unknown address type")),
    };
    let mut bound = [0; 255 + 2];
    stream.read_exact(bound.get_mut(..address_length.saturating_add(2)).unwrap_or_default())?;
    if code != 0 {
        return Err(SocksError::Refused(code));
    }
    Ok(())
}

/// Reads exactly `N` bytes.
fn read_array<const N: usize>(stream: &mut impl Read) -> io::Result<[u8; N]> {
    let mut buffer = [0; N];
    stream.read_exact(&mut buffer)?;
    Ok(buffer)
}

/// Why the proxy didn't make the connection.
#[derive(Debug)]
pub enum SocksError {
    /// The host isn't a valid name of 1–255 bytes.
    InvalidHost,
    /// Talking to the proxy failed, or it closed the connection.
    Io(io::Error),
    /// The proxy doesn't accept username and password authentication.
    NoAcceptableMethod,
    /// The proxy refused the credentials.
    AuthenticationFailed,
    /// The proxy couldn't or wouldn't connect; the RFC 1928 or Tor reply code.
    Refused(u8),
    /// The proxy's reply breaks the protocol.
    Malformed(&'static str),
}

impl From<io::Error> for SocksError {
    /// Wraps an I/O error.
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl fmt::Display for SocksError {
    /// One line naming the problem; reply codes are explained, Tor's own included.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidHost => f.write_str("the host name is invalid or longer than 255 bytes"),
            Self::Io(error) => write!(f, "talking to the Tor proxy failed: {error}"),
            Self::NoAcceptableMethod => f.write_str("the proxy doesn't accept username and password authentication"),
            Self::AuthenticationFailed => f.write_str("the proxy refused the credentials"),
            Self::Refused(code) => write!(f, "the proxy couldn't connect: {} (code {code:#04x})", reply_meaning(*code)),
            Self::Malformed(what) => write!(f, "the proxy sent an invalid reply: {what}"),
        }
    }
}

impl std::error::Error for SocksError {
    /// The I/O error, if that was the cause.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

/// What a SOCKS reply code means, including Tor's codes for onion services.
fn reply_meaning(code: u8) -> &'static str {
    match code {
        1 => "general failure",
        2 => "not allowed by the proxy's rules",
        3 => "network unreachable",
        4 => "host unreachable",
        5 => "connection refused",
        6 => "time to live expired",
        7 => "command not supported",
        8 => "address type not supported",
        0xf0 => "onion service descriptor not found",
        0xf1 => "onion service descriptor is invalid",
        0xf2 => "onion service introduction failed",
        0xf3 => "onion service rendezvous failed",
        0xf4 => "onion service needs client authorization",
        0xf5 => "onion service client authorization is wrong",
        0xf6 => "invalid onion address",
        0xf7 => "onion service introduction timed out",
        _ => "unknown error",
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    /// A fake proxy: replies with fixed bytes and records what it is sent.
    struct FakeProxy {
        /// What the proxy answers.
        replies: Cursor<Vec<u8>>,
        /// What it was sent.
        sent: Vec<u8>,
    }

    impl Read for FakeProxy {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.replies.read(buffer)
        }
    }

    impl Write for FakeProxy {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            self.sent.extend_from_slice(buffer);
            Ok(buffer.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Fixed credentials for the tests.
    fn credentials() -> Credentials {
        Credentials { username: "u".repeat(32), password: Secret::new("p".repeat(32)) }
    }

    /// The onion host of the tests.
    const ONION: &str = "mempoolhqx4isw62xs7abwphsq7ldayuidyx2v2oethdhhj6mlo2r6ad.onion";

    /// Runs the handshake against a proxy answering `replies`.
    fn handshake(replies: &[u8]) -> (Result<(), SocksError>, Vec<u8>) {
        let mut proxy = FakeProxy { replies: Cursor::new(replies.to_vec()), sent: Vec::new() };
        let result = connect(&mut proxy, ONION, 80, &credentials());
        (result, proxy.sent)
    }

    /// A successful handshake sends exactly the RFC bytes, with the host as a name.
    #[test]
    fn sends_the_name_and_credentials() {
        let replies = [&[5, 2][..], &[1, 0], &[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]].concat();
        let (result, sent) = handshake(&replies);
        result.unwrap();
        let mut expected = vec![5, 1, 2, 1, 32];
        expected.extend_from_slice("u".repeat(32).as_bytes());
        expected.push(32);
        expected.extend_from_slice("p".repeat(32).as_bytes());
        expected.extend_from_slice(&[5, 1, 0, 3, 62]);
        expected.extend_from_slice(ONION.as_bytes());
        expected.extend_from_slice(&[0, 80]);
        assert_eq!(sent, expected);
    }

    /// The bound address is consumed whatever its type, leaving the stream at the data.
    #[test]
    fn consumes_the_bound_address() {
        for bound in [&[1, 0, 0, 0, 0][..], &[4; 17], &[3, 3, b'a', b'b', b'c']] {
            let replies = [&[5, 2][..], &[1, 0], &[5, 0, 0], bound, &[0, 80], b"DATA"].concat();
            let mut proxy = FakeProxy { replies: Cursor::new(replies), sent: Vec::new() };
            connect(&mut proxy, ONION, 80, &credentials()).unwrap();
            let rest = crate::io::read_limited_to_string(&mut proxy.replies, 64).unwrap();
            assert_eq!(rest, "DATA");
        }
    }

    /// Refusals and protocol errors are reported, with Tor's codes explained.
    #[test]
    fn errors() {
        let refused = [&[5, 2][..], &[1, 0], &[5, 0xf0, 0, 1, 0, 0, 0, 0, 0, 0]].concat();
        let (result, _) = handshake(&refused);
        let error = result.unwrap_err();
        assert!(matches!(error, SocksError::Refused(0xf0)));
        assert!(error.to_string().contains("onion service descriptor not found"), "{error}");
        assert!(matches!(handshake(&[5, 0xff]).0, Err(SocksError::NoAcceptableMethod)));
        assert!(matches!(handshake(&[5, 2, 1, 1]).0, Err(SocksError::AuthenticationFailed)));
        assert!(matches!(handshake(&[4, 2]).0, Err(SocksError::Malformed(_))));
        assert!(matches!(handshake(&[5, 2, 1, 0, 5, 0, 0, 9]).0, Err(SocksError::Malformed(_))));
        assert!(matches!(handshake(&[5, 2, 1]).0, Err(SocksError::Io(_))));
    }

    /// Invalid hosts are refused before anything is sent.
    #[test]
    fn invalid_hosts() {
        for host in ["", "a b", "evil\r\nhost", &"a".repeat(256)] {
            let mut proxy = FakeProxy { replies: Cursor::new(Vec::new()), sent: Vec::new() };
            assert!(matches!(connect(&mut proxy, host, 80, &credentials()), Err(SocksError::InvalidHost)));
            assert!(proxy.sent.is_empty());
        }
    }

    /// Random credentials are 32 hex characters and differ each time.
    #[test]
    fn random_credentials() {
        let a = Credentials::random().unwrap();
        let b = Credentials::random().unwrap();
        assert_eq!(a.username.len(), 32);
        assert_ne!(a.username, b.username);
        assert_ne!(a.password, b.password);
    }
}
