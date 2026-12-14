//! A minimal HTTP/1.1 client over any stream.
//!
//! Enough for JSON-RPC to the node and for the price source: one request per connection
//! (`Connection: close`), a response head with every size bounded, and a body read with a byte cap,
//! whether it comes with `Content-Length`, chunked, or until the connection closes. There is no TLS:
//! RPC runs on loopback or the local network, and onion services are already encrypted by Tor.
//!
//! Parsing is strict where leniency would be a risk: a response with both `Content-Length` and
//! `Transfer-Encoding`, with conflicting lengths, with folded header lines or with control characters
//! is refused, rather than guessed at. Every limit is in [`crate::limits`].

// Code reading outside input: no unchecked arithmetic.
#![deny(clippy::arithmetic_side_effects)]

use std::fmt;
use std::io::{self, BufRead, Read, Write};

use zeroize::Zeroizing;

use crate::io::{ReadError, read_limited};
use crate::limits;

/// The `User-Agent` sent with every request: the program's name only, nothing that tells one
/// installation from another.
pub const USER_AGENT: &str = "bitcoindtop";

/// The request methods bitcoindtop uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// For the price.
    Get,
    /// For JSON-RPC.
    Post,
}

/// A request to send.
#[derive(Clone, Copy, Debug)]
pub struct Request<'a> {
    /// The method.
    pub method: Method,
    /// The `Host` header: the name or address the request is for.
    pub host: &'a str,
    /// The path, starting with `/`.
    pub path: &'a str,
    /// Extra headers, such as `Content-Type` or `Authorization`.
    pub headers: &'a [(&'a str, &'a str)],
    /// The body; empty for `GET`.
    pub body: &'a [u8],
}

/// The headers [`write_request`] writes itself, refused from the caller.
const RESERVED_HEADERS: [&str; 5] = ["Host", "User-Agent", "Connection", "Content-Length", "Transfer-Encoding"];

/// Writes `request` to `out` in one write, after checking that no part of it could break the
/// request's framing: no line breaks or control characters anywhere in the head.
///
/// The request is built in a buffer that is wiped afterwards, since it may hold the
/// `Authorization` header.
pub fn write_request(out: &mut impl Write, request: &Request<'_>) -> Result<(), HttpError> {
    check_value(request.host, "the host has control characters")?;
    if request.host.is_empty() {
        return Err(HttpError::InvalidRequest("the host is empty"));
    }
    if !request.path.starts_with('/') || !request.path.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(HttpError::InvalidRequest("the path must start with / and have no spaces or controls"));
    }
    for (name, value) in request.headers {
        if name.is_empty() || !name.bytes().all(is_token) {
            return Err(HttpError::InvalidRequest("a header name has invalid characters"));
        }
        // The client writes these itself; a second copy could make the request mean two things.
        if RESERVED_HEADERS.iter().any(|reserved| reserved.eq_ignore_ascii_case(name)) {
            return Err(HttpError::InvalidRequest("a header the client sets itself was given"));
        }
        check_value(value, "a header value has control characters")?;
    }
    let text = build_request(request).map_err(HttpError::Io)?;
    out.write_all(&text)?;
    out.flush()?;
    Ok(())
}

/// Whether `request` has a `Content-Length` line.
fn has_length(request: &Request<'_>) -> bool {
    request.method == Method::Post || !request.body.is_empty()
}

/// The method's name on the request line.
fn method_name(method: Method) -> &'static str {
    match method {
        Method::Get => "GET",
        Method::Post => "POST",
    }
}

/// The bytes [`build_request`] writes for `request`, counted saturating.
fn request_len(request: &Request<'_>) -> usize {
    /// The digits of `n` in decimal.
    fn digits(mut n: usize) -> usize {
        let mut count = 1_usize;
        while n >= 10 {
            n /= 10;
            count = count.saturating_add(1);
        }
        count
    }
    let fixed = [
        method_name(request.method).len(),
        " ".len(),
        request.path.len(),
        " HTTP/1.1\r\nHost: ".len(),
        request.host.len(),
        "\r\nUser-Agent: ".len(),
        USER_AGENT.len(),
        "\r\nConnection: close\r\n".len(),
        "\r\n".len(),
        request.body.len(),
    ];
    let headers = request.headers.iter().map(|(name, value)| name.len().saturating_add(value.len()).saturating_add(4));
    let length = has_length(request).then(|| "Content-Length: \r\n".len().saturating_add(digits(request.body.len())));
    fixed.into_iter().chain(headers).chain(length).fold(0, usize::saturating_add)
}

/// The whole request in a buffer that is wiped when dropped, allocated at its exact length first: a
/// buffer that grew would leave a copy of the `Authorization` header behind, unwiped.
fn build_request(request: &Request<'_>) -> io::Result<Zeroizing<Vec<u8>>> {
    let method = method_name(request.method);
    let mut text = Zeroizing::new(Vec::with_capacity(request_len(request)));
    let reserved = text.capacity();
    let head = (|| -> io::Result<()> {
        write!(
            text,
            "{method} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: {USER_AGENT}\r\nConnection: close\r\n",
            request.path, request.host
        )?;
        for (name, value) in request.headers {
            write!(text, "{name}: {value}\r\n")?;
        }
        if has_length(request) {
            write!(text, "Content-Length: {}\r\n", request.body.len())?;
        }
        text.write_all(b"\r\n")?;
        text.write_all(request.body)
    })();
    head?;
    debug_assert_eq!(text.capacity(), reserved, "the request buffer grew");
    Ok(text)
}

/// Checks that a value for the request head has no control characters other than tab; `problem`
/// says what is wrong if it has.
fn check_value(value: &str, problem: &'static str) -> Result<(), HttpError> {
    if value.chars().any(|c| c.is_control() && c != '\t') {
        return Err(HttpError::InvalidRequest(problem));
    }
    Ok(())
}

/// Whether `byte` may appear in a header name (an RFC 9110 token).
fn is_token(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}

/// The status and headers of a response.
#[derive(Debug, PartialEq, Eq)]
pub struct Head {
    /// The status code, such as 200.
    pub status: u16,
    /// The headers in order, names as sent.
    headers: Vec<(String, String)>,
}

impl Head {
    /// The first header called `name`, compared without case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.all(name).next()
    }

    /// Every header called `name`, compared without case.
    fn all<'a, 'n>(&'a self, name: &'n str) -> impl Iterator<Item = &'a str> + use<'a, 'n> {
        self.headers.iter().filter(move |(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// Reads the status line and headers of a response, within the limits of [`crate::limits`].
pub fn read_head(input: &mut impl BufRead) -> Result<Head, HttpError> {
    let line = read_line(input, limits::HTTP_STATUS_LINE_BYTES, "the status line")?;
    let status = parse_status_line(&line)?;
    let mut budget = limits::HTTP_HEADER_BYTES;
    let mut headers = Vec::new();
    loop {
        let line = read_line(input, budget, "the headers")?;
        budget = budget.saturating_sub(u64::try_from(line.len()).unwrap_or(u64::MAX).saturating_add(2));
        if line.is_empty() {
            break;
        }
        if headers.len() >= limits::HTTP_HEADER_COUNT {
            return Err(HttpError::TooLarge { what: "the number of headers", limit: limits::HTTP_HEADER_COUNT as u64 });
        }
        headers.push(parse_header(&line)?);
    }
    if (100..200).contains(&status) {
        return Err(HttpError::Malformed("an informational response, which bitcoindtop never asks for"));
    }
    Ok(Head { status, headers })
}

/// Reads one line ending in LF (or CRLF), at most `limit` bytes before the ending, and returns it
/// without the ending. Fails on a longer line, an end of input before the ending, or a CR or NUL
/// inside the line.
fn read_line(input: &mut impl BufRead, limit: u64, what: &'static str) -> Result<Vec<u8>, HttpError> {
    let mut line = Vec::new();
    loop {
        let available = input.fill_buf()?;
        if available.is_empty() {
            return Err(HttpError::Io(io::Error::new(io::ErrorKind::UnexpectedEof, "the response ended early")));
        }
        let (part, found) = match available.iter().position(|&b| b == b'\n') {
            Some(end) => (available.get(..end).unwrap_or_default(), true),
            None => (available, false),
        };
        if u64::try_from(line.len().saturating_add(part.len())).unwrap_or(u64::MAX) > limit.saturating_add(1) {
            return Err(HttpError::TooLarge { what, limit });
        }
        line.extend_from_slice(part);
        let used = part.len().saturating_add(usize::from(found));
        input.consume(used);
        if found {
            break;
        }
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    if u64::try_from(line.len()).unwrap_or(u64::MAX) > limit {
        return Err(HttpError::TooLarge { what, limit });
    }
    if line.iter().any(|&b| b == b'\r' || b == 0) {
        return Err(HttpError::Malformed("a stray carriage return or NUL in a line"));
    }
    Ok(line)
}

/// The status code of `HTTP/1.1 200 OK` (or `HTTP/1.0`).
fn parse_status_line(line: &[u8]) -> Result<u16, HttpError> {
    let rest = line
        .strip_prefix(b"HTTP/1.1 ")
        .or_else(|| line.strip_prefix(b"HTTP/1.0 "))
        .ok_or(HttpError::Malformed("the status line isn't HTTP/1.x"))?;
    let (code, reason) = rest.split_at_checked(3).ok_or(HttpError::Malformed("the status code is missing"))?;
    if !code.iter().all(u8::is_ascii_digit) || !(reason.is_empty() || reason.starts_with(b" ")) {
        return Err(HttpError::Malformed("the status code isn't three digits"));
    }
    let code = code.iter().fold(0_u16, |n, d| n.saturating_mul(10).saturating_add(u16::from(d.saturating_sub(b'0'))));
    if !(100..=599).contains(&code) {
        return Err(HttpError::Malformed("the status code is out of range"));
    }
    Ok(code)
}

/// A header line as `(name, value)`, the value without surrounding spaces.
fn parse_header(line: &[u8]) -> Result<(String, String), HttpError> {
    if line.first().is_some_and(|&b| b == b' ' || b == b'\t') {
        return Err(HttpError::Malformed("a folded header line"));
    }
    let colon = line.iter().position(|&b| b == b':').ok_or(HttpError::Malformed("a header line without a colon"))?;
    let (name, value) = line.split_at(colon);
    let value = value.get(1..).unwrap_or_default();
    if name.is_empty() || !name.iter().copied().all(is_token) {
        return Err(HttpError::Malformed("a header name with invalid characters"));
    }
    if value.iter().any(|&b| b < 0x20 && b != b'\t' || b == 0x7f) {
        return Err(HttpError::Malformed("a header value with control characters"));
    }
    let value = value.trim_ascii();
    Ok((String::from_utf8_lossy(name).into_owned(), String::from_utf8_lossy(value).into_owned()))
}

/// Reads the body that follows `head` from `input`, refusing more than `limit` bytes.
pub fn read_body(head: &Head, input: impl BufRead, limit: u64) -> Result<Vec<u8>, HttpError> {
    let reader = body_reader(head, input, limit)?;
    read_body_from(reader, limit)
}

/// Reads a body from a [`body_reader`] whole, refusing more than `limit` bytes.
pub fn read_body_from(reader: impl Read, limit: u64) -> Result<Vec<u8>, HttpError> {
    read_limited(reader, limit).map_err(|error| match error {
        ReadError::TooLarge { limit } => HttpError::TooLarge { what: "the body", limit },
        ReadError::Io(error) => HttpError::from(error),
        ReadError::NotAFile | ReadError::NotUtf8 => HttpError::Malformed("the body"),
    })
}

/// A reader of the body that follows `head`, which stops at its end and fails past `limit` bytes.
pub fn body_reader<R: BufRead>(head: &Head, input: R, limit: u64) -> Result<BodyReader<R>, HttpError> {
    let encoding = head.header("transfer-encoding");
    let lengths: Vec<&str> = head.all("content-length").collect();
    let mode = if head.status == 204 || head.status == 304 {
        Mode::Length { remaining: 0 }
    } else if let Some(encoding) = encoding {
        if !lengths.is_empty() {
            return Err(HttpError::Malformed("both Content-Length and Transfer-Encoding"));
        }
        if !encoding.eq_ignore_ascii_case("chunked") || head.all("transfer-encoding").count() > 1 {
            return Err(HttpError::Unsupported("a transfer encoding other than chunked"));
        }
        Mode::Chunked(Chunk::Size)
    } else if let Some(first) = lengths.first() {
        if lengths.iter().any(|length| length != first) {
            return Err(HttpError::Malformed("conflicting Content-Length headers"));
        }
        if first.is_empty() || first.len() > 19 || !first.bytes().all(|b| b.is_ascii_digit()) {
            return Err(HttpError::Malformed("an invalid Content-Length"));
        }
        let length: u64 = first.parse().map_err(|_| HttpError::Malformed("an invalid Content-Length"))?;
        if length > limit {
            return Err(HttpError::TooLarge { what: "the body", limit });
        }
        Mode::Length { remaining: length }
    } else {
        Mode::UntilClose
    };
    Ok(BodyReader { input, mode, limit, read: 0 })
}

/// How the body's end is found.
enum Mode {
    /// After this many more bytes.
    Length {
        /// Bytes still to read.
        remaining: u64,
    },
    /// In chunks, at the given step.
    Chunked(Chunk),
    /// When the connection closes.
    UntilClose,
    /// It has been read.
    Done,
}

/// Where a chunked body is.
enum Chunk {
    /// Before a chunk-size line.
    Size,
    /// Inside a chunk's data.
    Data {
        /// Bytes left in this chunk.
        remaining: u64,
    },
    /// After a chunk's data, before its CRLF.
    DataEnd,
}

/// Reads a response body; see [`body_reader`].
pub struct BodyReader<R> {
    /// The connection, positioned after the head.
    input: R,
    /// How the body ends.
    mode: Mode,
    /// The most bytes accepted.
    limit: u64,
    /// The bytes read so far.
    read: u64,
}

impl<R: BufRead> BodyReader<R> {
    /// Counts `n` bytes read, failing past the limit.
    fn count(&mut self, n: usize) -> io::Result<usize> {
        self.read = self.read.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
        if self.read > self.limit {
            return Err(io_error(HttpError::TooLarge { what: "the body", limit: self.limit }));
        }
        Ok(n)
    }

    /// Reads at most `wanted` bytes of data into `buffer`, failing if the input ends first.
    fn read_data(&mut self, buffer: &mut [u8], wanted: u64) -> io::Result<usize> {
        let room = buffer.len().min(usize::try_from(wanted).unwrap_or(usize::MAX));
        let n = self.input.read(buffer.get_mut(..room).unwrap_or_default())?;
        if n == 0 && room > 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the body ended early"));
        }
        Ok(n)
    }

    /// Reads the next chunk-size line; a size of zero ends the body after its trailers.
    fn next_chunk(&mut self) -> io::Result<()> {
        let line =
            read_line(&mut self.input, limits::HTTP_CHUNK_SIZE_LINE_BYTES, "a chunk-size line").map_err(io_error)?;
        let size = line.split(|&b| b == b';').next().unwrap_or_default().trim_ascii();
        if size.is_empty() || size.len() > 16 || !size.iter().all(u8::is_ascii_hexdigit) {
            return Err(io_error(HttpError::Malformed("an invalid chunk size")));
        }
        let size = u64::from_str_radix(&String::from_utf8_lossy(size), 16)
            .map_err(|_| io_error(HttpError::Malformed("an invalid chunk size")))?;
        if size == 0 {
            self.skip_trailers()?;
            self.mode = Mode::Done;
        } else {
            if self.read.saturating_add(size) > self.limit {
                return Err(io_error(HttpError::TooLarge { what: "the body", limit: self.limit }));
            }
            self.mode = Mode::Chunked(Chunk::Data { remaining: size });
        }
        Ok(())
    }

    /// Reads and drops the trailer lines after the last chunk, within the header limits.
    fn skip_trailers(&mut self) -> io::Result<()> {
        let mut budget = limits::HTTP_HEADER_BYTES;
        for _ in 0..=limits::HTTP_HEADER_COUNT {
            let line = read_line(&mut self.input, budget, "the trailers").map_err(io_error)?;
            if line.is_empty() {
                return Ok(());
            }
            budget = budget.saturating_sub(u64::try_from(line.len()).unwrap_or(u64::MAX).saturating_add(2));
        }
        Err(io_error(HttpError::TooLarge { what: "the number of trailers", limit: limits::HTTP_HEADER_COUNT as u64 }))
    }
}

impl<R: BufRead> Read for BodyReader<R> {
    /// Reads the next part of the body; 0 at its end.
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        loop {
            match self.mode {
                Mode::Done | Mode::Length { remaining: 0 } => return Ok(0),
                Mode::Length { remaining } => {
                    let n = self.read_data(buffer, remaining)?;
                    self.mode = Mode::Length { remaining: remaining.saturating_sub(n as u64) };
                    return self.count(n);
                }
                Mode::UntilClose => {
                    let n = self.input.read(buffer)?;
                    return self.count(n);
                }
                Mode::Chunked(Chunk::Size) => self.next_chunk()?,
                Mode::Chunked(Chunk::Data { remaining }) => {
                    let n = self.read_data(buffer, remaining)?;
                    let remaining = remaining.saturating_sub(n as u64);
                    self.mode = Mode::Chunked(if remaining == 0 { Chunk::DataEnd } else { Chunk::Data { remaining } });
                    return self.count(n);
                }
                Mode::Chunked(Chunk::DataEnd) => {
                    let line = read_line(&mut self.input, 0, "the end of a chunk").map_err(io_error)?;
                    debug_assert!(line.is_empty());
                    self.mode = Mode::Chunked(Chunk::Size);
                }
            }
        }
    }
}

/// Wraps an [`HttpError`] in an `io::Error`, for the `Read` implementation.
fn io_error(error: HttpError) -> io::Error {
    match error {
        HttpError::Io(error) => error,
        other => io::Error::other(other),
    }
}

/// Why a request couldn't be sent or a response couldn't be read.
#[derive(Debug)]
pub enum HttpError {
    /// Reading or writing the connection failed, or it ended early.
    Io(io::Error),
    /// A part of the response was over its limit.
    TooLarge {
        /// Which part.
        what: &'static str,
        /// The limit.
        limit: u64,
    },
    /// The response breaks HTTP/1.1 in a way bitcoindtop refuses.
    Malformed(&'static str),
    /// The response uses something bitcoindtop doesn't support.
    Unsupported(&'static str),
    /// The request would have been unsafe to send.
    InvalidRequest(&'static str),
    /// The server answered with a status other than the one expected.
    Status(u16),
}

impl From<io::Error> for HttpError {
    /// Unwraps an `HttpError` carried inside an `io::Error` by [`BodyReader`]; wraps anything else.
    fn from(error: io::Error) -> Self {
        if error.get_ref().is_some_and(|inner| inner.is::<Self>()) {
            if let Some(inner) = error.into_inner() {
                if let Ok(http) = inner.downcast::<Self>() {
                    return *http;
                }
                return Self::Malformed("an unexpected error");
            }
            return Self::Malformed("an unexpected error");
        }
        Self::Io(error)
    }
}

impl fmt::Display for HttpError {
    /// One line naming the problem.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::TooLarge { what, limit } => write!(f, "{what} of the response is over the limit of {limit}"),
            Self::Malformed(what) => write!(f, "invalid response: {what}"),
            Self::Unsupported(what) => write!(f, "unsupported response: {what}"),
            Self::InvalidRequest(what) => write!(f, "refused to send the request: {what}"),
            Self::Status(status) => write!(f, "the server answered with status {status}"),
        }
    }
}

impl std::error::Error for HttpError {
    /// The I/O error, if that was the cause.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufReader, Cursor};

    use super::*;

    /// Reads a whole response from `text` with a body limit of `limit`.
    fn response(text: &[u8], limit: u64) -> Result<(Head, Vec<u8>), HttpError> {
        let mut input = BufReader::new(Cursor::new(text.to_vec()));
        let head = read_head(&mut input)?;
        let body = read_body(&head, &mut input, limit)?;
        Ok((head, body))
    }

    /// The request head is exact, with the generic User-Agent and the length of a POST body.
    #[test]
    fn request_format() {
        let mut out = Vec::new();
        let request = Request {
            method: Method::Post,
            host: "127.0.0.1:8332",
            path: "/",
            headers: &[("Content-Type", "application/json")],
            body: b"{}",
        };
        write_request(&mut out, &request).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "POST / HTTP/1.1\r\nHost: 127.0.0.1:8332\r\nUser-Agent: bitcoindtop\r\nConnection: close\r\n\
             Content-Type: application/json\r\nContent-Length: 2\r\n\r\n{}"
        );
    }

    /// The request buffer is allocated at the request's exact length, so it never grows and leaves
    /// no unwiped copy of the credentials: with a cookie's header, a long one, and bodies whose
    /// length has one, two or several digits.
    #[test]
    fn request_buffer_never_grows() {
        let cookie = format!("Basic {}", "A".repeat(100));
        let long = format!("Basic {}", "B".repeat(512));
        for header in [cookie.as_str(), long.as_str()] {
            for body in [&b""[..], b"{}", &[b'x'; 65], &[b'y'; 12_345]] {
                for method in [Method::Get, Method::Post] {
                    let request = Request {
                        method,
                        host: "127.0.0.1:8332",
                        path: "/",
                        headers: &[("Content-Type", "application/json"), ("Authorization", header)],
                        body,
                    };
                    let text = build_request(&request).unwrap();
                    assert_eq!(text.len(), request_len(&request), "{method:?} {}", body.len());
                    assert_eq!(text.capacity(), text.len(), "{method:?} {}", body.len());
                }
            }
        }
    }

    /// Nothing in a request can add a line to it.
    #[test]
    fn request_injection_is_refused() {
        let base = Request { method: Method::Get, host: "h", path: "/", headers: &[], body: b"" };
        let mut out = Vec::new();
        for request in [
            Request { host: "h\r\nX: y", ..base },
            Request { path: "/a b", ..base },
            Request { path: "a", ..base },
            Request { headers: &[("X", "a\nb")], ..base },
            Request { headers: &[("X Y", "a")], ..base },
            Request { host: "", ..base },
            Request { headers: &[("content-length", "0")], ..base },
            Request { headers: &[("Host", "elsewhere")], ..base },
            Request { headers: &[("Transfer-Encoding", "chunked")], ..base },
        ] {
            assert!(matches!(write_request(&mut out, &request), Err(HttpError::InvalidRequest(_))), "{request:?}");
        }
        assert!(out.is_empty());
    }

    /// A body with Content-Length, chunked, or until the connection closes.
    #[test]
    fn bodies() {
        let (head, body) = response(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhelloEXTRA", 100).unwrap();
        assert_eq!((head.status, body.as_slice()), (200, &b"hello"[..]));
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;ext=1\r\nhello\r\n6\r\n world\r\n0\r\nX-T: 1\r\n\r\n";
        assert_eq!(response(chunked, 100).unwrap().1, b"hello world");
        let close = b"HTTP/1.0 200 OK\nServer: x\n\nuntil close";
        assert_eq!(response(close, 100).unwrap().1, b"until close");
        let empty = b"HTTP/1.1 204 No Content\r\n\r\n";
        assert_eq!(response(empty, 100).unwrap().1, b"");
        assert_eq!(response(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n", 1).unwrap().0.status, 404);
    }

    /// Bodies over the limit fail, however they are framed.
    #[test]
    fn body_limits() {
        let too_long =
            |r: Result<(Head, Vec<u8>), HttpError>| matches!(r, Err(HttpError::TooLarge { what: "the body", .. }));
        assert!(too_long(response(b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\nhello world", 10)));
        assert!(too_long(response(b"HTTP/1.1 200 OK\r\n\r\nhello world", 10)));
        assert!(too_long(response(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n6\r\nhello \r\n5\r\nworld\r\n0\r\n\r\n",
            10
        )));
        assert!(too_long(response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffff\r\n", 10)));
    }

    /// Head limits: a long status line, too many headers, too many header bytes.
    #[test]
    fn head_limits() {
        let long_status = format!("HTTP/1.1 200 {}\r\n\r\n", "x".repeat(2000));
        assert!(matches!(
            response(long_status.as_bytes(), 10),
            Err(HttpError::TooLarge { what: "the status line", .. })
        ));
        let many = format!("HTTP/1.1 200 OK\r\n{}\r\n", "X: 1\r\n".repeat(65));
        assert!(matches!(
            response(many.as_bytes(), 10),
            Err(HttpError::TooLarge { what: "the number of headers", .. })
        ));
        let big = format!("HTTP/1.1 200 OK\r\nX: {}\r\n\r\n", "a".repeat(17 * 1024));
        assert!(matches!(response(big.as_bytes(), 10), Err(HttpError::TooLarge { what: "the headers", .. })));
    }

    /// Ambiguous or broken responses are refused, not guessed at.
    #[test]
    fn strict_parsing() {
        for bad in [
            &b"HTTP/2 200 OK\r\n\r\n"[..],
            b"HTTP/1.1 20 OK\r\n\r\n",
            b"HTTP/1.1 200OK\r\n\r\n",
            b"HTTP/1.1 100 Continue\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab",
            b"HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nX: a\r\n folded\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nX: a\x1bb\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nBad Name: a\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nX: a\rb\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhelloXX0\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nz\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nshort",
            b"HTTP/1.1 200 OK\r\n",
        ] {
            assert!(response(bad, 100).is_err(), "accepted: {}", String::from_utf8_lossy(bad));
        }
    }

    /// Header lookup ignores case and trims spaces.
    #[test]
    fn header_lookup() {
        let (head, _) =
            response(b"HTTP/1.1 200 OK\r\ncontent-TYPE:  application/json \r\nContent-Length: 0\r\n\r\n", 1).unwrap();
        assert_eq!(head.header("Content-Type"), Some("application/json"));
        assert_eq!(head.header("X-Missing"), None);
    }
}
