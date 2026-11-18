//! Any bytes as a Tor proxy's replies: the handshake must succeed or fail cleanly.

#![no_main]

use std::io::{self, Cursor, Read, Write};

use bitcoindtop::net::socks::{self, Credentials};
use bitcoindtop::secret::Secret;
use libfuzzer_sys::fuzz_target;

/// A proxy that answers with the fuzzer's bytes and ignores what it is sent.
struct Proxy<'a>(Cursor<&'a [u8]>);

impl Read for Proxy<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.read(buffer)
    }
}

impl Write for Proxy<'_> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        Ok(buffer.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fuzz_target!(|data: &[u8]| {
    let credentials = Credentials { username: "u".repeat(32), password: Secret::new("p".repeat(32)) };
    let mut proxy = Proxy(Cursor::new(data));
    let _ = socks::connect(&mut proxy, "example.onion", 80, &credentials);
});
