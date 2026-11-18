//! Any bytes as the node's cookie file: accepted only as `user:password` in printable ASCII.

#![no_main]

use bitcoindtop::node::cookie;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(secret) = cookie::parse(data) {
        let text = secret.expose();
        assert!(text.contains(':') && text.bytes().all(|b| b.is_ascii_graphic()));
    }
});
