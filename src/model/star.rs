//! Where each peer sits on the overview's star, apart from the window's size: an angle and a
//! distance from the centre, both from 0 to 1 of a turn and of the radius.
//!
//! - **Angle**: a peer seen for the first time takes the middle of the widest gap between the angles
//!   already taken, disconnected peers' included, and keeps it while it stays. Peers found together
//!   take theirs in id order. So a dot never moves round the circle, and new ones spread out.
//! - **Distance**: the connected peers ranked by their last ping, fastest nearest, those not pinged
//!   yet last; the square root of the rank spreads them evenly over the disc's area.
//! - **Disconnected peers** keep their place for ten minutes, as a hollow dot.
//! - **Activity**: the peers that sent a new transaction since the last reading, and the peer that
//!   sent the latest block, which stays it until another sends a newer one.
//!
//! Peer ids only grow while the node runs, so a new peer with an id lower than one already seen
//! means the node restarted, or another node answers: the star starts again.

use std::collections::{BTreeMap, BTreeSet};

use crate::rpc::types::PeerInfo;

/// How long a disconnected peer stays on the star, in seconds.
pub const GONE_FOR: u64 = 600;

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
    /// The angle, from 0 to 1 of a turn, clockwise from the top.
    pub angle: f64,
    /// The distance from the centre, from 0 to 1 of the radius.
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
}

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

    /// Takes a new reading, `current`, made `unix` seconds since 1970, after `previous`.
    pub fn update(&mut self, previous: &[PeerInfo], current: &[PeerInfo], unix: u64) {
        let restarted = current
            .iter()
            .any(|p| !self.points.contains_key(&p.id) && self.highest.is_some_and(|highest| p.id < highest));
        if restarted {
            *self = Self::default();
        }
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
        for (id, point) in &mut self.points {
            if point.gone.is_none() && !connected.contains(id) {
                point.gone = Some(unix);
            }
        }
        self.points.retain(|_, point| point.gone.is_none_or(|gone| unix.saturating_sub(gone) <= GONE_FOR));
        let mut arrived: Vec<&PeerInfo> = current.iter().filter(|p| !self.points.contains_key(&p.id)).collect();
        arrived.sort_by_key(|p| p.id);
        for peer in arrived {
            let point = Point {
                angle: widest_gap(self.points.values().map(|p| p.angle)),
                distance: 1.0,
                kind: Kind::of(&peer.connection_type),
                since: peer.conntime,
                gone: None,
            };
            self.points.insert(peer.id, point);
        }
        self.highest = self.highest.max(current.iter().map(|p| p.id).max());
        self.rank(current);
    }

    /// Sets the connected peers' distances by their last ping.
    fn rank(&mut self, current: &[PeerInfo]) {
        let mut order: Vec<(Option<f64>, u64)> = current.iter().map(|p| (p.pingtime, p.id)).collect();
        order.sort_by(|a, b| match (a.0, b.0) {
            (Some(x), Some(y)) => x.total_cmp(&y).then(a.1.cmp(&b.1)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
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

/// The middle of the widest gap between `taken` angles, in turns; 0 when none is taken.
fn widest_gap(taken: impl Iterator<Item = f64>) -> f64 {
    let mut angles: Vec<f64> = taken.collect();
    angles.sort_by(f64::total_cmp);
    let Some(&first) = angles.first() else { return 0.0 };
    // Each angle to the next, the last round to the first; the first of equal gaps wins.
    let mut best: Option<(f64, f64)> = None;
    for (i, &a) in angles.iter().enumerate() {
        let b = angles.get(i + 1).copied().unwrap_or(first + 1.0);
        if best.is_none_or(|(gap, _)| b - a > gap + 1e-9) {
            best = Some((b - a, a + (b - a) / 2.0));
        }
    }
    best.map_or(0.0, |(_, middle)| middle.rem_euclid(1.0))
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

    /// The first reading spreads the peers evenly round the circle, in id order.
    #[test]
    fn angles_spread() {
        let mut star = Star::default();
        let peers: Vec<_> = (1..=4).map(|id| peer(id, "outbound-full-relay", Some(0.1), 0, 0)).collect();
        star.update(&[], &peers, 5000);
        let angles: Vec<f64> = star.points().values().map(|p| p.angle).collect();
        assert_eq!(angles, vec![0.0, 0.5, 0.25, 0.75]);
        // A newcomer takes the middle of the widest gap, and the others keep theirs.
        let mut more = peers.clone();
        more.push(peer(9, "inbound", None, 0, 0));
        star.update(&peers, &more, 5002);
        assert_eq!(star.points()[&9].angle, 0.125);
        assert_eq!(star.points()[&2].angle, 0.5);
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

    /// Disconnected peers stay ten minutes, keeping their angle; a newcomer avoids them.
    #[test]
    fn gone_peers() {
        let mut star = Star::default();
        let two = vec![peer(1, "inbound", None, 0, 0), peer(2, "inbound", None, 0, 0)];
        star.update(&[], &two, 5000);
        let one = vec![peer(1, "inbound", None, 0, 0)];
        star.update(&two, &one, 5004);
        assert_eq!(star.points()[&2].gone, Some(5004));
        let mut again = one.clone();
        again.push(peer(3, "feeler", None, 0, 0));
        star.update(&one, &again, 5006);
        assert_eq!(star.points()[&3].angle, 0.25);
        assert_eq!(star.points()[&3].kind, Kind::Other);
        star.update(&again, &again, 5004 + GONE_FOR + 1);
        assert!(!star.points().contains_key(&2));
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
        assert_eq!(star.points()[&0].angle, 0.0);
    }
}
