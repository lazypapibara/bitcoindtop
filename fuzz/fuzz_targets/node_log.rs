//! Any text as lines of the node's log: each line splits, is classified and masked
//! without a crash; an event's text stays within its limit, masking twice changes nothing more
//! than masking once, and masking a line's start keeps the start of the full mask.

#![no_main]

use bitcoindtop::limits::{EVENT_TEXT_BYTES, MASKED_BYTES};
use bitcoindtop::nodelog;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| {
    for line in text.lines() {
        let parsed = nodelog::parse(line);
        assert!(parsed.message.len() <= line.len());
        if let Some((_, event)) = nodelog::classify(&parsed) {
            assert!(nodelog::event_text(&event, true).len() <= EVENT_TEXT_BYTES);
            assert!(nodelog::event_text(&event, false).len() <= EVENT_TEXT_BYTES);
        }
        let masked = nodelog::mask(line);
        assert_eq!(nodelog::mask(&masked), masked);
        let start = nodelog::mask_bounded(line, MASKED_BYTES);
        match start.strip_suffix('…').filter(|_| line.len() > MASKED_BYTES) {
            Some(kept) => assert!(masked.starts_with(kept), "{line}"),
            None => assert_eq!(start, masked),
        }
    }
});
