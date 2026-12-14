//! The session's histories of the node, built from the readings as they arrive: the traffic, the
//! mempool and the connections over time, and each peer's traffic. The collector sends the latest
//! values with when they were read; a point is added only for a reading newer than the last one
//! taken, so an update sent by another read adds nothing, and one the UI missed leaves a longer
//! interval rather than a wrong rate.

use std::collections::BTreeMap;

use crate::collector::{Overview, ReadAt};
use crate::model::history::History;
use crate::model::peers::{PeerList, TRACKED_PEERS, Traffic};
use crate::model::rates::TrafficRate;

/// The histories the graphs draw, and what turns counters into rates.
#[derive(Debug, Default)]
pub struct Histories {
    /// Bytes per second received.
    pub download: History,
    /// Bytes per second sent.
    pub upload: History,
    /// Transactions in the mempool.
    pub mempool_txs: History,
    /// Connected peers.
    pub peers: History,
    /// The mempool's virtual size, bytes.
    pub mempool_vbytes: History,
    /// The mempool's minimum fee, sat/vB.
    pub min_fee: History,
    /// The node's traffic counters over a short window.
    totals: TrafficRate,
    /// Bytes per second received and sent, once two readings are apart.
    rates: Option<(f64, f64)>,
    /// When the readings last taken were made.
    taken: ReadAt,
    /// When the peer list last taken was read.
    peers_at: Option<f64>,
    /// Each peer's byte counters in the peer list last taken, received and sent.
    counters: BTreeMap<u64, (u64, u64)>,
    /// Each peer's traffic, by id, for up to [`TRACKED_PEERS`] peers.
    traffic: BTreeMap<u64, Traffic>,
}

/// The time of a reading made at `at`, if it is newer than the last taken, made at `last`.
fn newer(at: Option<f64>, last: Option<f64>) -> Option<f64> {
    at.filter(|&at| last.is_none_or(|last| at > last))
}

impl Histories {
    /// Takes the readings in `overview` that are newer than those already taken.
    pub fn take(&mut self, overview: &Overview) {
        if let (Some(at), Some(mempool)) = (newer(overview.read_at.mempool, self.taken.mempool), &overview.mempool) {
            self.mempool_txs.push(at, mempool.size as f64);
            self.mempool_vbytes.push(at, mempool.bytes as f64);
            self.min_fee.push(at, mempool.mempoolminfee * 1e5);
            self.taken.mempool = Some(at);
        }
        if let (Some(at), Some(totals)) = (newer(overview.read_at.totals, self.taken.totals), overview.traffic) {
            self.totals.add(at, totals.received, totals.sent);
            self.rates = self.totals.rates();
            let (down, up) = self.rates.unwrap_or((0.0, 0.0));
            self.download.push(at, down);
            self.upload.push(at, up);
            self.taken.totals = Some(at);
        }
        if let (Some(at), Some(network)) = (newer(overview.read_at.network, self.taken.network), &overview.network) {
            self.peers.push(at, f64::from(network.connections));
            self.taken.network = Some(at);
        }
        self.take_peers(&overview.peer_list);
    }

    /// Each peer's traffic since the peer list last taken, if `list` is newer: a peer keeps its
    /// history while it stays connected and loses it when it goes. A counter that went back, as
    /// when the node restarted, gives no rate for that interval.
    fn take_peers(&mut self, list: &PeerList) {
        let Some(at) = newer(list.read_at(), self.peers_at) else { return };
        let elapsed = self.peers_at.map(|then| at - then);
        let mut traffic = BTreeMap::new();
        for peer in list.peers() {
            let Some(&(received, sent)) = self.counters.get(&peer.id) else {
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
            if let (Some(dt), Some(down), Some(up)) =
                (elapsed, peer.bytesrecv.checked_sub(received), peer.bytessent.checked_sub(sent))
            {
                history.push(at, down as f64 / dt, up as f64 / dt);
            }
            traffic.insert(peer.id, history);
        }
        self.counters = list.peers().iter().map(|p| (p.id, (p.bytesrecv, p.bytessent))).collect();
        self.traffic = traffic;
        self.peers_at = Some(at);
    }

    /// The node's bytes per second received and sent, once two readings are apart.
    pub fn rates(&self) -> Option<(f64, f64)> {
        self.rates
    }

    /// Peer `id`'s traffic, once it has been read twice.
    pub fn traffic(&self, id: u64) -> Option<&Traffic> {
        self.traffic.get(&id)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use super::*;
    use crate::collector::{Collector, Traffic as Totals};
    use crate::model::peers::TRAFFIC_SAMPLES;
    use crate::rpc::sim::SimulatedNode;
    use crate::rpc::types::PeerInfo;
    use crate::ui::app::Screen;

    /// Peer `id` with these byte counters.
    fn counted(id: u64, received: u64, sent: u64) -> PeerInfo {
        let text = include_str!("../../tests/fixtures/core/getpeerinfo.json");
        let mut value: serde_json::Value =
            serde_json::from_str::<serde_json::Value>(text).unwrap()["result"][0].clone();
        value["id"] = serde_json::json!(id);
        value["bytesrecv"] = serde_json::json!(received);
        value["bytessent"] = serde_json::json!(sent);
        serde_json::from_value(value).unwrap()
    }

    /// An overview whose peer list was read at `at` with `peers`, after `list`.
    fn peers_read(list: &mut PeerList, peers: Vec<PeerInfo>, at: f64) -> Overview {
        list.update(peers, at, 1000);
        Overview { peer_list: Arc::new(list.clone()), ..Overview::default() }
    }

    /// A peer's traffic is the change between reads over the time between them; it keeps its
    /// history while it stays connected, bounded, and loses it when it goes. A counter that went
    /// back gives no rate for that interval.
    #[test]
    fn peer_traffic() {
        let (mut histories, mut list) = (Histories::default(), PeerList::default());
        histories.take(&peers_read(&mut list, vec![counted(1, 1000, 100)], 0.0));
        assert!(histories.traffic(1).is_some_and(Traffic::is_empty));
        histories.take(&peers_read(&mut list, vec![counted(1, 5000, 300)], 4.0));
        assert_eq!(histories.traffic(1).unwrap().received().series(4.0, 10, 4.0), [1000.0]);
        assert_eq!(histories.traffic(1).unwrap().sent().series(4.0, 10, 4.0), [50.0]);
        histories.take(&peers_read(&mut list, vec![counted(1, 4000, 700)], 8.0));
        assert_eq!(histories.traffic(1).unwrap().len(), 1);
        // Counted again from the counters that went back.
        histories.take(&peers_read(&mut list, vec![counted(1, 8000, 700)], 12.0));
        assert_eq!(histories.traffic(1).unwrap().received().last(), Some(1000.0));
        for i in 0..TRAFFIC_SAMPLES as u64 {
            histories.take(&peers_read(&mut list, vec![counted(1, 8000 + i, 700)], 16.0 + i as f64));
        }
        assert_eq!(histories.traffic(1).unwrap().len(), TRAFFIC_SAMPLES);
        histories.take(&peers_read(&mut list, vec![counted(2, 0, 0)], 1000.0));
        assert!(histories.traffic(1).is_none() && histories.traffic(2).is_some());
    }

    /// A peer list the UI missed leaves a longer interval and the right rate; the same list taken
    /// again, as every update carries it, adds nothing.
    #[test]
    fn missed_and_repeated_lists() {
        let (mut histories, mut list) = (Histories::default(), PeerList::default());
        histories.take(&peers_read(&mut list, vec![counted(1, 1000, 0)], 0.0));
        let _missed = peers_read(&mut list, vec![counted(1, 5000, 0)], 4.0);
        let later = peers_read(&mut list, vec![counted(1, 9000, 0)], 8.0);
        histories.take(&later);
        histories.take(&later);
        let traffic = histories.traffic(1).unwrap();
        assert_eq!((traffic.len(), traffic.received().last()), (1, Some(1000.0)));
    }

    /// Only [`TRACKED_PEERS`] peers get a traffic history.
    #[test]
    fn tracked_peers() {
        let (mut histories, mut list) = (Histories::default(), PeerList::default());
        let many: Vec<PeerInfo> = (0..TRACKED_PEERS as u64 + 5).map(|id| counted(id, 0, 0)).collect();
        histories.take(&peers_read(&mut list, many.clone(), 0.0));
        histories.take(&peers_read(&mut list, many, 4.0));
        assert!(histories.traffic(0).is_some_and(|t| t.len() == 1));
        assert!(histories.traffic(TRACKED_PEERS as u64).is_none());
    }

    /// The node's traffic, mempool and connections each add a point for a newer reading only; a
    /// missed reading leaves the rate right; totals that went back, as when the node restarted,
    /// start the rate over.
    #[test]
    fn node_histories() {
        let mut histories = Histories::default();
        let reading = |at: f64, received: u64| Overview {
            traffic: Some(Totals { received, sent: 0 }),
            read_at: ReadAt { totals: Some(at), ..ReadAt::default() },
            ..Overview::default()
        };
        histories.take(&reading(0.0, 1000));
        assert_eq!((histories.download.len(), histories.rates()), (1, None));
        histories.take(&reading(0.0, 1000));
        assert_eq!(histories.download.len(), 1);
        // The reading at 2 s was missed.
        histories.take(&reading(4.0, 9000));
        assert_eq!(histories.rates(), Some((2000.0, 0.0)));
        assert_eq!((histories.download.len(), histories.download.last()), (2, Some(2000.0)));
        histories.take(&reading(6.0, 500));
        assert_eq!((histories.rates(), histories.download.last()), (None, Some(0.0)));
        assert!(histories.mempool_txs.is_empty() && histories.peers.is_empty());
    }

    /// The mempool and the connections add a point for a newer reading only, whatever else the
    /// update carries.
    #[test]
    fn mempool_and_connections() {
        let fixture = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap()["result"].clone();
        let mempool = serde_json::from_value(fixture(include_str!("../../tests/fixtures/core/getmempoolinfo.json")));
        let network = serde_json::from_value(fixture(include_str!("../../tests/fixtures/core/getnetworkinfo.json")));
        let (mempool, network) = (mempool.unwrap(), network.unwrap());
        let reading = |mempool_at: f64, network_at: f64| Overview {
            mempool: Some(Clone::clone(&mempool)),
            network: Some(Clone::clone(&network)),
            read_at: ReadAt { mempool: Some(mempool_at), network: Some(network_at), ..ReadAt::default() },
            ..Overview::default()
        };
        let mut histories = Histories::default();
        let lengths = |h: &Histories| [h.mempool_txs.len(), h.mempool_vbytes.len(), h.min_fee.len(), h.peers.len()];
        histories.take(&reading(0.0, 0.0));
        histories.take(&reading(0.0, 0.0));
        assert_eq!(lengths(&histories), [1, 1, 1, 1]);
        histories.take(&reading(2.0, 0.0));
        assert_eq!(lengths(&histories), [2, 2, 2, 1]);
        histories.take(&reading(2.0, 4.0));
        histories.take(&reading(2.0, 4.0));
        assert_eq!(lengths(&histories), [2, 2, 2, 2]);
        assert!(histories.download.is_empty());
    }

    /// Fed by the collector on the Peers screen, as the app is: every history grows with its
    /// reads, and each peer's traffic with the peer list.
    #[test]
    fn from_the_collector() {
        let start = 1_800_000_000;
        let clock = Arc::new(AtomicU64::new(start + 3 * 3600));
        let read = Arc::clone(&clock);
        let mut collector = Collector::new(SimulatedNode::new(start, Arc::new(move || read.load(Ordering::SeqCst))));
        collector.show(Screen::Peers, Duration::ZERO);
        let mut histories = Histories::default();
        for second in 0..150 {
            clock.fetch_add(1, Ordering::SeqCst);
            collector.step(Duration::from_secs(second), clock.load(Ordering::SeqCst));
            histories.take(collector.overview());
        }
        assert_eq!((histories.download.len(), histories.mempool_txs.len()), (75, 75));
        assert!(histories.rates().is_some() && histories.peers.len() > 30);
        let first = collector.overview().peer_list.peers().first().unwrap().id;
        assert!(
            histories
                .traffic(first)
                .is_some_and(|t| t.len() > 30 && t.received().series(1.0, 1000, 0.0).iter().all(|&r| r > 0.0))
        );
    }
}
