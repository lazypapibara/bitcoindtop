//! Any bytes as `config.toml`: read or refused with the line at fault, never a crash; what is
//! read becomes options the command line accepts, or an error.

#![no_main]

use std::ffi::OsString;

use bitcoindtop::config;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else { return };
    match config::parse(text) {
        Ok(entries) => {
            let lines = text.split('\n').count();
            assert!(entries.iter().all(|entry| (1..=lines).contains(&entry.line)));
            let no_env = |_: &str| None::<OsString>;
            if let Ok(args) = config::options(&entries, &no_env) {
                assert!(bitcoindtop::cli::parse(args).is_ok());
            }
        }
        Err(error) => assert!(error.line >= 1),
    }
});
