//! Any bytes as the terminal's replies to the palette query: parsed or skipped, never a crash.

#![no_main]

use bitcoindtop::ui::term::palette;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let parsed = palette::parse(data);
    assert!(parsed.reported() <= 18);
    let _ = palette::has_da1_reply(data);
});
