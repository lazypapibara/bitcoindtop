//! Any text as a coinbase script in hexadecimal: the pool name comes out as short printable ASCII,
//! never a crash.

#![no_main]

use bitcoindtop::model::miner;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| {
    let name = miner::miner(text);
    assert!(name.chars().count() <= miner::MAX_TAG_CHARS);
    assert!(name.chars().all(|c| (' '..='~').contains(&c)));
});
