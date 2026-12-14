//! Tests of the collector against the simulated node: what each screen reads, how often, and what
//! the readings make of the overview.

#![expect(clippy::unwrap_in_result, reason = "the test double fails the test on a poisoned lock")]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::*;
use crate::rpc::sim::SimulatedNode;
use crate::rpc::types::Call;

/// A node that counts every call by method.
struct Counting {
    /// The simulated node answering.
    node: SimulatedNode,
    /// Calls so far, by method.
    calls: Calls,
    /// The largest batch answered; larger ones fail, as one past the answer's limit would.
    batch_limit: usize,
    /// A method that fails, as on a busy node.
    fail: Option<&'static str>,
    /// Whether `getblockstats` answers for another block, as when the tip moves between calls.
    other_stats: bool,
    /// Whether `getblockchaininfo` says the initial download is under way.
    initial_download: bool,
}

impl Rpc for Counting {
    /// Counts, then asks the simulated node.
    fn request<C: Call>(&self, call: &C) -> Result<C::Response, RpcError> {
        *self.calls.lock().unwrap().entry(C::METHOD).or_default() += 1;
        if self.fail == Some(C::METHOD) {
            return Err(RpcError::Malformed("busy"));
        }
        let mut value = self.node.answer(C::METHOD, &call.params())?;
        if self.other_stats && C::METHOD == "getblockstats" {
            value["blockhash"] = serde_json::Value::from("0".repeat(64));
        }
        if self.initial_download && C::METHOD == "getblockchaininfo" {
            value["initialblockdownload"] = serde_json::Value::from(true);
        }
        crate::rpc::decode::<C>(value)
    }

    /// Counts each call of the batch.
    fn request_batch<C: Call>(&self, calls: &[C]) -> Result<Vec<Result<C::Response, RpcError>>, RpcError> {
        *self.calls.lock().unwrap().entry(C::METHOD).or_default() += u64::try_from(calls.len()).unwrap();
        if calls.len() > self.batch_limit {
            return Err(RpcError::Malformed("the answer is too large"));
        }
        self.node.request_batch(calls)
    }
}

/// Calls by method.
type Calls = Arc<Mutex<BTreeMap<&'static str, u64>>>;

/// A collector on a simulated node whose clock the test moves; the call counts.
fn collector() -> (Collector<Counting>, Arc<AtomicU64>, Calls) {
    let start = 1_800_000_000;
    let clock = Arc::new(AtomicU64::new(start + 3 * 3600));
    let read = Arc::clone(&clock);
    let node = SimulatedNode::new(start, Arc::new(move || read.load(Ordering::SeqCst)));
    let calls = Arc::new(Mutex::new(BTreeMap::new()));
    let rpc = Counting {
        node,
        calls: Arc::clone(&calls),
        batch_limit: usize::MAX,
        fail: None,
        other_stats: false,
        initial_download: false,
    };
    (Collector::new(rpc), clock, calls)
}

/// Runs `collector` second by second for `seconds`, moving the node's clock along.
fn run(collector: &mut Collector<Counting>, clock: &AtomicU64, from: u64, seconds: u64) {
    for s in from..from + seconds {
        clock.fetch_add(1, Ordering::SeqCst);
        collector.step(Duration::from_secs(s), clock.load(Ordering::SeqCst));
    }
}

/// The first step reads everything the overview needs.
#[test]
fn first_read() {
    let (mut collector, clock, _) = collector();
    assert!(collector.step(Duration::ZERO, clock.load(Ordering::SeqCst)));
    let overview = collector.overview();
    assert!(overview.chain.is_some() && overview.mempool.is_some() && overview.network.is_some());
    assert!(overview.peers.is_some() && !overview.diagram.is_empty());
    assert!(overview.last_block.as_ref().is_some_and(|block| !block.miner.is_empty()));
    assert!(overview.estimates.iter().any(Option::is_some) && overview.epoch.is_some());
    assert_eq!(overview.updated, Some(clock.load(Ordering::SeqCst)));
    assert!(!overview.failing);
    assert_eq!(overview.failures, 0);
}

/// The price thread ends as soon as its stop channel closes, between two fetches, rather than
/// sleeping out the five minutes with its credentials.
#[test]
fn price_thread_stops() {
    let route = crate::price::Route::Local {
        endpoint: crate::net::addr::parse_host_port("127.0.0.1:1").unwrap(),
        path: "/api/v1/prices".to_owned(),
    };
    let (updates, received) = std::sync::mpsc::sync_channel(1);
    let (stop, stopped) = std::sync::mpsc::channel();
    let (done, ended) = std::sync::mpsc::channel();
    spawn_price(route, updates, stopped, done).unwrap();
    assert!(matches!(received.recv_timeout(Duration::from_secs(10)), Ok(Update::Price(Err(_)))));
    assert_eq!(ended.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty), "still running");
    drop(stop);
    assert_eq!(ended.recv_timeout(Duration::from_secs(5)), Err(RecvTimeoutError::Disconnected));
    // Nothing runs when the route is off, and that is said at once.
    let (updates, _received) = std::sync::mpsc::sync_channel(1);
    let (_stop, stopped) = std::sync::mpsc::channel();
    let (done, ended) = std::sync::mpsc::channel();
    spawn_price(crate::price::Route::Off(crate::price::OffReason::Disabled), updates, stopped, done).unwrap();
    assert_eq!(ended.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected));
}

/// A new tip whose block can't be read when it comes, or whose statistics are of another block,
/// is read again on the next polls until it is.
#[test]
fn tip_read_again() {
    let height = |c: &Collector<Counting>| c.overview().chain.as_ref().map(|chain| chain.blocks);
    let last = |c: &Collector<Counting>| c.overview().last_block.as_ref().map(|block| block.stats.height);
    for (fail, other_stats) in [(Some("getblockstats"), false), (Some("getblock"), false), (None, true)] {
        let (mut collector, clock, _) = collector();
        run(&mut collector, &clock, 0, 1);
        assert_eq!(last(&collector), height(&collector));
        collector.rpc.fail = fail;
        collector.rpc.other_stats = other_stats;
        let first = height(&collector);
        let mut s = 1;
        while height(&collector) == first && s < 3600 {
            run(&mut collector, &clock, s, 1);
            s += 1;
        }
        assert!(s < 3600, "no block in an hour");
        run(&mut collector, &clock, s, 1);
        assert_eq!(last(&collector), first, "{fail:?}");
        collector.rpc.fail = None;
        collector.rpc.other_stats = false;
        run(&mut collector, &clock, s + 1, 4);
        assert_eq!(last(&collector), height(&collector), "{fail:?}");
        assert!(collector.overview().last_block.as_ref().is_some_and(|block| !block.miner.is_empty()));
    }
}

/// A tip's block that can never be read, as with a method the node doesn't allow, is tried a
/// few times a block, not on every poll.
#[test]
fn tip_reads_bounded() {
    for fail in ["getblockstats", "getblock"] {
        let (mut collector, clock, _) = collector();
        collector.rpc.fail = Some(fail);
        let first = collector.overview().chain.as_ref().map_or(0, |chain| chain.blocks);
        run(&mut collector, &clock, 0, 3600);
        let blocks = collector.overview().chain.as_ref().map_or(0, |chain| chain.blocks) - first;
        let failures = collector.overview().failures;
        assert!(blocks > 0 && failures <= u64::from(TIP_READS) * (blocks + 1), "{fail}: {failures} in {blocks} blocks");
    }
}

/// A new tip is timed when it is read, but not the one found by the first read, nor one reached
/// during the initial download, which leaves none timed.
#[test]
fn new_block_timed() {
    let (mut collector, clock, _) = collector();
    run(&mut collector, &clock, 0, 1);
    assert_eq!(collector.overview().new_block_at, None);
    let first = collector.overview().chain.as_ref().map(|c| c.blocks);
    let mut s = 1;
    while collector.overview().chain.as_ref().map(|c| c.blocks) == first && s < 3600 {
        run(&mut collector, &clock, s, 1);
        s += 1;
    }
    assert!(s < 3600, "no block in an hour");
    assert_eq!(collector.overview().new_block_at, Some(clock.load(Ordering::SeqCst)));
    run(&mut collector, &clock, s, 30);
    assert!(collector.overview().new_block_at < Some(clock.load(Ordering::SeqCst)));
    collector.rpc.initial_download = true;
    let timed = collector.overview().chain.as_ref().map(|c| c.blocks);
    let mut s = s + 30;
    let end = s + 3600;
    while collector.overview().chain.as_ref().map(|c| c.blocks) == timed && s < end {
        run(&mut collector, &clock, s, 1);
        s += 1;
    }
    assert!(s < end, "no block in an hour");
    assert_eq!(collector.overview().new_block_at, None);
}

/// In steady state on the overview, fewer calls a minute than the original's 672 (5
/// calls every half second, 6 every 5 s), and the per-block reads only once per new block.
#[test]
fn calls_per_minute() {
    let (mut collector, clock, calls) = collector();
    run(&mut collector, &clock, 0, 600);
    let calls = calls.lock().unwrap();
    let total: u64 = calls.values().sum();
    assert!(total / 10 < 672, "{calls:?}");
    assert_eq!(calls.get("getblockchaininfo"), Some(&300));
    assert_eq!(calls.get("getnetworkinfo"), Some(&150));
    // Every 30 s on the overview, and at once on a new block.
    assert!(calls.get("getmempoolfeeratediagram").is_some_and(|&n| (20..=24).contains(&n)), "{calls:?}");
    // One block per simulated ten minutes or so, plus the first read, and once the dozen older
    // blocks the overview's recent blocks show.
    let older = BLOCKS_PER_READ as u64;
    let blocks = calls.get("getblockstats").copied().unwrap_or(0);
    assert!((older + 1..=older + 4).contains(&blocks), "{calls:?}");
    assert_eq!(calls.get("estimatesmartfee"), Some(&((blocks - older) * 4)));
}

/// Screens that don't show peers or the diagram don't read them; showing one reads at once.
#[test]
fn only_what_is_shown() {
    let (mut collector, clock, calls) = collector();
    collector.show(Screen::Blocks, Duration::ZERO);
    run(&mut collector, &clock, 0, 60);
    {
        let calls = calls.lock().unwrap();
        assert_eq!(calls.get("getpeerinfo"), None);
        assert_eq!(calls.get("getmempoolfeeratediagram"), None);
        // The histories are fed whatever the screen.
        assert_eq!(calls.get("getnetworkinfo"), Some(&15));
    }
    collector.show(Screen::Peers, Duration::from_millis(60_500));
    assert!(collector.next_due() <= Duration::from_millis(60_500));
    collector.step(Duration::from_millis(60_500), clock.load(Ordering::SeqCst));
    let calls = calls.lock().unwrap();
    assert_eq!(calls.get("getpeerinfo"), Some(&1));
    assert_eq!(calls.get("getnetworkinfo"), Some(&16));
    assert_eq!(collector.overview().read_at.network, Some(60.5));
}

/// The Node screen reads its calls on opening and every 30 s, and nothing else does; a node
/// without private broadcast says so, and that isn't counted as a failure.
#[test]
fn node_screen() {
    let (mut collector, clock, calls) = collector();
    run(&mut collector, &clock, 0, 60);
    assert_eq!(calls.lock().unwrap().get("uptime"), None);
    assert_eq!(collector.overview().node, Details::default());
    collector.show(Screen::Node, Duration::from_secs(60));
    run(&mut collector, &clock, 60, 60);
    {
        let calls = calls.lock().unwrap();
        for method in ["uptime", "getindexinfo", "getchaintips", "getprivatebroadcastinfo"] {
            assert_eq!(calls.get(method), Some(&2), "{method}: {calls:?}");
        }
        assert_eq!(calls.get("getaddrmaninfo"), Some(&1));
        // The peers, for their count by network.
        assert!(calls.get("getpeerinfo").is_some());
    }
    let overview = collector.overview();
    assert_eq!(overview.failures, 0);
    assert_eq!(overview.node.private_broadcast, PrivateBroadcast::Off);
    assert!(overview.node.uptime.is_some_and(|s| s > 0));
    assert_eq!(overview.node.indexes, Some(Vec::new()));
    assert!(overview.node.tips.as_ref().is_some_and(|t| t.first().is_some_and(|t| t.status == "active")));
    assert!(overview.latency.median_and_max().is_some());
}

/// The Peers screen reads the address manager and the bans on opening and every minute, and
/// follows each peer's traffic and the peers that come and go; other screens read neither list.
#[test]
fn peers_screen() {
    let (mut collector, clock, calls) = collector();
    collector.show(Screen::Peers, Duration::ZERO);
    run(&mut collector, &clock, 0, 150);
    {
        let calls = calls.lock().unwrap();
        assert_eq!((calls.get("getaddrmaninfo"), calls.get("listbanned")), (Some(&3), Some(&3)));
    }
    let list = Arc::clone(&collector.overview().peer_list);
    assert!(list.addrman.as_ref().is_some_and(|counts| counts.contains_key("all_networks")));
    assert_eq!(list.banned.map(|b| b.count), Some(1));
    assert!(list.read_at().is_some_and(|at| at >= 148.0));
    // The simulated feeler connected and left at least once in two and a half minutes.
    let feeler = |connected: bool| {
        collector
            .overview()
            .events
            .iter()
            .any(|e| matches!(e.kind, Kind::Peer(p) if p.connected == connected && p.connection_type == "feeler"))
    };
    assert!(feeler(true) && feeler(false));
    collector.show(Screen::Overview, Duration::from_secs(150));
    run(&mut collector, &clock, 150, 120);
    let calls = calls.lock().unwrap();
    assert_eq!((calls.get("getaddrmaninfo"), calls.get("listbanned")), (Some(&3), Some(&3)));
}

/// A new screen reads at once only what it needs and the screen left didn't read, or read
/// less often: moving through the screens doesn't read everything on every key.
#[test]
fn screen_switch_reads_what_is_new() {
    let (mut collector, clock, calls) = collector();
    run(&mut collector, &clock, 0, 11);
    let count = |name: &str| calls.lock().unwrap().get(name).copied().unwrap_or(0);
    let at = Duration::from_secs(11);
    let unix = clock.load(Ordering::SeqCst);
    let (chain, network, list) = (count("getblockchaininfo"), count("getnetworkinfo"), count("getpeerinfo"));
    let diagram = count("getmempoolfeeratediagram");
    assert_eq!(diagram, 1, "read at the start, every 30 s on the overview");
    // The Peers screen adds the address manager; the peer list it shares was read at 8 s.
    collector.show(Screen::Peers, at);
    collector.step(at, unix);
    assert_eq!(count("getaddrmaninfo"), 1);
    assert_eq!((count("getnetworkinfo"), count("getpeerinfo")), (network, list));
    // The Mempool screen adds the template, and reads the fee diagram every 5 s.
    collector.show(Screen::Mempool, at);
    collector.step(at, unix);
    assert_eq!((count("getblocktemplate"), count("getmempoolfeeratediagram")), (1, diagram + 1));
    // Straight back to the overview: the peer list read at 8 s is still within its period.
    collector.show(Screen::Overview, at);
    collector.step(at, unix);
    assert_eq!((count("getnetworkinfo"), count("getpeerinfo")), (network, list));
    // On the Mempool screen at 12 s its group reads the network info alone; back on the
    // overview, the peer list that read left out is read at once.
    collector.show(Screen::Mempool, at);
    let later = Duration::from_secs(12);
    collector.step(later, unix);
    assert_eq!((count("getnetworkinfo"), count("getpeerinfo")), (network + 1, list));
    collector.show(Screen::Overview, later);
    collector.step(later, unix);
    assert_eq!((count("getnetworkinfo"), count("getpeerinfo")), (network + 2, list + 1));
    // The chain, read on every screen, kept its rhythm throughout: once more, at 12 s.
    assert_eq!(count("getblockchaininfo"), chain + 1);
    assert_eq!(count("getblocktemplate"), 1);
}

/// A group only counts as read when it read: one skipped on a screen that doesn't show what it
/// reads leaves its last read as it was.
#[test]
fn skipped_group_keeps_its_last_read() {
    let (mut collector, clock, _) = collector();
    run(&mut collector, &clock, 0, 1);
    let node = collector.last[6];
    assert_eq!(node, None, "the Node screen's group reads nothing on the overview");
    let heavy = collector.last[2];
    assert!(heavy.is_some());
    collector.show(Screen::Peers, Duration::from_secs(1));
    run(&mut collector, &clock, 1, 120);
    assert_eq!(collector.last[6], None);
    assert_eq!(collector.last[2], heavy, "the diagram isn't read on the Peers screen");
}

/// A template dropped off its screen is read at once on returning, even within the period of
/// the read before: a new block on the overview drops it at once.
#[test]
fn dropped_template_read_on_return() {
    let (mut collector, clock, calls) = collector();
    let count = |name: &str| calls.lock().unwrap().get(name).copied().unwrap_or(0);
    collector.show(Screen::Mempool, Duration::ZERO);
    run(&mut collector, &clock, 0, 3);
    collector.show(Screen::Overview, Duration::from_secs(3));
    // As a new block makes it due: the template group runs on the overview and drops it.
    collector.due[3] = Duration::from_secs(4);
    run(&mut collector, &clock, 3, 2);
    assert!(collector.overview().template.is_none());
    assert_eq!(count("getblocktemplate"), 1);
    collector.show(Screen::Mempool, Duration::from_secs(5));
    collector.step(Duration::from_secs(5), clock.load(Ordering::SeqCst));
    assert_eq!(count("getblocktemplate"), 2);
    assert!(collector.overview().template.is_some());
}

/// Back on the Mempool screen within the template's period, the template read before is kept,
/// and read again when that read is a period old; after a new block it is read at once, on the
/// Mempool screen or on returning to it.
#[test]
fn template_kept_on_a_quick_return() {
    let (mut collector, clock, calls) = collector();
    let count = |name: &str| calls.lock().unwrap().get(name).copied().unwrap_or(0);
    collector.show(Screen::Mempool, Duration::ZERO);
    run(&mut collector, &clock, 0, 3);
    assert_eq!(count("getblocktemplate"), 1);
    collector.show(Screen::Overview, Duration::from_secs(3));
    run(&mut collector, &clock, 3, 5);
    collector.show(Screen::Mempool, Duration::from_secs(8));
    run(&mut collector, &clock, 8, 7);
    assert_eq!(count("getblocktemplate"), 1, "the template read at 0 s is kept until 15 s");
    assert!(collector.overview().template.is_some());
    run(&mut collector, &clock, 15, 1);
    assert_eq!(count("getblocktemplate"), 2);
    // A new block on the Mempool screen: the template at the same step.
    let height = |c: &Collector<Counting>| c.overview().chain.as_ref().map(|c| c.blocks);
    let mut s = 16;
    let mut templates = count("getblocktemplate");
    loop {
        let before = height(&collector);
        run(&mut collector, &clock, s, 1);
        s += 1;
        if height(&collector) != before {
            assert_eq!(count("getblocktemplate"), templates + 1, "read with the new block");
            break;
        }
        templates = count("getblocktemplate");
        assert!(s < 3600, "no block in an hour");
    }
    // A new block on the overview drops the template; back on the Mempool screen it is read
    // at once, though the last read is within its period.
    collector.show(Screen::Overview, Duration::from_secs(s));
    let at_overview = height(&collector);
    while height(&collector) == at_overview {
        run(&mut collector, &clock, s, 1);
        s += 1;
        assert!(s < 7200, "no block in an hour");
    }
    assert!(collector.overview().template.is_none());
    let templates = count("getblocktemplate");
    collector.show(Screen::Mempool, Duration::from_secs(s));
    collector.step(Duration::from_secs(s), clock.load(Ordering::SeqCst));
    assert_eq!(count("getblocktemplate"), templates + 1);
}

/// Straight from the overview to the Mempool screen, which reads the fee diagram every 5 s
/// rather than 30: one read longer ago than that is read again at once.
#[test]
fn shorter_period_reads_at_once() {
    let (mut collector, clock, calls) = collector();
    run(&mut collector, &clock, 0, 11);
    let count = |name: &str| calls.lock().unwrap().get(name).copied().unwrap_or(0);
    assert_eq!(count("getmempoolfeeratediagram"), 1);
    collector.show(Screen::Mempool, Duration::from_secs(11));
    collector.step(Duration::from_secs(11), clock.load(Ordering::SeqCst));
    assert_eq!(count("getmempoolfeeratediagram"), 2);
}

/// The interval can be changed, within its bounds; the next reads fall on the new interval's
/// ticks, and changing it again and again makes no extra calls.
#[test]
fn interval() {
    let (mut collector, clock, calls) = collector();
    collector.set_interval(Duration::from_millis(500), Duration::ZERO);
    let unix = clock.load(Ordering::SeqCst);
    for tick in 0..20 {
        collector.step(Duration::from_millis(tick * 500), unix);
    }
    assert_eq!(calls.lock().unwrap().get("getblockchaininfo"), Some(&20));
    collector.set_interval(Duration::from_secs(60), Duration::from_secs(10));
    assert_eq!(collector.next_due(), Duration::from_secs(10));
    collector.step(Duration::from_secs(10), unix);
    // The fast group next reads at 20 s; the template group, idle on this screen, wakes at 15 s.
    assert_eq!(collector.due[0], Duration::from_secs(20));
    assert_eq!(collector.next_due(), Duration::from_secs(15));
    assert_eq!(clamp_interval(Duration::from_secs(60)), MAX_INTERVAL);
    assert_eq!(clamp_interval(Duration::ZERO), MIN_INTERVAL);
    // Pressed back and forth between two reads: no read until the tick of the interval left.
    let before = calls.lock().unwrap().get("getblockchaininfo").copied();
    for (i, ms) in [3000, 2500, 3000, 2500, 2000].into_iter().enumerate() {
        let now = Duration::from_millis(11_000 + 100 * i as u64);
        collector.set_interval(Duration::from_millis(ms), now);
        collector.step(now, unix);
    }
    assert_eq!(calls.lock().unwrap().get("getblockchaininfo").copied(), before);
    assert_eq!(collector.due[0], Duration::from_secs(12));
    assert_eq!(collector.due[1], Duration::from_secs(12));
}

/// The Mempool screen reads the template on opening and every 15 s; other screens don't read it.
#[test]
fn template_only_on_its_screen() {
    let (mut collector, clock, calls) = collector();
    collector.show(Screen::Mempool, Duration::ZERO);
    run(&mut collector, &clock, 0, 61);
    assert!(collector.overview().template.as_ref().is_some_and(|t| t.vbytes > 0));
    assert_eq!(calls.lock().unwrap().get("getblocktemplate"), Some(&5));
    collector.show(Screen::Overview, Duration::from_secs(62));
    run(&mut collector, &clock, 62, 60);
    assert_eq!(calls.lock().unwrap().get("getblocktemplate"), Some(&5));
    // Dropped on leaving, and a group with nothing to read sends nothing.
    assert!(collector.overview().template.is_none());
    collector.show(Screen::Peers, Duration::from_secs(130));
    collector.step(Duration::from_secs(130), clock.load(Ordering::SeqCst));
    collector.due[0] = Duration::from_secs(999);
    collector.due[1] = Duration::from_secs(999);
    collector.due[2] = Duration::from_secs(140);
    collector.due[3] = Duration::from_secs(140);
    assert!(!collector.step(Duration::from_secs(140), clock.load(Ordering::SeqCst)));
}

/// No screen calls a method the README's short `rpcwhitelist` leaves out: one that starts to must
/// leave [`crate::rpc::NOT_CALLED_YET`].
#[test]
fn calls_only_methods_in_use() {
    for screen in Screen::ALL {
        let (mut collector, clock, calls) = collector();
        collector.show(screen, Duration::ZERO);
        run(&mut collector, &clock, 0, 61);
        let calls = calls.lock().unwrap();
        assert!(!calls.is_empty());
        for method in calls.keys() {
            assert!(!crate::rpc::NOT_CALLED_YET.contains(method), "{method} on {screen:?}");
        }
    }
}

/// The Blocks screen fills the recent blocks in batches, each read once, as one chain; the
/// overview reads the dozen its recent blocks show, other screens only the tips they saw, and a
/// new tip goes on top.
#[test]
fn recent_blocks() {
    let (mut collector, clock, calls) = collector();
    run(&mut collector, &clock, 0, 10);
    assert_eq!(collector.overview().blocks.blocks().len(), 1 + BLOCKS_PER_READ);
    collector.show(Screen::Blocks, Duration::from_secs(10));
    run(&mut collector, &clock, 10, 30);
    let held = collector.overview().blocks.blocks().to_vec();
    assert_eq!(held.len(), blocks::RECENT);
    assert!(held.windows(2).all(|pair| matches!(pair, [child, parent]
        if child.previous.as_deref() == Some(parent.stats.blockhash.as_str())
            && child.stats.height == parent.stats.height + 1)));
    assert!(held.iter().all(|block| !block.miner.is_empty()));
    {
        let calls = calls.lock().unwrap();
        // The tip once, then the 143 below it once each, in batches of 12.
        assert_eq!(calls.get("getblockstats"), Some(&(blocks::RECENT as u64)));
        assert_eq!(calls.get("getblock"), Some(&(blocks::RECENT as u64)));
    }
    // A new block goes on top; nothing older is read again.
    let tip = held[0].stats.height;
    run(&mut collector, &clock, 40, 20 * 60);
    let now = collector.overview().blocks.blocks();
    assert!(now[0].stats.height > tip && now.len() == blocks::RECENT);
    let grown = now[0].stats.height - tip;
    assert_eq!(calls.lock().unwrap().get("getblockstats"), Some(&(blocks::RECENT as u64 + grown)));
}

/// Batches that fail are halved until they pass, and the blocks still arrive; a node that keeps
/// failing is left alone for a while.
#[test]
fn failing_batches() {
    let (mut halved, clock, _) = collector();
    halved.rpc.batch_limit = 3;
    halved.show(Screen::Blocks, Duration::ZERO);
    run(&mut halved, &clock, 0, 300);
    assert_eq!(halved.overview().blocks.blocks().len(), blocks::RECENT);

    let (mut failing, clock, calls) = collector();
    failing.rpc.batch_limit = 0;
    failing.show(Screen::Node, Duration::ZERO);
    run(&mut failing, &clock, 0, 10);
    failing.show(Screen::Blocks, Duration::from_secs(10));
    run(&mut failing, &clock, 10, 60);
    // Batches of 12, 6 and 3 failed, then a pause of 30 turns.
    assert_eq!(calls.lock().unwrap().get("getblockstats"), Some(&(1 + 12 + 6 + 3)));
}

/// Updates wait for the UI up to the bound, then are dropped; a closed UI stops the sender.
#[test]
fn updates_are_bounded() {
    let (updates, received) = std::sync::mpsc::sync_channel(UPDATES_QUEUED);
    for _ in 0..UPDATES_QUEUED * 3 {
        assert!(deliver(&updates, Update::Price(Err(String::new()))));
    }
    assert_eq!(received.try_iter().count(), UPDATES_QUEUED);
    drop(received);
    assert!(!deliver(&updates, Update::Price(Err(String::new()))));
}

/// The values the histories follow come with when they were read: the mempool and the traffic
/// totals at every fast read, the network info at every peers read.
#[test]
fn read_times() {
    let (mut collector, clock, _) = collector();
    run(&mut collector, &clock, 0, 1);
    let read_at = collector.overview().read_at;
    assert_eq!((read_at.mempool, read_at.totals, read_at.network), (Some(0.0), Some(0.0), Some(0.0)));
    run(&mut collector, &clock, 1, 19);
    let overview = collector.overview();
    assert_eq!((overview.read_at.mempool, overview.read_at.totals), (Some(18.0), Some(18.0)));
    assert!(overview.read_at.network.is_some_and(|at| at > 0.0) && overview.traffic.is_some());
}

/// New blocks are events with their miner and fees, the first read finds none, and the Events
/// screen reads the peers so their comings and goings are events too.
#[test]
fn events() {
    let (mut collector, clock, calls) = collector();
    collector.show(Screen::Events, Duration::ZERO);
    run(&mut collector, &clock, 0, 1800);
    let events = &collector.overview().events;
    let blocks: Vec<&Kind> = events.iter().map(|e| &e.kind).filter(|k| matches!(k, Kind::Block { .. })).collect();
    assert!(!blocks.is_empty(), "{events:?}");
    assert!(blocks.iter().all(|k| matches!(k, Kind::Block { facts: Some(f), .. } if !f.miner.is_empty())));
    assert!(!events.iter().any(|e| matches!(e.kind, Kind::Reorg { .. })));
    assert!(events.iter().any(|e| matches!(e.kind, Kind::Peer(_))));
    // One getblockhash per new block, to check the old tip is still on the chain.
    let calls = calls.lock().unwrap();
    assert_eq!(calls.get("getblockhash").copied(), Some(blocks.len() as u64 + 1), "{calls:?}");
}

/// A simulated node whose blocks from a height on have other hashes than it first said, as after
/// a reorganisation.
struct Forked {
    /// The node.
    node: SimulatedNode,
    /// The first height replaced; `u64::MAX` for none.
    from: Arc<AtomicU64>,
}

impl Rpc for Forked {
    /// Answers `getblockhash` from the other branch at or above the fork.
    fn request<C: Call>(&self, call: &C) -> Result<C::Response, RpcError> {
        let height = call.params().get(0).and_then(serde_json::Value::as_u64);
        if C::METHOD == "getblockhash" && height.is_some_and(|h| h >= self.from.load(Ordering::SeqCst)) {
            return crate::rpc::decode::<C>(serde_json::json!("ff".repeat(32)));
        }
        self.node.request(call)
    }

    /// Each call on its own.
    fn request_batch<C: Call>(&self, calls: &[C]) -> Result<Vec<Result<C::Response, RpcError>>, RpcError> {
        Ok(calls.iter().map(|call| self.request(call)).collect())
    }
}

/// A new tip that doesn't follow the old one is a reorganisation, as deep as the node says.
#[test]
fn reorganisation() {
    let start = 1_800_000_000;
    let clock = Arc::new(AtomicU64::new(start + 3 * 3600));
    let read = Arc::clone(&clock);
    let node = SimulatedNode::new(start, Arc::new(move || read.load(Ordering::SeqCst)));
    let from = Arc::new(AtomicU64::new(u64::MAX));
    let mut collector = Collector::new(Forked { node, from: Arc::clone(&from) });
    collector.show(Screen::Blocks, Duration::ZERO);
    let tip = |c: &Collector<Forked>| c.overview().chain.as_ref().map_or(0, |chain| chain.blocks);
    let mut second = 0;
    let mut step = |c: &mut Collector<Forked>| {
        clock.fetch_add(1, Ordering::SeqCst);
        c.step(Duration::from_secs(second), clock.load(Ordering::SeqCst));
        second += 1;
    };
    for _ in 0..120 {
        step(&mut collector);
    }
    let old = tip(&collector);
    from.store(old - 1, Ordering::SeqCst);
    while tip(&collector) == old {
        step(&mut collector);
    }
    let reorgs: Vec<&Kind> =
        collector.overview().events.iter().map(|e| &e.kind).filter(|k| matches!(k, Kind::Reorg { .. })).collect();
    assert_eq!(reorgs, [&Kind::Reorg { tip: old + 1, replaced: Some((2, old - 1)) }]);
}

/// A simulated node whose chain and network warnings name addresses once `warn` is set.
struct Warned(SimulatedNode, Arc<std::sync::atomic::AtomicBool>);

impl Rpc for Warned {
    /// The node's answers, with warnings added to `getblockchaininfo` and `getnetworkinfo`.
    fn request<C: Call>(&self, call: &C) -> Result<C::Response, RpcError> {
        let mut answer = self.0.answer(C::METHOD, &call.params())?;
        let warns = C::METHOD == "getblockchaininfo" || C::METHOD == "getnetworkinfo";
        if warns && self.1.load(Ordering::SeqCst) {
            answer["warnings"] = serde_json::json!(["peer:203.0.113.7:8333 misbehaves", "from:[2001:db8::1]:8333"]);
        }
        crate::rpc::decode::<C>(answer)
    }

    /// Each call on its own.
    fn request_batch<C: Call>(&self, calls: &[C]) -> Result<Vec<Result<C::Response, RpcError>>, RpcError> {
        Ok(calls.iter().map(|call| self.request(call)).collect())
    }
}

/// The node's warnings are masked once when read under `--hide-addresses`, both where the
/// overview holds them and in their events; without it they are kept as sent.
#[test]
fn warnings_are_masked_when_read() {
    for hide in [true, false] {
        let start = 1_800_000_000;
        let clock = Arc::new(AtomicU64::new(start + 3 * 3600));
        let read = Arc::clone(&clock);
        let node = SimulatedNode::new(start, Arc::new(move || read.load(Ordering::SeqCst)));
        let warn = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut collector = Collector::new(Warned(node, Arc::clone(&warn)));
        if hide {
            collector.hide_addresses();
        }
        // The warnings appear after the first reads, as events do only for a change.
        for s in 0..10 {
            warn.store(s >= 5, Ordering::SeqCst);
            collector.step(Duration::from_secs(s), clock.fetch_add(1, Ordering::SeqCst));
        }
        let overview = collector.overview();
        let chain = &overview.chain.as_ref().unwrap().warnings;
        let network = &overview.network.as_ref().unwrap().warnings;
        let events: Vec<&str> = overview
            .events
            .iter()
            .filter_map(|e| match &e.kind {
                Kind::Warning { text, .. } => Some(&**text),
                _ => None,
            })
            .collect();
        assert!(!events.is_empty());
        let all = chain.iter().map(String::as_str).chain(network.iter().map(String::as_str)).chain(events);
        for text in all {
            let leaks = text.contains("203.0.113") || text.contains("2001:db8");
            assert_eq!(leaks, !hide, "{text}");
        }
        if hide {
            assert_eq!(chain, &["peer:(hidden) misbehaves", "from:(hidden)"]);
        }
    }
}

/// A simulated node whose log is at `path`.
struct Logged {
    /// The node.
    node: SimulatedNode,
    /// Where `getrpcinfo` says the log is.
    path: String,
}

impl Rpc for Logged {
    /// Answers `getrpcinfo` with the path, everything else from the node.
    fn request<C: Call>(&self, call: &C) -> Result<C::Response, RpcError> {
        if C::METHOD == "getrpcinfo" {
            return crate::rpc::decode::<C>(serde_json::json!({"active_commands": [], "logpath": self.path}));
        }
        self.node.request(call)
    }

    /// Each call on its own.
    fn request_batch<C: Call>(&self, calls: &[C]) -> Result<Vec<Result<C::Response, RpcError>>, RpcError> {
        Ok(calls.iter().map(|call| self.request(call)).collect())
    }
}

/// A collector reading the log at `path`, masking addresses if `hide`.
fn logged(path: &Path, hide: bool) -> (Collector<Logged>, Arc<AtomicU64>) {
    logged_at(path, path, hide)
}

/// A collector expecting the log at `expected`, from a node that says it is at `given`.
fn logged_at(expected: &Path, given: &Path, hide: bool) -> (Collector<Logged>, Arc<AtomicU64>) {
    let start = 1_800_000_000;
    let clock = Arc::new(AtomicU64::new(start + 3 * 3600));
    let read = Arc::clone(&clock);
    let node = SimulatedNode::new(start, Arc::new(move || read.load(Ordering::SeqCst)));
    let mut collector = Collector::new(Logged { node, path: given.to_string_lossy().into_owned() });
    collector.read_node_log(expected.to_path_buf(), hide);
    (collector, clock)
}

/// The node's log is found through getrpcinfo and read every second at this interval: its lines kept for the raw
/// tail, those worth it as events with their own time; addresses masked when asked.
#[test]
#[expect(clippy::disallowed_methods, reason = "the test writes the log the collector reads")]
fn node_log() {
    use std::io::Write;
    let dir = crate::test_util::TempDir::new("collector-log");
    let path = dir.path().join("debug.log");
    std::fs::write(&path, include_str!("../../tests/fixtures/core/debug.log")).unwrap();
    let (mut collector, clock) = logged(&path, true);
    let steps = |c: &mut Collector<Logged>, from: u64, to: u64| {
        for s in from..to {
            clock.fetch_add(1, Ordering::SeqCst);
            c.step(Duration::from_secs(s), clock.load(Ordering::SeqCst));
        }
    };
    steps(&mut collector, 0, 2);
    let overview = collector.overview();
    assert_eq!(overview.node_log, NodeLog::Reading(path.clone()));
    assert_eq!(overview.log_lines.len(), include_str!("../../tests/fixtures/core/debug.log").lines().count());
    let found: Vec<String> =
        overview.events.iter().filter(|e| e.kind.source() == events::Source::Log).map(|e| e.kind.to_string()).collect();
    assert!(found.contains(&"Couldn't listen: Cannot connect to (hidden)".to_owned()), "{found:?}");
    assert!(overview.log_lines.iter().all(|l| !l.contains(".onion") && !l.contains("127.0.0.1")));
    assert!(overview.events.iter().any(|e| e.time == 1_767_225_600 + 30 * 60));
    // New lines arrive within a second.
    let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    writeln!(file, "2026-01-01T01:00:00Z Shutdown done").unwrap();
    steps(&mut collector, 2, 4);
    assert!(collector.overview().events.iter().last().is_some_and(|e| e.kind.to_string() == "Node stopped"));
    // A log that can't be read says why, and is tried again.
    drop(dir);
    let (mut missing, clock) = logged(&path, false);
    missing.step(Duration::ZERO, clock.load(Ordering::SeqCst));
    assert!(matches!(&missing.overview().node_log, NodeLog::Unreadable(p, _) if *p == path));
}

/// A first read longer than the raw tail keeps exactly its newest lines, in order, while events
/// come from every line; under `--hide-addresses` neither shows an address.
#[test]
#[expect(clippy::disallowed_methods, reason = "the test writes the log the collector reads")]
fn node_log_ring() {
    const LINES: usize = NODE_LOG_LINES_KEPT + 50;
    let dir = crate::test_util::TempDir::new("collector-log-ring");
    let path = dir.path().join("debug.log");
    let mut text = String::new();
    for n in 0..LINES {
        if n == 3 {
            text.push_str("2026-01-01T00:00:03Z [error] Couldn't listen: Cannot connect to 203.0.113.7:8333\n");
        } else {
            text.push_str(&format!("2026-01-01T00:00:00Z line {n:03} from peer:198.51.100.{}\n", n % 250));
        }
    }
    std::fs::write(&path, &text).unwrap();
    for hide in [false, true] {
        let (mut collector, clock) = logged(&path, hide);
        collector.step(Duration::ZERO, clock.load(Ordering::SeqCst));
        let overview = collector.overview();
        let numbers: Vec<usize> = overview
            .log_lines
            .iter()
            .map(|l| l.split_once(" line ").and_then(|(_, r)| r.get(..3)).unwrap().parse().unwrap())
            .collect();
        assert_eq!(numbers, (LINES - NODE_LOG_LINES_KEPT..LINES).collect::<Vec<_>>(), "hide {hide}");
        let found: Vec<String> = overview
            .events
            .iter()
            .filter(|e| e.kind.source() == events::Source::Log)
            .map(|e| e.kind.to_string())
            .collect();
        let address = if hide { "(hidden)" } else { "203.0.113.7:8333" };
        assert_eq!(found, [format!("Couldn't listen: Cannot connect to {address}")], "hide {hide}");
        let leaks = overview.log_lines.iter().any(|l| l.contains("198.51.100") || l.contains("203.0.113"));
        assert_eq!(leaks, !hide);
    }
}

/// Only the log in the node's data directory is read, whatever path the node gives, and only if
/// it is a Core log: a node can't make bitcoindtop show another file.
#[test]
#[expect(clippy::disallowed_methods, reason = "the test writes the files the collector is offered")]
fn node_log_checked() {
    let dir = crate::test_util::TempDir::new("collector-log-checked");
    let log = dir.path().join("debug.log");
    let other = dir.path().join("other.log");
    std::fs::write(&log, include_str!("../../tests/fixtures/core/debug.log")).unwrap();
    std::fs::write(&other, "2026-01-01T00:00:00Z [error] planted\n").unwrap();
    for given in [other.as_path(), Path::new("debug.log"), Path::new("/etc/hosts")] {
        let (mut collector, clock) = logged_at(&log, given, false);
        collector.step(Duration::ZERO, clock.load(Ordering::SeqCst));
        let overview = collector.overview();
        assert!(matches!(&overview.node_log, NodeLog::Unreadable(p, _) if p == given), "{given:?}");
        assert!(overview.log_lines.is_empty());
    }
    // The expected path through a link is the same file.
    let link = dir.path().join("link.log");
    std::os::unix::fs::symlink(&log, &link).unwrap();
    let (mut linked, clock) = logged_at(&log, &link, false);
    linked.step(Duration::ZERO, clock.load(Ordering::SeqCst));
    assert_eq!(linked.overview().node_log, NodeLog::Reading(log.clone()));
    // A file without Core's times isn't its log.
    let hosts = dir.path().join("hosts");
    std::fs::write(&hosts, "127.0.0.1 localhost [error] Disk space\n").unwrap();
    let (mut planted, clock) = logged(&hosts, false);
    planted.step(Duration::ZERO, clock.load(Ordering::SeqCst));
    let overview = planted.overview();
    assert!(matches!(&overview.node_log, NodeLog::Unreadable(_, why) if why.contains("no time")));
    assert!(overview.log_lines.is_empty() && overview.events.iter().all(|e| e.kind.source() != events::Source::Log));
}
