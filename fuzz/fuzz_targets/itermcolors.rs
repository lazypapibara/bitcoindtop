//! Any bytes as an `.itermcolors` theme file: a scheme or an error, never a crash.

#![no_main]

use bitcoindtop::ui::theme::itermcolors;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Err(error) = itermcolors::parse(data) {
        assert!(!error.to_string().contains('\x1b'));
    }
});
