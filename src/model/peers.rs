//! The peers: a summary for the overview, ported from the original's `summarize_peers`,
//! and the list the Peers screen draws, with each peer's traffic history, the connections and
//! disconnections seen between reads, where each sits on the overview's star, the address
//! manager's counts and how many addresses are banned.
//!
//! What is kept stays small whatever the node sends: its text is bounded when read
//! (`rpc::types`), events hold only a fixed word for the type and the network, the bans only their
//! count and next end, and the peers are shared, not copied, when the list is updated.
//!
//! The list is read only while a screen shows peers. Traffic is the change
//! in a peer's byte counters between two reads, divided by the time between them, so a pause while
//! another screen is open gives one sample averaged over the pause, not a gap. Connections and
//! disconnections are found by comparing the ids of two reads, and carry the time of the read that
//! found them: after such a pause, that is when they were noticed, not when they happened.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::history::History;
use super::star::Star;
use crate::rpc::types::{AddrmanCounts, Banned, PeerInfo};

/// How many traffic readings each peer keeps: the peers are read every two intervals, so about ten
/// minutes at the default interval, and two per braille cell of the detail's graph in an 80-column
/// window.
pub const TRAFFIC_SAMPLES: usize = 160;
/// How many peers have a traffic history at most; peers past it are listed without one. Core
/// accepts 125 connections by default.
pub const TRACKED_PEERS: usize = 1000;

/// What the overview shows about the peers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PeerSummary {
    /// Outbound connections by short type (`full`, `block`, …), most common first.
    pub outbound_types: Vec<(String, u32)>,
    /// Peers on the encrypted v2 transport (BIP 324).
    pub v2: u32,
    /// User agents without their slashes, most common first; ties in alphabetical order.
    pub clients: Vec<(String, u32)>,
    /// Peers by network (`ipv4`, `ipv6`, `onion`, `i2p`, `cjdns`), most common first.
    pub networks: Vec<(String, u32)>,
}

/// The short name of a `connection_type`.
pub fn short_type(connection_type: &str) -> &str {
    match connection_type {
        "outbound-full-relay" => "full",
        "block-relay-only" => "block",
        "addr-fetch" => "addr",
        other => other,
    }
}

/// Summarises `peers`.
pub fn summarize(peers: &[PeerInfo]) -> PeerSummary {
    let mut types: BTreeMap<String, u32> = BTreeMap::new();
    let mut clients: BTreeMap<String, u32> = BTreeMap::new();
    let mut networks: BTreeMap<String, u32> = BTreeMap::new();
    let mut v2 = 0;
    for peer in peers {
        if !peer.inbound {
            *types.entry(short_type(&peer.connection_type).to_owned()).or_default() += 1;
        }
        if peer.transport_protocol_type == "v2" {
            v2 += 1;
        }
        *networks.entry(peer.network.clone()).or_default() += 1;
        let client = peer.subver.trim_matches('/');
        *clients.entry(if client.is_empty() { "?".to_owned() } else { client.to_owned() }).or_default() += 1;
    }
    PeerSummary { outbound_types: by_count(types), v2, clients: by_count(clients), networks: by_count(networks) }
}

/// The entries of `counts`, most common first, ties keeping the map's alphabetical order.
fn by_count(counts: BTreeMap<String, u32>) -> Vec<(String, u32)> {
    let mut entries: Vec<(String, u32)> = counts.into_iter().collect();
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    entries
}

/// A peer's traffic, bytes per second, each reading timed on the session clock: one per read after
/// the first, at most [`TRAFFIC_SAMPLES`].
#[derive(Clone, Debug, PartialEq)]
pub struct Traffic {
    /// Received.
    received: History,
    /// Sent.
    sent: History,
}

impl Default for Traffic {
    fn default() -> Self {
        Self { received: History::with_capacity(TRAFFIC_SAMPLES), sent: History::with_capacity(TRAFFIC_SAMPLES) }
    }
}

impl Traffic {
    /// Adds a reading made at `at` seconds on the session clock.
    fn push(&mut self, at: f64, received: f64, sent: f64) {
        self.received.push(at, received);
        self.sent.push(at, sent);
    }

    /// Bytes per second received.
    pub fn received(&self) -> &History {
        &self.received
    }

    /// Bytes per second sent.
    pub fn sent(&self) -> &History {
        &self.sent
    }

    /// How many readings it holds.
    pub fn len(&self) -> usize {
        self.received.len()
    }

    /// Whether it holds none.
    pub fn is_empty(&self) -> bool {
        self.received.is_empty()
    }
}

/// A peer connecting or disconnecting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Connection {
    /// When the read that found it was made, seconds since 1970.
    pub time: u64,
    /// The node's id for the peer.
    pub id: u64,
    /// Whether it connected; otherwise it disconnected.
    pub connected: bool,
    /// Its connection type in a word, as [`kind`] writes it: `full`, `in`, `feeler`…
    pub connection_type: &'static str,
    /// Its network, as [`known_network`] writes it: `ipv4`, `onion`… or `other`.
    pub network: &'static str,
    /// Whether it used the v2 transport (BIP 324).
    pub v2: bool,
}

impl Connection {
    /// The event for `peer` at `time`.
    fn of(peer: &PeerInfo, time: u64, connected: bool) -> Self {
        Self {
            time,
            id: peer.id,
            connected,
            connection_type: kind(&peer.connection_type),
            network: known_network(&peer.network),
            v2: peer.transport_protocol_type == "v2",
        }
    }
}

/// `network` if Core names it so, otherwise `other`.
pub fn known_network(network: &str) -> &'static str {
    match network {
        "ipv4" => "ipv4",
        "ipv6" => "ipv6",
        "onion" => "onion",
        "i2p" => "i2p",
        "cjdns" => "cjdns",
        "not_publicly_routable" => "not_publicly_routable",
        "internal" => "internal",
        _ => "other",
    }
}

/// What `listbanned` said: how many bans, and when the first ends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bans {
    /// Banned addresses and subnets.
    pub count: usize,
    /// When the first ban ends, seconds since 1970.
    pub next_end: Option<u64>,
}

impl Bans {
    /// The count and the next end of `bans`.
    pub fn of(bans: &[Banned]) -> Self {
        Self { count: bans.len(), next_end: bans.iter().map(|ban| ban.banned_until).min() }
    }
}

/// The peers as last read, for the Peers screen.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PeerList {
    /// `getpeerinfo`, in the node's order; empty until read.
    peers: Arc<[PeerInfo]>,
    /// Each peer's traffic, by id, for up to [`TRACKED_PEERS`] peers.
    traffic: BTreeMap<u64, Traffic>,
    /// When the list was last read, seconds on the collector's clock.
    read_at: Option<f64>,
    /// The address manager's counts by network, `all_networks` among them, once read.
    pub addrman: Option<BTreeMap<String, AddrmanCounts>>,
    /// How many addresses and subnets are banned, once read.
    pub banned: Option<Bans>,
    /// Where each peer sits on the overview's star.
    star: Star,
}

impl PeerList {
    /// The peers, in the node's order.
    pub fn peers(&self) -> &[PeerInfo] {
        &self.peers
    }

    /// Where each peer sits on the overview's star.
    pub fn star(&self) -> &Star {
        &self.star
    }

    /// Peer `id`'s traffic, once it has been read twice.
    pub fn traffic(&self, id: u64) -> Option<&Traffic> {
        self.traffic.get(&id)
    }

    /// Takes a new reading of the peers, made at `now` on the collector's clock and `unix` seconds
    /// since 1970: each peer's traffic since the last reading, and the peers that came and went, which it
    /// returns, connections first. The first reading finds none, since every peer was already connected.
    pub fn update(&mut self, peers: Vec<PeerInfo>, now: f64, unix: u64) -> Vec<Connection> {
        let mut events = Vec::new();
        let elapsed = self.read_at.map(|then| now - then).filter(|&dt| dt > 0.0);
        let previous: BTreeMap<u64, (u64, u64)> =
            self.peers.iter().map(|p| (p.id, (p.bytesrecv, p.bytessent))).collect();
        let mut traffic = BTreeMap::new();
        for peer in &peers {
            let Some(&(received, sent)) = previous.get(&peer.id) else {
                if self.read_at.is_some() {
                    events.push(Connection::of(peer, unix, true));
                }
                if traffic.len() < TRACKED_PEERS {
                    traffic.insert(peer.id, Traffic::default());
                }
                continue;
            };
            let mut history = match self.traffic.remove(&peer.id) {
                Some(history) => history,
                None if traffic.len() < TRACKED_PEERS => Traffic::default(),
                None => continue,
            };
            if let Some(dt) = elapsed {
                let rate = |now: u64, then: u64| now.saturating_sub(then) as f64 / dt;
                history.push(now, rate(peer.bytesrecv, received), rate(peer.bytessent, sent));
            }
            traffic.insert(peer.id, history);
        }
        let current: BTreeMap<u64, ()> = peers.iter().map(|p| (p.id, ())).collect();
        events
            .extend(self.peers.iter().filter(|p| !current.contains_key(&p.id)).map(|p| Connection::of(p, unix, false)));
        self.star.update(&self.peers, &peers, unix);
        self.peers = peers.into();
        self.traffic = traffic;
        self.read_at = Some(now);
        events
    }
}

/// How the Peers screen's table is sorted; `s` steps through them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    /// By ping, fastest first; peers not pinged yet last.
    #[default]
    Ping,
    /// Longest connected first.
    Age,
    /// By the node's id, lowest first.
    Id,
    /// Most bytes received first.
    Received,
    /// Most bytes sent first.
    Sent,
    /// By connection type: outbound kinds first, then inbound.
    Kind,
}

impl Sort {
    /// The next sort, wrapping around.
    pub fn next(self) -> Self {
        match self {
            Self::Ping => Self::Age,
            Self::Age => Self::Id,
            Self::Id => Self::Received,
            Self::Received => Self::Sent,
            Self::Sent => Self::Kind,
            Self::Kind => Self::Ping,
        }
    }

    /// Its name in the table's border, with its direction.
    pub fn name(self) -> &'static str {
        match self {
            Self::Ping => "ping ↑",
            Self::Age => "age ↓",
            Self::Id => "id ↑",
            Self::Received => "received ↓",
            Self::Sent => "sent ↓",
            Self::Kind => "type",
        }
    }
}

/// `peers` in the order of `sort`, ties by id.
pub fn sorted(peers: &[PeerInfo], sort: Sort) -> Vec<&PeerInfo> {
    let mut list: Vec<&PeerInfo> = peers.iter().collect();
    list.sort_by(|a, b| {
        let order = match sort {
            Sort::Age => a.conntime.cmp(&b.conntime),
            Sort::Id => std::cmp::Ordering::Equal,
            Sort::Ping => match (a.pingtime, b.pingtime) {
                (Some(x), Some(y)) => x.total_cmp(&y),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            },
            Sort::Received => b.bytesrecv.cmp(&a.bytesrecv),
            Sort::Sent => b.bytessent.cmp(&a.bytessent),
            Sort::Kind => kind_rank(&a.connection_type).cmp(&kind_rank(&b.connection_type)),
        };
        order.then(a.id.cmp(&b.id))
    });
    list
}

/// Where a connection type goes when sorting by type.
fn kind_rank(connection_type: &str) -> u8 {
    match connection_type {
        "outbound-full-relay" => 0,
        "block-relay-only" => 1,
        "manual" => 2,
        "addr-fetch" => 3,
        "feeler" => 4,
        "private-broadcast" => 5,
        "inbound" => 6,
        _ => 7,
    }
}

/// A connection type in a word, for the table: `full`, `block`, `in`, `feeler`…
pub fn kind(connection_type: &str) -> &'static str {
    match connection_type {
        "outbound-full-relay" => "full",
        "block-relay-only" => "block",
        "inbound" => "in",
        "manual" => "manual",
        "feeler" => "feeler",
        "addr-fetch" => "addr",
        "private-broadcast" => "priv",
        _ => "?",
    }
}

/// A connection type in words, for the detail: `outbound full relay`, `inbound`…
pub fn kind_long(connection_type: &str) -> &'static str {
    match connection_type {
        "outbound-full-relay" => "outbound full relay",
        "block-relay-only" => "outbound block relay",
        "inbound" => "inbound",
        "manual" => "manual",
        "feeler" => "feeler",
        "addr-fetch" => "address fetch",
        "private-broadcast" => "private broadcast",
        _ => "unknown type",
    }
}

/// What stands for an address under `--hide-addresses`.
pub const HIDDEN: &str = "(hidden)";

/// The peer's host without its port, safe to draw: `(hidden)` when addresses are hidden, and
/// `(inbound onion)` or `(inbound i2p)` for a peer that came through the local Tor or I2P proxy,
/// whose address is the proxy's.
pub fn host(peer: &PeerInfo, hide: bool) -> String {
    if hide {
        return HIDDEN.to_owned();
    }
    if peer.inbound && matches!(peer.network.as_str(), "onion" | "i2p") {
        return format!("(inbound {})", crate::sanitize::for_screen(&peer.network));
    }
    let addr = peer.addr.as_str();
    let host = if let Some(rest) = addr.strip_prefix('[') {
        rest.split_once(']').map_or(rest, |(host, _)| host)
    } else if addr.matches(':').count() == 1 {
        addr.split_once(':').map_or(addr, |(host, _)| host)
    } else {
        addr
    };
    crate::sanitize::for_screen(host).into_owned()
}

/// The peer's address with its port, safe to draw, or `(hidden)`; for a peer that came through the
/// local Tor or I2P proxy, as [`host`] writes it.
pub fn address(peer: &PeerInfo, hide: bool) -> String {
    if hide || (peer.inbound && matches!(peer.network.as_str(), "onion" | "i2p")) {
        host(peer, hide)
    } else {
        crate::sanitize::for_screen(&peer.addr).into_owned()
    }
}

/// The local address the connection is bound to, with its port, safe to draw, or `(hidden)`.
pub fn bind(peer: &PeerInfo, hide: bool) -> String {
    match &peer.addrbind {
        _ if hide => HIDDEN.to_owned(),
        Some(bind) => crate::sanitize::for_screen(bind).into_owned(),
        None => "–".to_owned(),
    }
}

/// `host` in `width` columns, filling them: an onion or I2P name keeps its suffix and as much of
/// its start and end as fit, at least four of each (`kx7fab…pa3qd.onion`); anything else loses its
/// middle.
pub fn fit_host(host: &str, width: usize) -> String {
    if host.chars().count() <= width {
        return host.to_owned();
    }
    for suffix in [".onion", ".b32.i2p"] {
        if let Some(name) = host.strip_suffix(suffix) {
            let room = width.saturating_sub(suffix.chars().count());
            if name.chars().count() > 9 && room >= 9 {
                return format!("{}{suffix}", crate::format::shorten_middle(name, room));
            }
        }
    }
    crate::format::shorten_middle(host, width)
}

/// The peer's user agent without its slashes, safe to draw: `Satoshi:31.0.0`.
pub fn client(subver: &str) -> String {
    let client = subver.trim_matches('/');
    if client.is_empty() { "?".to_owned() } else { crate::sanitize::for_screen(client).into_owned() }
}

/// The version in the peer's user agent, for narrow tables: `31.0.0` from `/Satoshi:31.0.0/`.
pub fn client_version(subver: &str) -> String {
    let first = subver.trim_matches('/').split('/').next().unwrap_or_default();
    let version = first.rsplit_once(':').map_or(first, |(_, version)| version);
    if version.is_empty() { "?".to_owned() } else { crate::sanitize::for_screen(version).into_owned() }
}

/// The client in a few characters, for the overview's star: `31.0` for Bitcoin Core 31.0.x,
/// `K29.1` for Knots on Core 29.1, otherwise its name; at most eight letters, digits and dots, or
/// `?`.
pub fn client_short(subver: &str) -> String {
    let parts: Vec<&str> = subver.trim_matches('/').split('/').collect();
    let first = parts.first().copied().unwrap_or_default();
    let (name, version) = first.split_once(':').unwrap_or((first, ""));
    let short = if name == "Satoshi" {
        let knots = parts.iter().any(|part| part.starts_with("Knots"));
        let release: Vec<&str> = version.split('.').take(2).collect();
        format!("{}{}", if knots { "K" } else { "" }, release.join("."))
    } else {
        name.to_owned()
    };
    let short: String = short.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '.').take(8).collect();
    if short.is_empty() { "?".to_owned() } else { short }
}

/// A network in three letters, for the overview's star: `ip4`, `ip6`, `tor`, `i2p`, `cjd`.
pub fn network_short(network: &str) -> &'static str {
    match network {
        "ipv4" => "ip4",
        "ipv6" => "ip6",
        "onion" => "tor",
        "i2p" => "i2p",
        "cjdns" => "cjd",
        "not_publicly_routable" => "loc",
        _ => "?",
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// A peer with the fields the summary reads, the rest zero or empty.
    fn peer(connection_type: &str, transport: &str, subver: &str) -> PeerInfo {
        let mut value: Value = serde_json::from_str::<Value>(include_str!(
            "../../tests/fixtures/core/getpeerinfo.json"
        ))
        .unwrap()["result"][0]
            .clone();
        value["connection_type"] = json!(connection_type);
        value["inbound"] = json!(connection_type == "inbound");
        value["transport_protocol_type"] = json!(transport);
        value["subver"] = json!(subver);
        serde_json::from_value(value).unwrap()
    }

    /// The original's `test_summary` (`test_missing_fields_from_older_nodes` doesn't apply: Core 31+
    /// always sends these fields, and a peer without them is refused when the response is read).
    #[test]
    fn summary() {
        let peers = [
            peer("outbound-full-relay", "v2", "/Satoshi:31.1.0/"),
            peer("outbound-full-relay", "v2", "/Satoshi:31.1.0/"),
            peer("block-relay-only", "v1", "/Satoshi:30.2.0/"),
            peer("inbound", "v2", "/Knots:29/"),
            peer("inbound", "v1", ""),
        ];
        let summary = summarize(&peers);
        assert_eq!(summary.outbound_types, [("full".to_owned(), 2), ("block".to_owned(), 1)]);
        assert_eq!(summary.v2, 3);
        assert_eq!(summary.clients[0], ("Satoshi:31.1.0".to_owned(), 2));
        assert!(summary.clients.contains(&("?".to_owned(), 1)));
    }

    /// Peer `id` of `connection_type` with these byte counters.
    fn counted(id: u64, connection_type: &str, received: u64, sent: u64) -> PeerInfo {
        let mut peer = peer(connection_type, "v2", "/Satoshi:31.0.0/");
        peer.id = id;
        peer.bytesrecv = received;
        peer.bytessent = sent;
        peer
    }

    /// Traffic is the change between reads over the time between them; a peer keeps its history
    /// while it stays connected and loses it when it goes.
    #[test]
    fn traffic() {
        let mut list = PeerList::default();
        list.update(vec![counted(1, "outbound-full-relay", 1000, 100)], 0.0, 100);
        assert!(list.traffic(1).is_some_and(Traffic::is_empty));
        list.update(vec![counted(1, "outbound-full-relay", 5000, 300)], 4.0, 104);
        assert_eq!(list.traffic(1).unwrap().received().series(4.0, 10, 4.0), [1000.0]);
        assert_eq!(list.traffic(1).unwrap().sent().series(4.0, 10, 4.0), [50.0]);
        // A counter that went back (it shouldn't) counts as nothing, not as a huge rate.
        list.update(vec![counted(1, "outbound-full-relay", 4000, 700)], 8.0, 108);
        assert_eq!(list.traffic(1).unwrap().received().series(4.0, 10, 8.0), [1000.0, 0.0]);
        // Bounded.
        for i in 0..TRAFFIC_SAMPLES as u64 {
            list.update(vec![counted(1, "outbound-full-relay", 4000 + i, 700)], 12.0 + i as f64, 112 + i);
        }
        assert_eq!(list.traffic(1).unwrap().len(), TRAFFIC_SAMPLES);
        list.update(vec![counted(2, "inbound", 0, 0)], 1000.0, 1100);
        assert!(list.traffic(1).is_none());
        assert_eq!(list.peers().len(), 1);
    }

    /// Peers that appear and go between reads are events, connections first; the first read finds none.
    #[test]
    fn connections() {
        let mut list = PeerList::default();
        let first = list.update(vec![counted(1, "outbound-full-relay", 0, 0), counted(2, "inbound", 0, 0)], 0.0, 100);
        assert!(first.is_empty());
        let found = list.update(vec![counted(2, "inbound", 0, 0), counted(3, "feeler", 0, 0)], 4.0, 104);
        let events: Vec<(u64, bool, &str)> = found.iter().map(|e| (e.id, e.connected, e.connection_type)).collect();
        assert_eq!(events, [(3, true, "feeler"), (1, false, "full")]);
        assert!(found.iter().all(|e| e.time == 104 && e.v2));
    }

    /// Events keep a fixed word for the type and the network, whatever the node sent, and the list
    /// shares its peers rather than copying them.
    #[test]
    fn events_stay_small() {
        let mut list = PeerList::default();
        list.update(vec![counted(1, "inbound", 0, 0)], 0.0, 100);
        // Past what is read from a node, set by hand.
        let mut huge = counted(2, "inbound", 0, 0);
        huge.connection_type = "x".repeat(100_000);
        huge.network = "y".repeat(100_000);
        let found = list.update(vec![huge], 4.0, 104);
        let events: Vec<(&str, &str)> = found.iter().map(|e| (e.connection_type, e.network)).collect();
        assert_eq!(events, [("?", "other"), ("in", "ipv4")]);
        let copy = list.clone();
        assert!(std::ptr::eq(copy.peers().as_ptr(), list.peers().as_ptr()));
        let bans = |until: &[u64]| {
            let bans: Vec<Banned> = until
                .iter()
                .map(|&banned_until| Banned {
                    address: "192.0.2.66/32".to_owned(),
                    ban_created: 0,
                    banned_until,
                    ban_duration: banned_until,
                    time_remaining: 0,
                })
                .collect();
            Bans::of(&bans)
        };
        assert_eq!(bans(&[]), Bans { count: 0, next_end: None });
        assert_eq!(bans(&[300, 200]), Bans { count: 2, next_end: Some(200) });
    }

    /// Only [`TRACKED_PEERS`] peers get a traffic history.
    #[test]
    fn tracked_peers() {
        let mut list = PeerList::default();
        let many: Vec<PeerInfo> = (0..TRACKED_PEERS as u64 + 5).map(|id| counted(id, "inbound", 0, 0)).collect();
        list.update(many.clone(), 0.0, 100);
        list.update(many, 4.0, 104);
        assert_eq!(list.peers().len(), TRACKED_PEERS + 5);
        assert!(list.traffic(0).is_some_and(|t| t.len() == 1));
        assert!(list.traffic(TRACKED_PEERS as u64).is_none());
    }

    /// Each sort orders as named, ties by id; `s` comes back round.
    #[test]
    fn sorting() {
        let mut a = counted(1, "inbound", 10, 900);
        let mut b = counted(2, "outbound-full-relay", 500, 5);
        let mut c = counted(3, "feeler", 50, 50);
        (a.conntime, b.conntime, c.conntime) = (300, 100, 200);
        (a.pingtime, b.pingtime, c.pingtime) = (Some(0.2), None, Some(0.05));
        let peers = [a, b, c];
        let ids = |sort| sorted(&peers, sort).iter().map(|p| p.id).collect::<Vec<_>>();
        assert_eq!(ids(Sort::Age), [2, 3, 1]);
        assert_eq!(ids(Sort::Id), [1, 2, 3]);
        assert_eq!(ids(Sort::Ping), [3, 1, 2]);
        assert_eq!(ids(Sort::Received), [2, 3, 1]);
        assert_eq!(ids(Sort::Sent), [1, 3, 2]);
        assert_eq!(ids(Sort::Kind), [2, 3, 1]);
        let mut sort = Sort::default();
        for _ in 0..6 {
            sort = sort.next();
        }
        assert_eq!(sort, Sort::Ping);
    }

    /// Hosts lose their ports, inbound Tor and I2P peers show as such, hidden addresses show
    /// nothing of them, and long names are shortened keeping what identifies them.
    #[test]
    fn addresses() {
        let mut p = counted(1, "outbound-full-relay", 0, 0);
        p.addr = "203.0.113.24:8333".to_owned();
        assert_eq!(host(&p, false), "203.0.113.24");
        assert_eq!(address(&p, false), "203.0.113.24:8333");
        assert_eq!((host(&p, true), address(&p, true)), (HIDDEN.to_owned(), HIDDEN.to_owned()));
        p.addr = "[2001:db8::17]:8333".to_owned();
        assert_eq!(host(&p, false), "2001:db8::17");
        p.addr = "2001:db8::17".to_owned();
        assert_eq!(host(&p, false), "2001:db8::17");
        p.addr = "127.0.0.1\u{1b}[2J:50011".to_owned();
        assert!(!host(&p, false).contains('\u{1b}'));
        (p.inbound, p.network) = (true, "onion".to_owned());
        assert_eq!(host(&p, false), "(inbound onion)");
        let onion = format!("{}.onion", "kx7fabcdefghijklmnopqrstuvwxyz234567abcdefghijklmnopa3qd");
        assert_eq!(fit_host(&onion, 15), "kx7f…a3qd.onion");
        // Wider, more of the name shows, the column always filled.
        assert_eq!(fit_host(&onion, 22), "kx7fabcd…nopa3qd.onion");
        for width in 15..70 {
            assert_eq!(fit_host(&onion, width).chars().count(), width.min(onion.chars().count()));
        }
        assert_eq!(fit_host("ukeuabcdefghijklmnopqrstuvwxyz234567abcdefghijklbz5q.b32.i2p", 17), "ukeu…bz5q.b32.i2p");
        assert_eq!(
            fit_host("ukeuabcdefghijklmnopqrstuvwxyz234567abcdefghijklbz5q.b32.i2p", 20),
            "ukeuab…lbz5q.b32.i2p"
        );
        assert_eq!(fit_host("198.51.100.61", 12).chars().count(), 12);
        assert_eq!(fit_host("192.0.2.1", 12), "192.0.2.1");
    }

    /// The client's name and version from its user agent.
    #[test]
    fn clients() {
        assert_eq!(client("/Satoshi:31.0.0/"), "Satoshi:31.0.0");
        assert_eq!(client_version("/Satoshi:31.0.0/"), "31.0.0");
        assert_eq!(client_version("/Satoshi:27.0.0/Knots:20240801/"), "27.0.0");
        assert_eq!((client(""), client_version("")), ("?".to_owned(), "?".to_owned()));
        assert_eq!(kind("block-relay-only"), "block");
        assert_eq!(kind_long("something-new"), "unknown type");
    }

    /// The client and the network in a few characters.
    #[test]
    fn short_names() {
        assert_eq!(client_short("/Satoshi:31.0.0/"), "31.0");
        assert_eq!(client_short("/Satoshi:29.1.0/Knots:20250903/"), "K29.1");
        assert_eq!(client_short("/btcd:0.24.2/"), "btcd");
        assert_eq!(client_short("/Very Long Client Name:1/"), "VeryLong");
        assert_eq!(client_short("/客户:1/"), "?");
        assert_eq!(client_short(""), "?");
        assert_eq!((network_short("onion"), network_short("x")), ("tor", "?"));
    }
}
