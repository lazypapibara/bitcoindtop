//! Any bytes as the result of each typed call: read into its type or refused, never a crash.

#![no_main]

use bitcoindtop::rpc::types::*;
use libfuzzer_sys::fuzz_target;
use serde_json::Value;

/// Tries to read `value` as the response of `C`.
fn try_read<C: Call>(value: &Value) {
    let _ = serde_json::from_value::<C::Response>(value.clone());
}

fuzz_target!(|data: &[u8]| {
    let Ok(value) = serde_json::from_slice::<Value>(data) else { return };
    try_read::<GetBlockchainInfo>(&value);
    try_read::<GetNetworkInfo>(&value);
    try_read::<GetMempoolInfo>(&value);
    try_read::<GetMiningInfo>(&value);
    try_read::<GetPeerInfo>(&value);
    try_read::<GetAddrmanInfo>(&value);
    try_read::<ListBanned>(&value);
    try_read::<GetBestBlockHash>(&value);
    try_read::<GetBlockHash>(&value);
    try_read::<GetBlockTemplate>(&value);
    try_read::<GetMempoolFeeRateDiagram>(&value);
    try_read::<EstimateSmartFee>(&value);
    try_read::<GetBlock>(&value);
    try_read::<GetBlockStats>(&value);
    try_read::<GetIndexInfo>(&value);
    try_read::<GetChainTips>(&value);
    try_read::<GetRpcInfo>(&value);
    try_read::<GetPrivateBroadcastInfo>(&value);
    try_read::<Uptime>(&value);
});
