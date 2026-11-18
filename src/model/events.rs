//! Events: what happened, not only the current state.
//!
//! bitcoindtop finds these by comparing successive reads of the node: a new block, a reorganisation,
//! the initial download finishing, the network turned off or on, a node warning appearing or
//! clearing, the mempool filling up or no longer full, the price source becoming unreachable, peers
//! connecting and disconnecting. Lines of the node's own log worth an event are kept too, with the
//! severity and text `nodelog::classify` gives them.
//!
//! An event keeps numbers and fixed words. Text from the node, such as a warning or a miner's name,
//! is cut at [`EVENT_TEXT_BYTES`]. The list keeps at most [`EVENTS_KEPT`] events and drops the oldest
//! first, so nothing here grows with time or with what the node sends.

use std::collections::VecDeque;
use std::fmt;

use crate::format;
use crate::limits::{EVENT_TEXT_BYTES, EVENTS_KEPT, WARNINGS_TRACKED};
use crate::model::blocks::Recent;
use crate::model::peers::Connection;
use crate::rpc::types::{BlockchainInfo, MempoolInfo, NetworkInfo};

/// More new blocks than this at once are one event, not one each: after a pause, or while the
/// node catches up.
pub const BLOCKS_AT_ONCE: u64 = 12;

/// How serious an event is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Worth knowing.
    #[default]
    Info,
    /// Worth a look.
    Warning,
    /// Something failed.
    Error,
}

/// Where an event comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// Found by comparing the node's answers, or by bitcoindtop itself (the price).
    Rpc,
    /// A line of the node's log.
    Log,
}

/// A block as an event tells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockFacts {
    /// Its miner, from the coinbase; empty when unknown.
    pub miner: Box<str>,
    /// Its transactions, the coinbase included.
    pub txs: u64,
    /// Its fees, satoshis.
    pub fees: u64,
}

/// What happened.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// A new block, with what is known of it.
    Block {
        /// Its height.
        height: u64,
        /// Its miner, transactions and fees, once read.
        facts: Option<BlockFacts>,
    },
    /// Several new blocks at once, more than [`BLOCKS_AT_ONCE`].
    Blocks {
        /// The first new height.
        from: u64,
        /// The new tip's height.
        to: u64,
    },
    /// The new tip doesn't follow the old one.
    Reorg {
        /// The new tip's height.
        tip: u64,
        /// How many blocks were replaced and the first height replaced, when the fork is among the
        /// blocks held.
        replaced: Option<(u64, u64)>,
    },
    /// The initial block download finished.
    Synced {
        /// The height it finished at.
        height: u64,
    },
    /// P2P networking was turned on or off (`setnetworkactive`).
    Network {
        /// Whether it is on now.
        active: bool,
    },
    /// A node warning appeared or cleared.
    Warning {
        /// The warning, cut at [`EVENT_TEXT_BYTES`].
        text: Box<str>,
        /// Whether it appeared; otherwise it cleared.
        raised: bool,
    },
    /// The mempool filled up, so its minimum fee rose above the relay floor, or it came back down.
    Mempool {
        /// Whether it is full now.
        full: bool,
        /// Its minimum fee now, sat/vB.
        min_fee: f64,
    },
    /// The price source became unreachable, or reachable again.
    Price {
        /// Whether it answers now.
        reachable: bool,
        /// When the price shown was fetched, seconds since 1970, if one is shown.
        shown_from: Option<u64>,
    },
    /// A peer connected or disconnected.
    Peer(Connection),
    /// A line of the node's log worth an event.
    Log {
        /// How serious the line is.
        severity: Severity,
        /// What it says, cut at [`EVENT_TEXT_BYTES`], with addresses masked under `--hide-addresses`.
        text: Box<str>,
    },
}

impl Kind {
    /// How serious it is: warnings for reorganisations deeper than one block, a network turned off
    /// and node warnings worth a look.
    pub fn severity(&self) -> Severity {
        match self {
            Self::Log { severity, .. } => *severity,
            Self::Reorg { replaced: Some((1, _)), .. } => Severity::Info,
            Self::Reorg { .. } => Severity::Warning,
            Self::Network { active: false } => Severity::Warning,
            Self::Warning { raised: true, .. } => Severity::Warning,
            Self::Mempool { full: true, .. } => Severity::Warning,
            _ => Severity::Info,
        }
    }
}

impl Kind {
    /// Where it comes from.
    pub fn source(&self) -> Source {
        if matches!(self, Self::Log { .. }) { Source::Log } else { Source::Rpc }
    }
}

impl fmt::Display for Kind {
    /// The event in a line, as the Events screen lists it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Block { height, facts: None } => write!(f, "New block {}", format::count(*height)),
            Self::Block { height, facts: Some(facts) } => {
                write!(f, "New block {}", format::count(*height))?;
                if !facts.miner.is_empty() {
                    write!(f, " by {}", facts.miner)?;
                }
                let btc = facts.fees as f64 / 1e8;
                write!(f, ", {} tx, {btc:.4} BTC fees", format::count(facts.txs))
            }
            Self::Blocks { from, to } => {
                write!(f, "New blocks {} to {}, arrived together", format::count(*from), format::count(*to))
            }
            Self::Reorg { replaced: Some((1, at)), .. } => {
                write!(f, "Reorganisation: 1 block replaced at height {}", format::count(*at))
            }
            Self::Reorg { replaced: Some((count, from)), .. } => {
                write!(f, "Reorganisation: {count} blocks replaced from height {}", format::count(*from))
            }
            Self::Reorg { tip, replaced: None } => {
                write!(f, "Reorganisation: the new tip {} replaced more blocks than are held", format::count(*tip))
            }
            Self::Synced { height } => write!(f, "Initial download finished at block {}", format::count(*height)),
            Self::Network { active: true } => f.write_str("Network turned on"),
            Self::Network { active: false } => f.write_str("Network turned off: no peer connections"),
            Self::Warning { text, raised: true } => write!(f, "Node warning: {text}"),
            Self::Warning { text, raised: false } => write!(f, "Node warning cleared: {text}"),
            Self::Mempool { full: true, min_fee } => write!(f, "Mempool full: minimum fee rose to {min_fee:.2} sat/vB"),
            Self::Mempool { full: false, min_fee } => {
                write!(f, "Mempool no longer full: minimum fee back to {min_fee:.2} sat/vB")
            }
            Self::Price { reachable: true, .. } => f.write_str("Price source reachable again"),
            Self::Price { reachable: false, shown_from: Some(at) } => {
                let clock = crate::time::clock(*at);
                write!(f, "Price source unreachable; showing the price from {}", clock.get(..5).unwrap_or(&clock))
            }
            Self::Price { reachable: false, shown_from: None } => f.write_str("Price source unreachable"),
            Self::Peer(peer) => {
                let what = if peer.connected { "connected" } else { "disconnected" };
                write!(f, "Peer {} {what}: {}, {}", peer.id, kind_words(peer.connection_type), peer.network)?;
                if peer.v2 { f.write_str(", v2") } else { Ok(()) }
            }
            Self::Log { text, .. } => f.write_str(text),
        }
    }
}

/// A connection type's short word, as `peers::kind` writes it, in words.
fn kind_words(kind: &str) -> &'static str {
    match kind {
        "full" => "outbound full relay",
        "block" => "outbound block relay",
        "in" => "inbound",
        "manual" => "manual",
        "feeler" => "feeler",
        "addr" => "address fetch",
        "priv" => "private broadcast",
        _ => "unknown type",
    }
}

/// Something that happened, and when.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    /// Its number in its list, counting from the list's first; it follows the event as others come.
    pub id: u64,
    /// When it happened, seconds since 1970: its log line's time, or when a read found it.
    pub time: u64,
    /// What happened.
    pub kind: Kind,
}

/// The events found, oldest first, at most [`EVENTS_KEPT`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Events {
    /// Oldest first.
    events: VecDeque<Event>,
    /// The next event's id.
    next: u64,
}

impl Events {
    /// Keeps `kind` as found at `time`, dropping the oldest event once [`EVENTS_KEPT`] are held.
    pub fn push(&mut self, time: u64, kind: Kind) {
        if self.events.len() >= EVENTS_KEPT {
            self.events.pop_front();
        }
        self.events.push_back(Event { id: self.next, time, kind });
        self.next = self.next.wrapping_add(1);
    }

    /// The events, oldest first.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &Event> + ExactSizeIterator {
        self.events.iter()
    }

    /// How many are held.
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// Whether none are held.
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}

/// `text` cut to at most [`EVENT_TEXT_BYTES`] on a character boundary, with `…` when cut.
pub fn bounded(text: &str) -> Box<str> {
    bounded_to(text, EVENT_TEXT_BYTES)
}

/// `text` cut to at most `bytes` (at least 3) on a character boundary, with `…` when cut.
pub fn bounded_to(text: &str, bytes: usize) -> Box<str> {
    if text.len() <= bytes {
        return text.into();
    }
    let limit = bytes.saturating_sub('…'.len_utf8());
    let end = (0..=limit).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0);
    let mut cut = String::with_capacity(bytes);
    cut.push_str(text.get(..end).unwrap_or_default());
    cut.push('…');
    cut.into()
}

/// The first [`WARNINGS_TRACKED`] distinct non-empty warnings of `warnings`, each [`bounded`].
fn tracked<'a>(warnings: impl IntoIterator<Item = &'a String>) -> Vec<Box<str>> {
    let mut kept: Vec<Box<str>> = Vec::new();
    for warning in warnings {
        let warning = bounded(warning.trim());
        if !warning.is_empty() && !kept.contains(&warning) {
            if kept.len() == WARNINGS_TRACKED {
                break;
            }
            kept.push(warning);
        }
    }
    kept
}

/// What the last reads said, to find what changed.
#[derive(Clone, Debug, Default)]
pub struct Watch {
    /// Whether the node was in its initial download.
    initial_download: Option<bool>,
    /// Whether P2P networking was on.
    network_active: Option<bool>,
    /// The warnings of the last `getblockchaininfo`.
    chain_warnings: Option<Vec<Box<str>>>,
    /// The warnings of the last `getnetworkinfo`.
    network_warnings: Option<Vec<Box<str>>>,
    /// Both together, once both were read: the warnings reported.
    warnings: Option<Vec<Box<str>>>,
    /// Whether the mempool was full.
    mempool_full: Option<bool>,
}

impl Watch {
    /// What changed in `getblockchaininfo`: the end of the initial download and the warnings.
    pub fn chain(&mut self, chain: &BlockchainInfo) -> Vec<Kind> {
        let mut found = Vec::new();
        if self.initial_download == Some(true) && !chain.initialblockdownload {
            found.push(Kind::Synced { height: chain.blocks });
        }
        self.initial_download = Some(chain.initialblockdownload);
        self.chain_warnings = Some(tracked(&chain.warnings));
        self.warnings(&mut found);
        found
    }

    /// What changed in `getnetworkinfo`: the network turned on or off, and the warnings.
    pub fn network(&mut self, network: &NetworkInfo) -> Vec<Kind> {
        let mut found = Vec::new();
        if self.network_active.is_some_and(|was| was != network.networkactive) {
            found.push(Kind::Network { active: network.networkactive });
        }
        self.network_active = Some(network.networkactive);
        self.network_warnings = Some(tracked(&network.warnings));
        self.warnings(&mut found);
        found
    }

    /// What changed in `getmempoolinfo`: the mempool filling up or no longer full. It is full when
    /// its minimum fee is above the relay floor, as Core raises it when it has to evict.
    pub fn mempool(&mut self, mempool: &MempoolInfo) -> Vec<Kind> {
        let full = mempool.mempoolminfee > mempool.minrelaytxfee;
        let mut found = Vec::new();
        if self.mempool_full.is_some_and(|was| was != full) {
            found.push(Kind::Mempool { full, min_fee: mempool.mempoolminfee * 1e5 });
        }
        self.mempool_full = Some(full);
        found
    }

    /// Adds to `found` the warnings that appeared or cleared since the last time both reads were in.
    /// Core sends the same warnings in both, so one appearing in either is reported once; the first
    /// time both are in finds none, since they were there before bitcoindtop started.
    fn warnings(&mut self, found: &mut Vec<Kind>) {
        let (Some(chain), Some(network)) = (&self.chain_warnings, &self.network_warnings) else { return };
        let mut now: Vec<Box<str>> = chain.clone();
        for warning in network {
            if now.len() < WARNINGS_TRACKED && !now.contains(warning) {
                now.push(warning.clone());
            }
        }
        if let Some(before) = &self.warnings {
            for text in now.iter().filter(|w| !before.contains(w)) {
                found.push(Kind::Warning { text: text.clone(), raised: true });
            }
            for text in before.iter().filter(|w| !now.contains(w)) {
                found.push(Kind::Warning { text: text.clone(), raised: false });
            }
        }
        self.warnings = Some(now);
    }
}

/// How the tip moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moved {
    /// Forward, on the same chain.
    Ahead,
    /// To another branch: how many blocks were replaced and the first height replaced, when known.
    Reorg(Option<(u64, u64)>),
}

/// Where the chain held forked from the node's: the newest of `held` (height and hash, newest first)
/// whose hash the node still has at that height, as `current` gives it, in the same order. Returns
/// how many blocks above it were replaced up to the old tip at `from`, and the first height replaced.
pub fn fork(from: u64, held: &[(u64, &str)], current: &[Option<&str>]) -> Option<(u64, u64)> {
    let (height, _) = held.iter().zip(current).find(|((_, hash), now)| now.is_some_and(|now| now == *hash))?.0;
    let first = height.checked_add(1)?;
    Some((from.checked_sub(*height)?, first))
}

/// The events of a tip that moved from height `from` to `to`, as `moved` says; `recent` holds the
/// blocks read, for their miners and fees.
pub fn new_tip(from: u64, to: u64, moved: Moved, recent: &Recent) -> Vec<Kind> {
    let block = |height: u64| Kind::Block {
        height,
        facts: recent.blocks().iter().find(|b| b.stats.height == height).map(|b| BlockFacts {
            miner: bounded(&b.miner),
            txs: b.stats.txs,
            fees: b.stats.totalfee,
        }),
    };
    match moved {
        Moved::Reorg(replaced) => vec![Kind::Reorg { tip: to, replaced }, block(to)],
        Moved::Ahead if to.saturating_sub(from) > BLOCKS_AT_ONCE => {
            vec![Kind::Blocks { from: from.saturating_add(1), to }]
        }
        Moved::Ahead => (from.saturating_add(1)..=to).map(block).collect(),
    }
}

/// Finds the price source becoming unreachable or reachable again.
#[derive(Clone, Copy, Debug, Default)]
pub struct PriceWatch {
    /// Whether the last fetch failed.
    failing: Option<bool>,
    /// When the last price was fetched, seconds since 1970.
    fetched: Option<u64>,
}

impl PriceWatch {
    /// The event of a fetch at `time` that succeeded or not, if it changed anything. A first fetch
    /// that fails is an event; a first that succeeds isn't.
    pub fn fetch(&mut self, succeeded: bool, time: u64) -> Option<Kind> {
        let event = match (self.failing, succeeded) {
            (Some(true), true) => Some(Kind::Price { reachable: true, shown_from: None }),
            (None | Some(false), false) => Some(Kind::Price { reachable: false, shown_from: self.fetched }),
            _ => None,
        };
        self.failing = Some(!succeeded);
        if succeeded {
            self.fetched = Some(time);
        }
        event
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::blocks::Summary;
    use crate::rpc::types::BlockStats;

    /// `getblockchaininfo` with `warnings`, in or out of the initial download.
    fn chain(initial_download: bool, warnings: &[&str]) -> BlockchainInfo {
        serde_json::from_value(serde_json::json!({
            "chain": "main", "blocks": 900_000, "headers": 900_000, "bestblockhash": "00".repeat(32),
            "difficulty": 1.0, "time": 0, "mediantime": 0, "verificationprogress": 1.0,
            "initialblockdownload": initial_download, "size_on_disk": 0, "pruned": false, "warnings": warnings
        }))
        .unwrap()
    }

    /// `getnetworkinfo` with `warnings`, its network on or off.
    fn network(active: bool, warnings: &[&str]) -> NetworkInfo {
        serde_json::from_value(serde_json::json!({
            "version": 310000, "subversion": "/Satoshi:31.0.0/", "protocolversion": 70016, "connections": 0,
            "connections_in": 0, "connections_out": 0, "networkactive": active, "networks": [],
            "localaddresses": [], "relayfee": 1e-6, "incrementalfee": 1e-6, "warnings": warnings
        }))
        .unwrap()
    }

    /// `getmempoolinfo` with a minimum fee of `min_fee` BTC/kvB.
    fn mempool(min_fee: f64) -> MempoolInfo {
        serde_json::from_value(serde_json::json!({
            "loaded": true, "size": 0, "bytes": 0, "usage": 0, "total_fee": 0.0, "maxmempool": 300_000_000,
            "mempoolminfee": min_fee, "minrelaytxfee": 1e-6, "incrementalrelayfee": 1e-6, "unbroadcastcount": 0
        }))
        .unwrap()
    }

    /// The first reads find nothing; changes after are events, once each.
    #[test]
    fn changes_between_reads() {
        let mut watch = Watch::default();
        assert!(watch.chain(&chain(true, &["old"])).is_empty());
        assert!(watch.network(&network(true, &["old"])).is_empty());
        assert!(watch.mempool(&mempool(1e-6)).is_empty());
        assert_eq!(
            watch.chain(&chain(false, &["old", "new"])),
            [Kind::Synced { height: 900_000 }, Kind::Warning { text: "new".into(), raised: true }]
        );
        // The same warning from getnetworkinfo is not reported again.
        assert!(watch.network(&network(true, &["old", "new"])).is_empty());
        assert_eq!(watch.network(&network(false, &["new"])), [Kind::Network { active: false }]);
        assert_eq!(watch.chain(&chain(false, &["new"])), [Kind::Warning { text: "old".into(), raised: false }]);
        assert_eq!(watch.mempool(&mempool(1.08e-5)), [Kind::Mempool { full: true, min_fee: 1.08 }]);
        assert!(watch.mempool(&mempool(2e-5)).is_empty());
        let back: Vec<String> = watch.mempool(&mempool(1e-6)).iter().map(ToString::to_string).collect();
        assert_eq!(back, ["Mempool no longer full: minimum fee back to 0.10 sat/vB"]);
    }

    /// Warnings are kept short and few, whatever the node sends.
    #[test]
    fn warnings_are_bounded() {
        let long = "é".repeat(EVENT_TEXT_BYTES);
        let cut = bounded(&long);
        assert!(cut.len() <= EVENT_TEXT_BYTES && cut.ends_with('…'));
        let many: Vec<String> = (0..1000).map(|i| format!("warning {i}")).collect();
        let kept = tracked(&many);
        assert_eq!(kept.len(), WARNINGS_TRACKED);
        let mut watch = Watch::default();
        watch.chain(&chain(false, &[]));
        watch.network(&network(true, &[]));
        // More than an answer may hold, as the watch would take them.
        let mut flooded = chain(false, &[]);
        flooded.warnings = many;
        assert_eq!(watch.chain(&flooded).len(), WARNINGS_TRACKED);
    }

    /// The list keeps the newest [`EVENTS_KEPT`].
    #[test]
    fn events_are_bounded() {
        let mut events = Events::default();
        for time in 0..(EVENTS_KEPT as u64 + 10) {
            events.push(time, Kind::Network { active: true });
        }
        assert_eq!(events.len(), EVENTS_KEPT);
        assert_eq!(events.iter().next().map(|e| e.time), Some(10));
    }

    /// The block at `height` with `txs` transactions, mined by `miner`.
    fn summary(height: u64, txs: u64, miner: &str) -> Summary {
        let stats: BlockStats = serde_json::from_value(serde_json::json!({
            "blockhash": format!("{height:064}"), "height": height, "time": 0, "mediantime": 0, "txs": txs,
            "total_size": 0, "total_weight": 0, "totalfee": 2_110_000, "subsidy": 0,
            "feerate_percentiles": [0, 0, 0, 0, 0], "minfeerate": 0, "maxfeerate": 0, "avgfeerate": 0,
            "swtxs": 0, "ins": 0, "outs": 0, "utxo_increase": 0
        }))
        .unwrap();
        Summary { stats, miner: miner.to_owned(), previous: None }
    }

    /// New blocks are one event each, with what was read of them; many at once are one event; a
    /// reorganisation says how deep it went.
    #[test]
    fn tips() {
        let mut recent = Recent::default();
        recent.tip(summary(971_402, 4312, "Foundry USA"));
        let events = new_tip(971_400, 971_402, Moved::Ahead, &recent);
        let lines: Vec<String> = events.iter().map(ToString::to_string).collect();
        assert_eq!(lines, ["New block 971,401", "New block 971,402 by Foundry USA, 4,312 tx, 0.0211 BTC fees"]);
        assert_eq!(new_tip(1, 100, Moved::Ahead, &recent), [Kind::Blocks { from: 2, to: 100 }]);
        let reorg = new_tip(971_401, 971_402, Moved::Reorg(Some((1, 971_401))), &recent);
        assert_eq!(
            reorg.first().map(ToString::to_string).as_deref(),
            Some("Reorganisation: 1 block replaced at height 971,401")
        );
        assert_eq!(reorg.first().map(Kind::severity), Some(Severity::Info));
        assert_eq!(Kind::Reorg { tip: 5, replaced: None }.severity(), Severity::Warning);
    }

    /// The fork is the newest block held that the node still has.
    #[test]
    fn forks() {
        let held = [(102, "c"), (101, "b"), (100, "a")];
        assert_eq!(fork(102, &held, &[Some("x"), Some("y"), Some("a")]), Some((2, 101)));
        assert_eq!(fork(102, &held, &[Some("x"), None, Some("z")]), None);
        assert_eq!(fork(102, &held, &[Some("x")]), None);
    }

    /// The price source failing is an event once, and so is its return.
    #[test]
    fn price_source() {
        let mut watch = PriceWatch::default();
        assert_eq!(watch.fetch(true, 100), None);
        assert_eq!(watch.fetch(false, 400), Some(Kind::Price { reachable: false, shown_from: Some(100) }));
        assert_eq!(watch.fetch(false, 700), None);
        assert_eq!(watch.fetch(true, 1000), Some(Kind::Price { reachable: true, shown_from: None }));
        assert_eq!(PriceWatch::default().fetch(false, 5), Some(Kind::Price { reachable: false, shown_from: None }));
    }

    /// Every kind reads as a line, and peers in words.
    #[test]
    fn lines() {
        let peer =
            Connection { time: 0, id: 52, connected: true, connection_type: "feeler", network: "ipv4", v2: false };
        assert_eq!(Kind::Peer(peer).to_string(), "Peer 52 connected: feeler, ipv4");
        let peer = Connection { connected: false, connection_type: "full", network: "onion", v2: true, ..peer };
        assert_eq!(Kind::Peer(peer).to_string(), "Peer 52 disconnected: outbound full relay, onion, v2");
        let price = Kind::Price { reachable: false, shown_from: Some(7 * 3600 + 53 * 60) };
        assert_eq!(price.to_string(), "Price source unreachable; showing the price from 07:53");
        assert_eq!(
            Kind::Mempool { full: true, min_fee: 1.08 }.to_string(),
            "Mempool full: minimum fee rose to 1.08 sat/vB"
        );
    }
}
