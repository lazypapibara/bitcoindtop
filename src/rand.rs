//! Random bytes from the operating system.
//!
//! Read from `/dev/urandom`, which never blocks once the system has booted and needs no dependency.
//! Used for the SOCKS credentials that give bitcoindtop its own Tor circuit, and for the random
//! spread of the price refresh. Nothing here is for keys: none are made.

use std::fs::File;
use std::io::{self, Read};

use zeroize::Zeroizing;

/// The kernel's random source.
const SOURCE: &str = "/dev/urandom";

/// Fills `buffer` with random bytes.
pub fn fill(buffer: &mut [u8]) -> io::Result<()> {
    File::open(SOURCE)?.read_exact(buffer)
}

/// A random `u64`.
pub fn u64() -> io::Result<u64> {
    let mut bytes = [0; 8];
    fill(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}

/// `bytes` random bytes as lowercase hexadecimal, twice as many characters. The result may become a
/// password, so the random bytes are wiped once used, and the text is built at its final size: a
/// string that grew would leave unwiped copies of its first characters.
pub fn hex(bytes: usize) -> io::Result<String> {
    /// The hexadecimal digits.
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut buffer = Zeroizing::new(vec![0; bytes]);
    fill(&mut buffer)?;
    let mut text = String::with_capacity(bytes.saturating_mul(2));
    for byte in buffer.iter() {
        for nibble in [byte >> 4, byte & 0x0f] {
            text.extend(DIGITS.get(usize::from(nibble)).map(|&digit| char::from(digit)));
        }
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two draws differ, and the hex form has the right length and alphabet.
    #[test]
    fn random_and_hex() {
        assert_ne!(u64().unwrap(), u64().unwrap());
        let text = hex(16).unwrap();
        assert_eq!(text.len(), 32);
        assert!(text.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_ne!(text, hex(16).unwrap());
        assert_eq!(text.capacity(), text.len());
        assert_eq!(hex(0).unwrap(), "");
    }
}
