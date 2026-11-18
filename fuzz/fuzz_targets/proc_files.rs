//! Any bytes as `/proc/stat`, `/proc/meminfo`, `/proc/loadavg`, `/proc/uptime`, a block device's
//! `stat`, `/proc/self/mountinfo`, a process's `stat` or `cmdline`, or a `/sys` number: read or
//! refused, never a crash, within their bounds.

#![no_main]

use bitcoindtop::system;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Some(program) = system::parse_cmdline(data) {
        assert!(program.len() <= bitcoindtop::limits::COMMAND_BYTES && !program.contains(char::is_whitespace));
    }
    let Ok(text) = std::str::from_utf8(data) else { return };
    if let Some(stat) = system::parse_stat(text) {
        assert!(stat.cores.len() <= system::MAX_CORES);
        if let Some(usage) = stat.total.usage_since(system::Ticks::default()) {
            assert!((0.0..=1.0).contains(&usage));
        }
    }
    if let Some(memory) = system::parse_meminfo(text) {
        let _ = memory.total.saturating_sub(memory.available);
    }
    if let Some(load) = system::parse_loadavg(text) {
        assert!(load.iter().all(|v| v.is_finite() && *v >= 0.0));
    }
    let _ = system::parse_uptime(text);
    let _ = system::parse_block_stat(text);
    let _ = system::parse_number(text);
    assert!(system::parse_mountinfo(text).len() <= bitcoindtop::limits::MOUNTS_SHOWN);
    let _ = system::parse_process_stat(text);
});
