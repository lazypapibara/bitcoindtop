//! Any text as `bitcoin.conf`, for every network: read or refused, never a crash.

#![no_main]

use bitcoindtop::node::{Network, conf};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| {
    for network in Network::ALL {
        let _ = conf::parse(text, network);
    }
});
