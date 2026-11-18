//! Any bytes as a JSON-RPC response, single or batch: parsed or refused, never a crash, and a
//! batch always gives one result per call.

#![no_main]

use bitcoindtop::rpc;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = rpc::parse_reply(data, 1);
    if let Ok(results) = rpc::parse_batch(data, &[1, 2, 3]) {
        assert_eq!(results.len(), 3);
    }
});
