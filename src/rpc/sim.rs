//! The simulated node: realistic, evolving answers with no node and no network, for `--demo`,
//! the tests and the screens' snapshots.
//!
//! Every answer is built as the JSON a Core 31 node would send and then read through the same types as
//! a real answer, so the simulation can't drift from the real shapes. Everything follows from the
//! time since the simulation started and a fixed seed: blocks arrive every 5–15 minutes, the mempool
//! swells and drains between blocks, traffic grows steadily, and each block is credited to a known
//! pool. Addresses are documentation addresses and onion names are made up.
//!
//! A method it doesn't simulate is answered with an error, as Bitcoin Core answers an unknown one.

use std::sync::Arc;

use serde_json::{Value, json};

use super::types::Call;
use super::{Rpc, RpcError};

/// The height of the simulation's first block.
const START_HEIGHT: u64 = 900_000;
/// Seconds since 1970 of the simulation's first block, when no start time is given.
const DEFAULT_START: u64 = 1_780_000_000;
/// The difficulty, kept constant.
const DIFFICULTY: f64 = 1.35e14;
/// Pools whose tags the simulated coinbases carry, in turn.
const POOLS: [&str; 6] = ["Foundry USA Pool", "AntPool", "F2Pool", "ViaBTC", "MARA Made in USA", "OCEAN"];

/// A source of the current time, in seconds since 1970.
pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// A simulated node.
pub struct SimulatedNode {
    /// When the simulation's first block was found.
    start: u64,
    /// The current time.
    clock: Clock,
}

impl SimulatedNode {
    /// A node whose first block was found at `start`, reading the time from `clock`.
    pub fn new(start: u64, clock: Clock) -> Self {
        Self { start, clock }
    }

    /// A node that started at a fixed time and stays there; for tests.
    pub fn at(seconds_after_start: u64) -> Self {
        Self::new(DEFAULT_START, Arc::new(move || DEFAULT_START + seconds_after_start))
    }

    /// Seconds since the first block.
    fn elapsed(&self) -> u64 {
        (self.clock)().saturating_sub(self.start)
    }

    /// The height of the best block and its time.
    fn tip(&self) -> (u64, u64) {
        let elapsed = self.elapsed();
        let (mut height, mut time) = (START_HEIGHT, 0_u64);
        // Bounded: one step per simulated block, and blocks are at least five minutes apart.
        while let Some(next) = time.checked_add(block_interval(height + 1)).filter(|&t| t <= elapsed) {
            height += 1;
            time = next;
        }
        (height, self.start + time)
    }

    /// The answer to `method` with `params`, as JSON.
    pub(crate) fn answer(&self, method: &str, params: &Value) -> Result<Value, RpcError> {
        let (height, tip_time) = self.tip();
        let now = (self.clock)();
        let since_block = now.saturating_sub(tip_time);
        let mempool = mempool(height, since_block);
        let peers = peers(now, self.elapsed(), height, tip_time);
        let inbound = peers.iter().filter(|p| p["inbound"] == json!(true)).count();
        Ok(match method {
            "getblockchaininfo" => json!({
                "chain": "main", "blocks": height, "headers": height, "bestblockhash": block_hash(height),
                "difficulty": DIFFICULTY, "time": tip_time, "mediantime": tip_time - 3000,
                "verificationprogress": 1.0, "initialblockdownload": false,
                "size_on_disk": 800_000_000_000_u64 + (height - START_HEIGHT) * 1_600_000, "pruned": false, "warnings": []
            }),
            "getnetworkinfo" => json!({
                "version": 310000, "subversion": "/Satoshi:31.0.0/", "protocolversion": 70016,
                "connections": peers.len(), "connections_in": inbound, "connections_out": peers.len() - inbound,
                "networkactive": true,
                "networks": [
                    {"name": "ipv4", "limited": false, "reachable": true, "proxy": "", "proxy_randomize_credentials": false},
                    {"name": "ipv6", "limited": true, "reachable": false, "proxy": "", "proxy_randomize_credentials": false},
                    {"name": "onion", "limited": false, "reachable": true, "proxy": "127.0.0.1:9050", "proxy_randomize_credentials": true},
                    {"name": "i2p", "limited": true, "reachable": false, "proxy": "", "proxy_randomize_credentials": false},
                    {"name": "cjdns", "limited": true, "reachable": false, "proxy": "", "proxy_randomize_credentials": false}
                ],
                "localaddresses": [{"address": format!("{}.onion", "demo".repeat(14)), "port": 8333, "score": 1}],
                "relayfee": 1e-6, "incrementalfee": 1e-6, "warnings": []
            }),
            "getmempoolinfo" => json!({
                "loaded": true, "size": mempool.count, "bytes": mempool.vbytes, "usage": mempool.vbytes * 5,
                "total_fee": mempool.fees_btc, "maxmempool": 300_000_000, "mempoolminfee": 1e-6,
                "minrelaytxfee": 1e-6, "incrementalrelayfee": 1e-6, "unbroadcastcount": 0,
                "maxdatacarriersize": 100_000, "permitbaremultisig": true
            }),
            "getmininginfo" => json!({
                "blocks": height, "difficulty": DIFFICULTY, "networkhashps": DIFFICULTY * 2f64.powi(32) / 600.0,
                "pooledtx": mempool.count, "blockmintxfee": 1e-8, "warnings": [],
                "next": {"height": height + 1, "bits": "1701e5ac", "difficulty": DIFFICULTY,
                         "target": "00000000000000000001e5ac0000000000000000000000000000000000000000"}
            }),
            "getnettotals" => {
                let t = self.elapsed() + DAY;
                json!({
                    "totalbytesrecv": DOWNLOAD.bytes(t, |_| true),
                    "totalbytessent": UPLOAD.bytes(t, |_| true),
                    "timemillis": now * 1000
                })
            }
            "getpeerinfo" => Value::Array(peers),
            "getmempoolfeeratediagram" => {
                let (mut weight, mut fee) = (0_u64, 0.0_f64);
                let mut points = vec![json!({"weight": 0, "fee": 0.0})];
                // The whole mempool in chunks, best first, most of it at a few sat/vB.
                let chunk = (mempool.vbytes / mempool.sample).max(1);
                for i in 0..mempool.sample {
                    let rate = (40.0 / (1.0 + i as f64 / 3.0)).max(1.0) + (mix(height ^ i) % 100) as f64 / 1000.0;
                    let vsize = chunk;
                    weight += vsize * 4;
                    fee += rate * vsize as f64 / 1e8;
                    points.push(json!({"weight": weight, "fee": fee}));
                }
                Value::Array(points)
            }
            "estimatesmartfee" => {
                let target = params.get(0).and_then(Value::as_u64).unwrap_or(6).max(1);
                // Fuller mempools and nearer targets cost more; a week out, about the floor.
                let rate = 1.0 + mempool.pressure * 2.0 / (target as f64).sqrt();
                json!({"feerate": rate / 100_000.0, "blocks": target})
            }
            "getblocktemplate" => json!({
                "height": height + 1, "previousblockhash": block_hash(height), "curtime": now, "bits": "1701e5ac",
                "coinbasevalue": crate::model::chain::subsidy(height + 1) + 2_000_000, "weightlimit": 4_000_000,
                "transactions": template_transactions(height)
            }),
            "getbestblockhash" => json!(block_hash(height)),
            "getblockhash" => json!(block_hash(requested_height(params, height)?)),
            "getblockheader" => {
                let h = height_of_hash(params, height)?;
                json!({"hash": block_hash(h), "height": h, "time": self.block_time(h), "mediantime": self.block_time(h) - 3000,
                       "bits": "1701e5ac", "difficulty": DIFFICULTY, "nTx": block_txs(h),
                       "previousblockhash": block_hash(h.saturating_sub(1)), "confirmations": height - h + 1})
            }
            "getblock" => {
                let h = height_of_hash(params, height)?;
                json!({"hash": block_hash(h), "height": h, "time": self.block_time(h), "mediantime": self.block_time(h) - 3000,
                       "nTx": block_txs(h), "size": block_txs(h) * 520, "weight": block_txs(h) * 1320,
                       "tx": (0..4).map(|i| txid(h, i + 10_000)).collect::<Vec<_>>(),
                       "previousblockhash": block_hash(h.saturating_sub(1)),
                       "coinbase_tx": {"coinbase": coinbase_hex(h)}})
            }
            "getblockstats" => {
                let h = requested_height(params, height)?;
                let txs = block_txs(h);
                let fee = txs * 700;
                json!({"blockhash": block_hash(h), "height": h, "time": self.block_time(h), "mediantime": self.block_time(h) - 3000,
                       "txs": txs, "total_size": txs * 520, "total_weight": txs * 1320, "totalfee": fee,
                       "subsidy": crate::model::chain::subsidy(h), "feerate_percentiles": [2, 3, 5, 9, 20],
                       "minfeerate": 1, "maxfeerate": 400, "avgfeerate": 5, "swtxs": txs * 9 / 10,
                       "ins": txs * 2, "outs": txs * 3, "utxo_increase": i64::try_from(txs / 2).unwrap_or(0)})
            }
            "uptime" => json!(self.elapsed() + 86_400),
            "getchaintips" => {
                json!([{"height": height, "hash": block_hash(height), "branchlen": 0, "status": "active"}])
            }
            "getindexinfo" => json!({}),
            "getaddrmaninfo" => json!({
                "ipv4": {"new": 40000, "tried": 2000, "total": 42000}, "onion": {"new": 12000, "tried": 1500, "total": 13500},
                "all_networks": {"new": 52000, "tried": 3500, "total": 55500}
            }),
            "listbanned" => json!([{
                "address": "192.0.2.66/32", "ban_created": now - 3600, "banned_until": now + 23 * 3600,
                "ban_duration": 24 * 3600, "time_remaining": 23 * 3600
            }]),
            "getrpcinfo" => json!({"active_commands": [], "logpath": "/home/satoshi/.bitcoin/debug.log"}),
            "getprivatebroadcastinfo" => {
                return Err(RpcError::Node { code: -32601, message: "Private broadcast is not enabled.".to_owned() });
            }
            _ => return Err(RpcError::Node { code: -32601, message: format!("{method} isn't simulated yet") }),
        })
    }

    /// The time of the block at `height`.
    fn block_time(&self, height: u64) -> u64 {
        let mut time = self.start;
        for h in START_HEIGHT + 1..=height.min(START_HEIGHT + 100_000) {
            time += block_interval(h);
        }
        if height < START_HEIGHT { self.start.saturating_sub((START_HEIGHT - height) * 600) } else { time }
    }
}

impl Rpc for SimulatedNode {
    /// Answers `call` as a Core 31 node would, read through the call's response type.
    fn request<R: Call>(&self, call: &R) -> Result<R::Response, RpcError> {
        let value = self.answer(R::METHOD, &call.params())?;
        super::decode::<R>(value)
    }

    /// Answers each call in turn.
    fn request_batch<R: Call>(&self, calls: &[R]) -> Result<Vec<Result<R::Response, RpcError>>, RpcError> {
        Ok(calls.iter().map(|call| Rpc::request(self, call)).collect())
    }
}

/// A day, in seconds: the traffic counters start a day before the first block.
const DAY: u64 = 86_400;
/// How often the low rate may burst, seconds.
const JUMP_EVERY: u64 = 12;
/// How long each of a block's bands lasts, seconds.
const BAND_FOR: u64 = 6;
/// How many bands follow a block, half of them quiet.
const BANDS: u64 = 14;

/// Traffic in one direction, as a node's sees it: a low rate, a few kB/s, that jumps to a new value
/// every few seconds, and after each block a minute or so of bands at a much higher rate, as the
/// block comes in or goes out to peers.
#[derive(Clone, Copy, Debug)]
struct Flow {
    /// The low rate's mean, bytes a second: it jumps between none and twice this.
    low: u64,
    /// The rate in a block's bands, from and to, bytes a second.
    band: (u64, u64),
    /// Seeds the jumps and the bands, so that each flow has its own.
    seed: u64,
}

/// The node's download: a few kB/s, and bands of 60–70 kB/s after a block.
const DOWNLOAD: Flow = Flow { low: 3_000, band: (60_000, 70_000), seed: 0xd0 };
/// The node's upload: a few kB/s, and bands of 45–70 kB/s as a block goes out to peers.
const UPLOAD: Flow = Flow { low: 2_500, band: (45_000, 70_000), seed: 0x0b };

impl Flow {
    /// The bytes by `t` seconds after a day before the first block, with the bands of the blocks
    /// found by then for which `takes` holds; never less than at any earlier `t`.
    fn bytes(&self, t: u64, takes: impl Fn(u64) -> bool) -> u64 {
        let (blocks, since) = chain_at(t);
        let bands: u64 = (1..=blocks)
            .filter(|&block| takes(block))
            .map(|block| self.bands(block, if block == blocks { since } else { BANDS * BAND_FOR }))
            .sum();
        self.low_bytes(t) + bands
    }

    /// The low rate's bytes by `t`: the mean rate's, plus a part that, every [`JUMP_EVERY`]
    /// seconds, may burst in one second, as a batch of transactions does, then eases towards the next
    /// knot. It eases by less than the mean rate a second, so the rate never goes below 0.
    fn low_bytes(&self, t: u64) -> u64 {
        // Knots and bursts small enough that easing from the highest burst to the lowest knot over
        // the rest of a period takes less than the mean rate a second.
        let most = self.low * (JUMP_EVERY - 1) * 2 / 5;
        let seed = self.seed.rotate_left(32);
        let knot = |k: u64| mix(k ^ seed) % (most + 1);
        let burst = |k: u64| {
            let draw = mix(k ^ seed ^ 0xb0);
            if draw.is_multiple_of(3) { draw / 3 % (most + 1) } else { 0 }
        };
        let (k, into) = (t / JUMP_EVERY, t % JUMP_EVERY);
        let (start, next) = (knot(k), knot(k + 1));
        let peak = start + burst(k);
        let eased = (into.saturating_sub(1), JUMP_EVERY - 1);
        let moved = match into {
            0 => start,
            _ if peak >= next => peak - (peak - next) * eased.0 / eased.1,
            _ => peak + (next - peak) * eased.0 / eased.1,
        };
        self.low * t + moved
    }

    /// The bytes of block `block`'s bands in its first `upto` seconds: about half of them quiet, the
    /// others each at its own rate within [`Flow::band`].
    fn bands(&self, block: u64, upto: u64) -> u64 {
        let (from, to) = self.band;
        (0..BANDS)
            .map(|i| {
                let draw = mix(block ^ (i << 40) ^ self.seed);
                let rate = if draw.is_multiple_of(2) { 0 } else { from + draw / 2 % (to - from + 1) };
                rate * upto.saturating_sub(i * BAND_FOR).min(BAND_FOR)
            })
            .sum()
    }
}

/// The blocks found by `t` seconds after a day before the first block, and how long ago the latest
/// was; none before the first block.
fn chain_at(t: u64) -> (u64, u64) {
    let Some(elapsed) = t.checked_sub(DAY) else { return (0, 0) };
    let (mut blocks, mut time) = (0_u64, 0_u64);
    // Bounded like the tip: one step per simulated block, at least five minutes apart.
    while let Some(next) = time.checked_add(block_interval(START_HEIGHT + blocks + 1)).filter(|&n| n <= elapsed) {
        blocks += 1;
        time = next;
    }
    (blocks, elapsed - time)
}

/// A well-mixed 64-bit number from `seed` (splitmix64), for repeatable variety.
fn mix(seed: u64) -> u64 {
    let mut z = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Seconds between block `height - 1` and block `height`: 5 to 15 minutes.
fn block_interval(height: u64) -> u64 {
    300 + mix(height) % 601
}

/// Transactions in block `height`.
fn block_txs(height: u64) -> u64 {
    2_000 + mix(height ^ 0xb10c) % 2_500
}

/// A block's hash: leading zeros, then hex that depends on the height.
fn block_hash(height: u64) -> String {
    format!("0000000000000000000{:016x}{:016x}{:013x}", mix(height), mix(height + 1), mix(height + 2) >> 12)
}

/// A transaction id for entry `index` of the mempool after block `height`.
fn txid(height: u64, index: u64) -> String {
    let seed = height << 20 | index;
    format!("{:016x}{:016x}{:016x}{:016x}", mix(seed), mix(seed + 1), mix(seed + 2), mix(seed + 3))
}

/// The coinbase script of block `height`, carrying a pool's tag between binary bytes.
fn coinbase_hex(height: u64) -> String {
    let pool = POOLS.get(usize::try_from(height % POOLS.len() as u64).unwrap_or(0)).copied().unwrap_or("?");
    let mut bytes = vec![0x03, 0x00, 0x00, 0x00];
    bytes.extend_from_slice(format!("/{pool}/").as_bytes());
    bytes.extend_from_slice(&mix(height).to_le_bytes());
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The transactions of the next block: the best-paying ones until the block is nearly full.
fn template_transactions(height: u64) -> Vec<Value> {
    let mut transactions = Vec::new();
    let mut vbytes = 0;
    for i in 0..10_000 {
        let (rate, vsize) = tx_shape(height, i);
        if vbytes + vsize > 995_000 {
            break;
        }
        vbytes += vsize;
        let fee = crate::model::fees::btc_to_sats(rate * vsize as f64 / 1e8);
        transactions.push(json!({"txid": txid(height, i), "fee": fee, "weight": vsize * 4, "depends": []}));
    }
    transactions
}

/// The mempool at a moment: totals, and how many entries are listed.
struct Mempool {
    /// Transactions.
    count: u64,
    /// Their virtual size.
    vbytes: u64,
    /// Their fees, BTC.
    fees_btc: f64,
    /// How full it is relative to a block, which drives the fee estimates.
    pressure: f64,
    /// How many entries the listings show; a sample, the real mempool being far larger.
    sample: u64,
}

/// The mempool `since_block` seconds after block `height`: it drains with each block and fills again.
fn mempool(height: u64, since_block: u64) -> Mempool {
    let base = 15_000 + mix(height) % 20_000;
    let count = base + since_block * 8;
    let vbytes = count * 560;
    Mempool { count, vbytes, fees_btc: count as f64 * 0.000_004, pressure: vbytes as f64 / 1_000_000.0, sample: 200 }
}

/// Fee rate (sat/vB) and size of entry `index` after block `height`, best rates first.
fn tx_shape(height: u64, index: u64) -> (f64, u64) {
    let rate = (200.0 / (1.0 + index as f64 / 4.0)).max(1.0) + (mix(height ^ index) % 100) as f64 / 100.0;
    (rate, 140 + mix(index ^ 0x5ee) % 900)
}

/// How long a round of short-lived connections lasts, seconds.
const ROUND: u64 = 360;

/// The short-lived connections of each round: when each connects, seconds into the round, and how
/// long it stays. Their kinds are in [`passing_kind`].
const PASSING: [(u64, u64); 6] = [(0, 30), (60, 150), (120, 30), (180, 140), (240, 30), (300, 15)];

/// The peers at `now`, `elapsed` seconds into the simulation, with the tip at `height` found at
/// `tip_time`: ten outbound (ids 1–10), six inbound (11–16), and in every six-minute round three
/// feelers, an inbound peer, an outbound one and an address fetch that come and go, each with a new
/// id, higher than the ones before as a node's are.
fn peers(now: u64, elapsed: u64, height: u64, tip_time: u64) -> Vec<Value> {
    let tip = (height, tip_time);
    let mut peers: Vec<Value> = (1..=16).map(|id| peer(id, now, elapsed, tip)).collect();
    let (round, into) = (elapsed / ROUND, elapsed % ROUND);
    for (at, stays) in PASSING {
        if (at..at + stays).contains(&into) {
            peers.push(peer(passing_id(round * ROUND + at), now, elapsed, tip));
        }
    }
    peers
}

/// The id of the short-lived connection made `start` seconds into the simulation: one a 30 s slot.
fn passing_id(start: u64) -> u64 {
    100 + start / 30
}

/// The connection type of short-lived peer `id`, by when in its round it connected: a feeler, an
/// inbound peer, an address fetch, or an outbound peer that alternates between full and block relay.
fn passing_kind(id: u64) -> &'static str {
    let start = (id - 100) * 30;
    match start % ROUND {
        60 => "inbound",
        180 if (start / ROUND).is_multiple_of(2) => "outbound-full-relay",
        180 => "block-relay-only",
        300 => "addr-fetch",
        _ => "feeler",
    }
}

/// Peer `id`: outbound mostly IPv4 on documentation addresses with a few onion, inbound over onion,
/// IPv4 and IPv6, half on v2. Its counters grow at a rate that swings with time, about its own
/// average, so the traffic graphs move; they never go back. Two peers in three that relay
/// transactions send new ones all the time, the others none lately; one outbound peer in turn sent
/// the tip, found at `tip.1`, and peer 7 is two blocks behind it.
fn peer(id: u64, now: u64, elapsed: u64, tip: (u64, u64)) -> Value {
    let connection_type = match id {
        1..=8 => "outbound-full-relay",
        9..=10 => "block-relay-only",
        11..=16 => "inbound",
        _ => passing_kind(id),
    };
    let inbound = connection_type == "inbound";
    // A port of 50000 to 59999, the peer's id while it fits.
    let port = 50_000 + id % 10_000;
    // The last part of an address, 1 to 254, the peer's id while it fits.
    let host = (id + 253) % 254 + 1;
    let (network, addr) = match (inbound, id % 4) {
        // Inbound onion peers arrive through the local Tor proxy.
        (true, 0 | 1) => ("onion", format!("127.0.0.1:{port}")),
        (true, 2) => ("ipv6", format!("[2001:db8::{host}]:{port}")),
        (true, _) => ("ipv4", format!("203.0.113.{host}:{port}")),
        (false, 0) => {
            ("onion", format!("{}.onion:8333", format!("peer{id:02}").repeat(10).get(..56).unwrap_or_default()))
        }
        (false, _) => ("ipv4", format!("198.51.100.{host}:8333")),
    };
    let clients = ["/Satoshi:31.0.0/", "/Satoshi:30.2.0/", "/Satoshi:29.1.0/", "/Knots:20251010/"];
    // Connected 3600·id seconds before the simulation started; a short-lived peer in its slot.
    let age = if id > 16 { elapsed.saturating_sub((id - 100) * 30) } else { 3600 * id + elapsed };
    // A few hundred bytes a second that jump about; the peer that sends a block brings its bands in,
    // and one peer in five takes a share of its bands out. The counters start at the connection.
    let (recv_low, sent_low) =
        if inbound { (100 * (id % 5 + 1), 250 * (id % 3 + 1)) } else { (250 * (id % 5 + 1), 100 * (id % 3 + 1)) };
    let recv = Flow { low: recv_low, band: (55_000, 65_000), seed: id << 1 };
    let sent = Flow { low: sent_low, band: (8_000, 14_000), seed: id << 1 | 1 };
    let (t, connected) = (elapsed + DAY, (elapsed + DAY).saturating_sub(age));
    let sends_block = |block: u64| block % 10 + 1 == id;
    let shares_block = |block: u64| (block + id).is_multiple_of(5);
    let bytesrecv = recv.bytes(t, sends_block) - recv.bytes(connected, sends_block);
    let bytessent = sent.bytes(t, shares_block) - sent.bytes(connected, shares_block);
    let (height, tip_time) = tip;
    let last_transaction = match connection_type {
        "block-relay-only" => 0,
        _ if id.is_multiple_of(3) => now - 600 - now % 600,
        _ => now - id % 3,
    };
    let last_block = if id == height.saturating_sub(START_HEIGHT) % 10 + 1 {
        tip_time
    } else {
        tip_time.saturating_sub(600 + 60 * id)
    };
    let synced = if id == 7 { height.saturating_sub(2) } else { height };
    json!({
        "id": id, "addr": addr, "addrbind": format!("192.0.2.1:{}", if inbound { 8333 } else { port }), "network": network,
        "inbound": inbound, "connection_type": connection_type,
        "transport_protocol_type": if id.is_multiple_of(2) { "v2" } else { "v1" },
        "session_id": if id.is_multiple_of(2) { format!("{:02x}", id % 256).repeat(32) } else { String::new() },
        "subver": clients.get(usize::try_from(id % 4).unwrap_or(0)).copied().unwrap_or(""),
        "version": 70016, "services": "0000000000000c09", "servicesnames": ["NETWORK", "WITNESS", "NETWORK_LIMITED", "P2P_V2"],
        "relaytxes": connection_type != "block-relay-only", "lastsend": now - 1, "lastrecv": now - 1,
        "last_transaction": last_transaction, "last_block": last_block,
        "bytessent": bytessent, "bytesrecv": bytesrecv, "conntime": now - age, "timeoffset": 0,
        "pingtime": 0.05 * (id % 10 + 1) as f64, "minping": 0.04 * (id % 10 + 1) as f64,
        "pingwait": if id == 5 { json!(0.3) } else { Value::Null },
        "synced_headers": synced, "synced_blocks": synced,
        "presynced_headers": -1, "inflight": [], "addr_relay_enabled": connection_type != "block-relay-only",
        "addr_processed": 100 * id, "addr_rate_limited": 0, "permissions": if id == 11 { json!(["noban"]) } else { json!([]) },
        "minfeefilter": 1e-5, "bip152_hb_to": id == 1, "bip152_hb_from": false, "mapped_as": 64_496 + id % 3,
        "bytessent_per_msg": {"inv": bytessent / 5, "tx": bytessent - bytessent / 5},
        "bytesrecv_per_msg": {"inv": bytesrecv / 6, "headers": bytesrecv / 50, "block": bytesrecv - bytesrecv / 6 - bytesrecv / 50}
    })
}

/// The height named by `params[0]`, which must not be past the tip.
fn requested_height(params: &Value, tip: u64) -> Result<u64, RpcError> {
    params
        .get(0)
        .and_then(Value::as_u64)
        .filter(|&h| h <= tip)
        .ok_or(RpcError::Node { code: -8, message: "Block height out of range".to_owned() })
}

/// The height of the block whose hash is `params[0]`, among the last thousand.
fn height_of_hash(params: &Value, tip: u64) -> Result<u64, RpcError> {
    let hash = params.get(0).and_then(Value::as_str).unwrap_or_default();
    (tip.saturating_sub(1000)..=tip)
        .rev()
        .find(|&h| block_hash(h) == hash)
        .ok_or(RpcError::Node { code: -5, message: "Block not found".to_owned() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::types::*;

    /// Every simulated method answers in the shape of its type.
    #[test]
    fn answers_read_into_the_types() {
        let node = SimulatedNode::at(3 * 3600);
        let chain = node.request(&GetBlockchainInfo).unwrap();
        assert!(chain.blocks > START_HEIGHT);
        node.request(&GetNetworkInfo).unwrap();
        node.request(&GetMempoolInfo).unwrap();
        node.request(&GetMiningInfo).unwrap();
        node.request(&GetNetTotals).unwrap();
        // Sixteen, and a feeler at the start of every round.
        assert_eq!(node.request(&GetPeerInfo).unwrap().0.len(), 17);
        node.request(&GetMempoolFeeRateDiagram).unwrap();
        node.request(&EstimateSmartFee { target: 2 }).unwrap();
        let template = node.request(&GetBlockTemplate).unwrap();
        assert_eq!(template.height, chain.blocks + 1);
        let best = node.request(&GetBestBlockHash).unwrap();
        assert_eq!(node.request(&GetBlockHash { height: chain.blocks }).unwrap(), best);
        assert_eq!(node.request(&GetBlockHeader { hash: best.0.clone() }).unwrap().height, chain.blocks);
        let block = node.request(&GetBlock { hash: best.0 }).unwrap();
        assert!(block.coinbase_tx.is_some());
        node.request(&GetBlockStats { height: chain.blocks }).unwrap();
        node.request(&Uptime).unwrap();
        node.request(&GetChainTips).unwrap();
        node.request(&GetIndexInfo).unwrap();
        node.request(&GetAddrmanInfo).unwrap();
        node.request(&ListBanned).unwrap();
        node.request(&GetRpcInfo).unwrap();
        assert!(node.request(&GetPrivateBroadcastInfo).is_err());
    }

    /// Time moves the chain and the mempool: blocks every 5–15 minutes, the mempool filling between them.
    #[test]
    fn evolves_with_time() {
        let early = SimulatedNode::at(0).request(&GetBlockchainInfo).unwrap();
        let later = SimulatedNode::at(6 * 3600).request(&GetBlockchainInfo).unwrap();
        let blocks = later.blocks - early.blocks;
        assert!((24..=72).contains(&blocks), "{blocks} blocks in 6 hours");
        assert!(later.time > early.time);
        // Repeatable: the same moment gives the same answers.
        assert_eq!(
            SimulatedNode::at(100).request(&GetBlockchainInfo).unwrap(),
            SimulatedNode::at(100).request(&GetBlockchainInfo).unwrap()
        );
    }

    /// The peers come and go and their counters only grow; the network info counts them.
    #[test]
    fn peers_evolve() {
        let at = |s: u64| SimulatedNode::at(s);
        let (with_feeler, without) =
            (at(7200).request(&GetPeerInfo).unwrap().0, at(7200 + 40).request(&GetPeerInfo).unwrap().0);
        assert_eq!((with_feeler.len(), without.len()), (17, 16));
        assert_eq!(at(7200).request(&GetNetworkInfo).unwrap().connections, 17);
        assert_eq!(at(7200).request(&GetNetworkInfo).unwrap().connections_in, 6);
        let next = at(7320).request(&GetPeerInfo).unwrap().0;
        assert_ne!(with_feeler.last().unwrap().id, next.last().unwrap().id);
        for s in (7200..7600).step_by(4) {
            let (a, b) = (at(s).request(&GetPeerInfo).unwrap().0, at(s + 4).request(&GetPeerInfo).unwrap().0);
            for (a, b) in a.iter().zip(&b).take(16) {
                assert!(b.bytesrecv >= a.bytesrecv && b.bytessent >= a.bytessent, "peer {} at {s}", a.id);
            }
        }
        // Addresses stay valid as ids grow past what an address part or a port holds: after five
        // weeks, with inbound and outbound peers passing.
        for peer in at(3_000_070).request(&GetPeerInfo).unwrap().0 {
            for address in [Some(peer.addr.as_str()), peer.addrbind.as_deref()].into_iter().flatten() {
                if !address.contains(".onion") {
                    assert!(address.parse::<std::net::SocketAddr>().is_ok(), "{address}");
                }
            }
        }
        assert_eq!(at(0).request(&ListBanned).unwrap().0.len(), 1);
    }

    /// Each block is credited to a known pool through its coinbase tag.
    /// The node's traffic never goes back; most of the time it is a few kB/s that jump about, and
    /// after each block come bands of 60–70 kB/s in, and up to 70 kB/s out.
    #[test]
    fn traffic_moves() {
        let (start, minutes) = (2 * 3600_u64, 30_u64);
        let totals: Vec<(u64, u64)> = (0..=minutes * 60)
            .map(|s| {
                let t = SimulatedNode::at(start + s).request(&GetNetTotals).unwrap();
                (t.totalbytesrecv, t.totalbytessent)
            })
            .collect();
        // A counter going back would fail the subtraction.
        let rates: Vec<(u64, u64)> = totals.windows(2).map(|w| (w[1].0 - w[0].0, w[1].1 - w[0].1)).collect();
        let share = |test: &dyn Fn(&(u64, u64)) -> bool| rates.iter().filter(|r| test(r)).count() * 100 / rates.len();
        assert!(share(&|r| r.0 < 7_000 && r.1 < 6_000) > 60);
        assert!(share(&|r| (60_000..=76_000).contains(&r.0)) > 5);
        assert!(share(&|r| (45_000..=75_000).contains(&r.1)) > 5);
        assert!(rates.iter().all(|r| r.0 <= 76_000 && r.1 <= 75_000));
        // The low rate jumps: consecutive quiet seconds differ.
        let distinct: std::collections::BTreeSet<u64> = rates.iter().filter(|r| r.0 < 7_000).map(|r| r.0).collect();
        assert!(distinct.len() > 50);
    }

    #[test]
    fn coinbases_name_pools() {
        let node = SimulatedNode::at(2 * 3600);
        let block = node.request(&GetBlock { hash: node.request(&GetBestBlockHash).unwrap().0 }).unwrap();
        let miner = crate::model::miner::miner(&block.coinbase_tx.unwrap().coinbase);
        assert!(
            ["Foundry USA", "AntPool", "F2Pool", "ViaBTC", "MARA Pool", "OCEAN"].contains(&miner.as_str()),
            "{miner}"
        );
    }
}
