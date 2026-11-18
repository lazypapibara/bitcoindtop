//! Any bytes as an HTTP response: the head and the body must be read or refused, never crash or
//! read past their limits.

#![no_main]

use std::io::{BufReader, Cursor};

use bitcoindtop::net::http;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut input = BufReader::new(Cursor::new(data));
    if let Ok(head) = http::read_head(&mut input) {
        if let Ok(body) = http::read_body(&head, &mut input, 64 * 1024) {
            assert!(body.len() <= 64 * 1024);
        }
    }
});
