//! Where each peer sits on the overview's star, apart from the window's size: how far round and
//! how far out, both from 0 to 1. Round is a share of the star's area going clockwise from the
//! top, which the view turns into an angle for the star's shape; out is a share of the way from
//! the centre to the star's edge.
//!
//! - **Round**: a peer seen for the first time takes the middle of the widest gap between the
//!   places already taken, disconnected peers' included, and keeps it while it stays. It takes
//!   equal gaps in an order that jumps from side to side, so a few newcomers don't crowd one.
//!   Peers found together take theirs in id order. So a dot never moves round the star, and new
//!   ones spread out where there is most room.
//! - **Distance**: the connected peers ranked by their last ping, fastest nearest, those not pinged
//!   yet last; the square root of the rank spreads them evenly over the star's area.
//! - **Disconnected peers** keep their place for a minute from the last reading that found them
//!   connected, as a hollow dot; only the latest [`MOST_GONE`] do, so a node that churns through
//!   peers can't fill the star. Peers aren't read while other screens are open, so those that left
//!   meanwhile count from before, and the ones long gone don't show as just gone.
//! - **Activity**: the peers that sent a new transaction since the last reading, and the peer that
//!   sent the latest block, which stays it until another sends a newer one.
//!
//! Peer ids only grow while the node runs, so new peers below the highest id seen with none at or
//! above it and none of the earlier ones still connected, or a peer whose connection time changed,
//! mean the node restarted, or another node answers: the star starts again. One new peer below the
//! highest isn't enough on its own: two connections opened at once can join the node's list in
//! either order, and the higher one may have left by then.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use crate::rpc::types::PeerInfo;

/// How long a disconnected peer stays on the star, in seconds.
pub const GONE_FOR: u64 = 60;

/// The most disconnected peers the star keeps; the ones gone longest leave first.
pub const MOST_GONE: usize = 256;

/// A peer's connection type, as the star tells them apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// Outbound full relay.
    Full,
    /// Outbound block relay only.
    Block,
    /// Added by hand.
    Manual,
    /// Inbound.
    Inbound,
    /// Feelers, address fetches and other short-lived connections.
    Other,
}

impl Kind {
    /// The kind of a `connection_type`.
    pub fn of(connection_type: &str) -> Self {
        match connection_type {
            "outbound-full-relay" => Self::Full,
            "block-relay-only" => Self::Block,
            "manual" => Self::Manual,
            "inbound" => Self::Inbound,
            _ => Self::Other,
        }
    }
}

/// A peer on the star.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    /// How far round the star, from 0 to 1, clockwise from the top: a share of its area.
    pub around: f64,
    /// The distance from the centre, from 0 to 1 of the way to the star's edge.
    pub distance: f64,
    /// The connection type.
    pub kind: Kind,
    /// When it connected, seconds since 1970.
    pub since: u64,
    /// When it was found disconnected, seconds since 1970.
    pub gone: Option<u64>,
}

/// The star's peers, connected and recently disconnected.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Star {
    /// Each peer by id.
    points: BTreeMap<u64, Point>,
    /// The peers that sent a new transaction since the last reading.
    sent_tx: BTreeSet<u64>,
    /// The peer that sent the latest block, and when.
    block: Option<(u64, u64)>,
    /// The highest id seen.
    highest: Option<u64>,
    /// When the last reading was made, seconds since 1970.
    read_at: Option<u64>,
    /// Which reading this is, unique among every star's readings; 0 before the first.
    generation: u64,
}

/// The last generation given to a star's reading.
static GENERATIONS: AtomicU64 = AtomicU64::new(0);

impl Star {
    /// Each peer by id, connected and recently disconnected.
    pub fn points(&self) -> &BTreeMap<u64, Point> {
        &self.points
    }

    /// Whether peer `id` sent a new transaction since the last reading.
    pub fn sent_tx(&self, id: u64) -> bool {
        self.sent_tx.contains(&id)
    }

    /// The peer that sent the latest block.
    pub fn block_peer(&self) -> Option<u64> {
        self.block.map(|(id, _)| id)
    }

    /// Which reading the star shows: every reading of every star gets its own, so a star that
    /// shows the same generation as before shows the same reading.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Takes a new reading, `current`, made `unix` seconds since 1970, after `previous`.
    pub fn update(&mut self, previous: &[PeerInfo], current: &[PeerInfo], unix: u64) {
        // A restarted node keeps none of its connections: one still there, same id and connection
        // time, means the node ran on.
        let continues = current.iter().any(|p| self.points.get(&p.id).is_some_and(|point| point.since == p.conntime));
        let all_below = self.highest.is_some_and(|highest| current.iter().all(|p| p.id < highest));
        let restarted = current.iter().any(|p| match self.points.get(&p.id) {
            Some(point) => point.since != p.conntime,
            None => all_below && !continues,
        });
        if restarted {
            *self = Self::default();
        }
        self.generation = GENERATIONS.fetch_add(1, AtomicOrdering::Relaxed).wrapping_add(1);
        let before: BTreeMap<u64, u64> =
            if restarted { BTreeMap::new() } else { previous.iter().map(|p| (p.id, p.last_transaction)).collect() };
        self.sent_tx = current
            .iter()
            .filter(|p| before.get(&p.id).is_some_and(|&then| p.last_transaction > then))
            .map(|p| p.id)
            .collect();
        // The latest block's sender, unless an earlier one is still the latest.
        if let Some(newest) = current.iter().filter(|p| p.last_block > 0).max_by_key(|p| (p.last_block, p.id))
            && self.block.is_none_or(|(_, at)| newest.last_block > at)
        {
            self.block = Some((newest.id, newest.last_block));
        }
        let connected: BTreeSet<u64> = current.iter().map(|p| p.id).collect();
        // Gone since the last reading that found it connected.
        let last_seen = self.read_at.unwrap_or(unix);
        for (id, point) in &mut self.points {
            if connected.contains(id) {
                point.gone = None;
            } else if point.gone.is_none() {
                point.gone = Some(last_seen);
            }
        }
        self.points.retain(|_, point| point.gone.is_none_or(|gone| unix.saturating_sub(gone) <= GONE_FOR));
        self.keep_latest_gone();
        let mut arrived: Vec<&PeerInfo> = current.iter().filter(|p| !self.points.contains_key(&p.id)).collect();
        arrived.sort_by_key(|p| p.id);
        if !arrived.is_empty() {
            let mut gaps = Gaps::new(self.points.values().map(|p| p.around));
            for peer in arrived {
                let point = Point {
                    around: gaps.take(),
                    distance: 1.0,
                    kind: Kind::of(&peer.connection_type),
                    since: peer.conntime,
                    gone: None,
                };
                self.points.insert(peer.id, point);
            }
        }
        self.highest = self.highest.max(current.iter().map(|p| p.id).max());
        self.read_at = Some(unix);
        self.rank(current);
    }

    /// Drops the disconnected peers past the latest [`MOST_GONE`], those gone longest first.
    fn keep_latest_gone(&mut self) {
        let mut gone: Vec<(u64, u64)> = self.points.iter().filter_map(|(&id, p)| p.gone.map(|at| (at, id))).collect();
        if gone.len() <= MOST_GONE {
            return;
        }
        gone.sort_unstable();
        for (_, id) in gone.iter().take(gone.len().saturating_sub(MOST_GONE)) {
            self.points.remove(id);
        }
    }

    /// Sets the connected peers' distances by their last ping.
    fn rank(&mut self, current: &[PeerInfo]) {
        let mut order: Vec<(Option<f64>, u64)> = current.iter().map(|p| (p.pingtime, p.id)).collect();
        order.sort_by(|a, b| match (a.0, b.0) {
            (Some(x), Some(y)) => x.total_cmp(&y).then(a.1.cmp(&b.1)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => a.1.cmp(&b.1),
        });
        #[expect(clippy::cast_precision_loss, reason = "a count of peers, far below 2^52")]
        let n = order.len().max(1) as f64;
        for (rank, (_, id)) in order.iter().enumerate() {
            if let Some(point) = self.points.get_mut(id) {
                #[expect(clippy::cast_precision_loss, reason = "a rank among the peers, far below 2^52")]
                let rank = rank as f64;
                point.distance = ((rank + 0.5) / n).sqrt();
            }
        }
    }
}

/// A gap between two places taken round the star: from `start` for `length`.
#[derive(Clone, Copy, Debug)]
struct Gap {
    /// Where it starts; the gap round past the last place starts at it, and may end past 1.
    start: f64,
    /// How long it is.
    length: f64,
}

impl Ord for Gap {
    /// Longer gaps first; equal ones by [`turn_order`] of their start, the lowest first.
    fn cmp(&self, other: &Self) -> Ordering {
        self.length.total_cmp(&other.length).then_with(|| turn_order(other.start).cmp(&turn_order(self.start)))
    }
}

/// The place of `start`, from 0 to 1, in the order that keeps each far from the ones before: its bits
/// read backwards, which puts 0 first, then 1/2, 1/4, 3/4, 1/8, 5/8 and so on, the van der Corput
/// sequence.
fn turn_order(start: f64) -> u64 {
    // From 1 to 2 every number has the same exponent, and the bits after it are the fraction's.
    ((start + 1.0).to_bits() << 12).reverse_bits()
}

impl PartialOrd for Gap {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Gap {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Gap {}

/// The gaps between taken places, widest first, for giving new peers theirs one after another.
struct Gaps {
    /// The gaps; empty while no place is taken.
    heap: BinaryHeap<Gap>,
}

impl Gaps {
    /// The gaps between the `taken` places, each to the next and the last round to the first.
    fn new(taken: impl Iterator<Item = f64>) -> Self {
        let mut places: Vec<f64> = taken.collect();
        places.sort_by(f64::total_cmp);
        let first = places.first().copied().unwrap_or(0.0);
        let heap = places
            .iter()
            .enumerate()
            .map(|(i, &a)| Gap { start: a, length: places.get(i + 1).copied().unwrap_or(first + 1.0) - a })
            .collect();
        Self { heap }
    }

    /// Takes the middle of the widest gap, which leaves its two halves; 0 when no place is taken.
    fn take(&mut self) -> f64 {
        let Some(gap) = self.heap.pop() else {
            self.heap.push(Gap { start: 0.0, length: 1.0 });
            return 0.0;
        };
        let half = gap.length / 2.0;
        let middle = (gap.start + half).rem_euclid(1.0);
        self.heap.push(Gap { start: gap.start, length: half });
        self.heap.push(Gap { start: middle, length: half });
        middle
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// Peer `id` of `connection_type`, with its last ping, transaction and block; the rest from a
    /// real `getpeerinfo`.
    fn peer(id: u64, connection_type: &str, ping: Option<f64>, tx: u64, block: u64) -> PeerInfo {
        let mut value: Value = serde_json::from_str::<Value>(include_str!(
            "../../tests/fixtures/core/getpeerinfo.json"
        ))
        .unwrap()["result"][0]
            .clone();
        value["id"] = json!(id);
        value["connection_type"] = json!(connection_type);
        value["inbound"] = json!(connection_type == "inbound");
        value["pingtime"] = json!(ping);
        value["last_transaction"] = json!(tx);
        value["last_block"] = json!(block);
        serde_json::from_value(value).unwrap()
    }

    /// The first reading spreads the peers evenly round the star, in id order.
    #[test]
    fn places_spread() {
        let mut star = Star::default();
        let peers: Vec<_> = (1..=4).map(|id| peer(id, "outbound-full-relay", Some(0.1), 0, 0)).collect();
        star.update(&[], &peers, 5000);
        let places: Vec<f64> = star.points().values().map(|p| p.around).collect();
        assert_eq!(places, vec![0.0, 0.5, 0.25, 0.75]);
        // A newcomer takes the middle of the widest gap, and the others keep theirs.
        let mut more = peers.clone();
        more.push(peer(9, "inbound", None, 0, 0));
        star.update(&peers, &more, 5002);
        assert_eq!(star.points()[&9].around, 0.125);
        assert_eq!(star.points()[&2].around, 0.5);
    }

    /// Of equal gaps the next filled is far from the last, on the other side of the star first,
    /// also where the gaps go round past the top with no place there.
    #[test]
    fn equal_gaps_alternate() {
        let places = |taken: &[f64]| {
            let mut gaps = Gaps::new(taken.iter().copied());
            (0..7).map(|_| gaps.take()).collect::<Vec<f64>>()
        };
        assert_eq!(places(&[0.0]), [0.5, 0.25, 0.75, 0.125, 0.625, 0.375, 0.875]);
        assert_eq!(places(&[0.75]), [0.25, 0.5, 0.0, 0.125, 0.625, 0.375, 0.875]);
    }

    /// Every reading of every star has its own generation, even one that changes nothing; a star
    /// not read yet has 0.
    #[test]
    fn generations() {
        let (mut one, mut other) = (Star::default(), Star::default());
        assert_eq!((one.generation(), other.generation()), (0, 0));
        let peers = vec![peer(1, "inbound", Some(0.1), 0, 0)];
        one.update(&[], &peers, 5000);
        other.update(&[], &peers, 5000);
        let first = one.generation();
        assert!(first != 0 && other.generation() != first);
        one.update(&peers, &peers, 5000);
        assert!(one.generation() != first && one.generation() != other.generation());
        // Also when the star starts again after the node did.
        let before = one.generation();
        one.update(&peers, &[peer(0, "inbound", Some(0.1), 0, 0)], 5010);
        assert_eq!(one.points().keys().copied().collect::<Vec<_>>(), [0]);
        assert!(one.generation() > before);
    }

    /// Distance follows the ping, unknown pings last.
    #[test]
    fn distance_by_ping() {
        let mut star = Star::default();
        let peers = vec![
            peer(1, "outbound-full-relay", Some(0.9), 0, 0),
            peer(2, "outbound-full-relay", None, 0, 0),
            peer(3, "inbound", Some(0.1), 0, 0),
            peer(4, "inbound", Some(0.5), 0, 0),
        ];
        star.update(&[], &peers, 5000);
        let distance = |id| star.points()[&id].distance;
        assert!(distance(3) < distance(4) && distance(4) < distance(1) && distance(1) < distance(2));
        assert_eq!(distance(3), (0.5_f64 / 4.0).sqrt());
    }

    /// Disconnected peers stay a minute from when they were last seen, keeping their place; a
    /// newcomer avoids them.
    #[test]
    fn gone_peers() {
        let mut star = Star::default();
        let two = vec![peer(1, "inbound", None, 0, 0), peer(2, "inbound", None, 0, 0)];
        star.update(&[], &two, 5000);
        let one = vec![peer(1, "inbound", None, 0, 0)];
        star.update(&two, &one, 5004);
        assert_eq!(star.points()[&2].gone, Some(5000));
        let mut again = one.clone();
        again.push(peer(3, "feeler", None, 0, 0));
        star.update(&one, &again, 5006);
        assert_eq!(star.points()[&3].around, 0.25);
        assert_eq!(star.points()[&3].kind, Kind::Other);
        star.update(&again, &again, 5060);
        assert!(star.points().contains_key(&2));
        star.update(&again, &again, 5061);
        assert!(!star.points().contains_key(&2));
    }

    /// Back after a long while on screens that don't read peers: those that left meanwhile count
    /// from the last reading that saw them, so the ones long gone don't show.
    #[test]
    fn gone_while_not_read() {
        let mut star = Star::default();
        let two = vec![peer(1, "inbound", None, 0, 0), peer(2, "inbound", None, 0, 0)];
        star.update(&[], &two, 5000);
        let one = vec![peer(1, "inbound", None, 0, 0)];
        star.update(&two, &one, 5000 + GONE_FOR + 300);
        assert!(!star.points().contains_key(&2));
        assert!(star.points().contains_key(&1));
    }

    /// New transactions since the last reading, and the latest block's sender until a newer block.
    #[test]
    fn activity() {
        let mut star = Star::default();
        let first = vec![peer(1, "outbound-full-relay", None, 100, 50), peer(2, "inbound", None, 100, 0)];
        star.update(&[], &first, 5000);
        assert!(!star.sent_tx(1));
        assert_eq!(star.block_peer(), Some(1));
        let second = vec![peer(1, "outbound-full-relay", None, 100, 50), peer(2, "inbound", None, 140, 0)];
        star.update(&first, &second, 5004);
        assert!(star.sent_tx(2) && !star.sent_tx(1));
        // The sender leaves: it is still the latest block's.
        let third = vec![peer(2, "inbound", None, 140, 0)];
        star.update(&second, &third, 5008);
        assert_eq!(star.block_peer(), Some(1));
        let fourth = vec![peer(2, "inbound", None, 140, 60)];
        star.update(&third, &fourth, 5012);
        assert_eq!(star.block_peer(), Some(2));
    }

    /// A newcomer with an id below one seen: the node restarted, and the star starts again.
    #[test]
    fn restart() {
        let mut star = Star::default();
        let before = vec![peer(40, "inbound", None, 0, 0), peer(41, "inbound", None, 0, 0)];
        star.update(&[], &before, 5000);
        let after = vec![peer(0, "outbound-full-relay", None, 0, 0)];
        star.update(&before, &after, 5100);
        assert_eq!(star.points().keys().copied().collect::<Vec<_>>(), vec![0]);
        assert_eq!(star.points()[&0].around, 0.0);
    }

    /// A new peer below the highest id, with a higher one still connected: two connections that
    /// joined the node's list out of order, not a restart. Angles, the block's sender and gone
    /// peers are kept.
    #[test]
    fn out_of_order_ids() {
        let mut star = Star::default();
        let first =
            vec![peer(40, "inbound", None, 0, 7), peer(41, "inbound", None, 0, 0), peer(43, "inbound", None, 0, 0)];
        star.update(&[], &first, 5000);
        let second = vec![peer(40, "inbound", None, 0, 7), peer(43, "inbound", None, 0, 0)];
        star.update(&first, &second, 5004);
        let places: Vec<f64> = [40, 41, 43].iter().map(|id| star.points()[id].around).collect();
        let mut third = second.clone();
        third.push(peer(42, "outbound-full-relay", None, 0, 0));
        star.update(&second, &third, 5008);
        assert_eq!([40, 41, 43].map(|id| star.points()[&id].around).to_vec(), places);
        assert_eq!(star.points()[&41].gone, Some(5000));
        assert!(star.points().contains_key(&42));
        assert_eq!(star.block_peer(), Some(40));
    }

    /// The same, with the highest peer gone by the reading that finds the lower newcomer: a peer
    /// still connected since before says the node ran on.
    #[test]
    fn out_of_order_after_the_highest_left() {
        let mut star = Star::default();
        let first =
            vec![peer(40, "inbound", None, 0, 7), peer(41, "inbound", None, 0, 0), peer(43, "inbound", None, 0, 0)];
        star.update(&[], &first, 5000);
        let places: Vec<f64> = [40, 41, 43].iter().map(|id| star.points()[id].around).collect();
        let second = vec![peer(40, "inbound", None, 0, 0), peer(42, "outbound-full-relay", None, 0, 0)];
        star.update(&first, &second, 5004);
        assert_eq!([40, 41, 43].map(|id| star.points()[&id].around).to_vec(), places);
        assert_eq!((star.points()[&41].gone, star.points()[&43].gone), (Some(5000), Some(5000)));
        assert_eq!(star.block_peer(), Some(40));
    }

    /// `peer` connected at `conntime`.
    fn since(mut peer: PeerInfo, conntime: u64) -> PeerInfo {
        peer.conntime = conntime;
        peer
    }

    /// A node restarted soon after its start reuses ids: a peer whose connection time changed means
    /// the star starts again, with the new peers' types and ages.
    #[test]
    fn restart_reusing_ids() {
        let mut star = Star::default();
        let before: Vec<_> = (0..10).map(|id| since(peer(id, "inbound", None, 0, 0), 1000)).collect();
        star.update(&[], &before, 5000);
        let after: Vec<_> = (0..6).map(|id| since(peer(id, "outbound-full-relay", None, 0, 0), 2000)).collect();
        star.update(&before, &after, 5100);
        assert_eq!(star.points().keys().copied().collect::<Vec<_>>(), vec![0, 1, 2, 3, 4, 5]);
        assert!(star.points().values().all(|p| p.kind == Kind::Full && p.since == 2000 && p.gone.is_none()));
    }

    /// A peer missing from one reading and back in the next is connected again, not gone.
    #[test]
    fn back_again() {
        let mut star = Star::default();
        let two = vec![peer(1, "inbound", None, 0, 0), peer(2, "inbound", None, 0, 0)];
        star.update(&[], &two, 5000);
        let one = vec![peer(1, "inbound", None, 0, 0)];
        star.update(&two, &one, 5004);
        star.update(&one, &two, 5008);
        assert_eq!(star.points()[&2].gone, None);
        assert_eq!(star.points()[&2].around, 0.5);
    }

    /// A node that answers every reading with new peers can't grow the star past the connected
    /// peers and the latest [`MOST_GONE`] gone.
    #[test]
    fn churn_is_bounded() {
        let mut star = Star::default();
        let template = peer(0, "inbound", None, 0, 0);
        let mut previous = Vec::new();
        for reading in 0..10_u64 {
            let current: Vec<_> = (0..500).map(|i| PeerInfo { id: reading * 1000 + i, ..template.clone() }).collect();
            star.update(&previous, &current, 5000 + reading * 4);
            assert!(star.points().len() <= current.len() + MOST_GONE);
            previous = current;
        }
        assert_eq!(star.points().values().filter(|p| p.gone.is_some()).count(), MOST_GONE);
        // The ones kept are the latest gone.
        assert!(star.points().keys().all(|&id| id >= 8000));
    }
}
