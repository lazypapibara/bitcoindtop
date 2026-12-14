//! The collector: reads the node on a schedule, in a background thread, and hands
//! the UI a ready-made [`Overview`] after every read that changed something.
//!
//! Calls are grouped by how fast their values change:
//!
//! | Group | Calls | Every |
//! | --- | --- | --- |
//! | Fast | `getblockchaininfo`, `getmempoolinfo`, `getnettotals` | the interval, 2 s by default |
//! | Peers | `getnetworkinfo`, and `getpeerinfo` while a screen shows peers, their events or their count by network | twice the interval |
//! | Addresses | `getaddrmaninfo` and `listbanned`, while the Peers or the Node screen is open | 60 s, or the interval if longer |
//! | Node | `uptime`, `getindexinfo`, `getchaintips` and `getprivatebroadcastinfo`, while the Node screen is open | 30 s, or the interval if longer |
//! | Heavy | `getmempoolfeeratediagram` while a screen shows it | 5 s on the Mempool screen, 30 s on the overview, or the interval if longer; and on every new block |
//! | Template | `getblocktemplate`, while the Mempool screen is open | 15 s, or the interval if longer |
//! | Blocks | `getblockstats` and `getblock` for up to 12 older blocks, batched, while the Blocks screen is open and fewer than 144 are held, or the overview and fewer than 12 | the interval |
//! | Node log | `getrpcinfo` for the log's path until it is known, then new lines of `debug.log`, for a node on this host | every second, or the interval if longer; the path every minute until found |
//! | Per block | `getblockstats`, `getblock`, `getmininginfo`, `estimatesmartfee` ×4, the epoch's first header, and `getblockhash` at the old tip's height to tell a new block from a reorganisation | when the tip changes |
//!
//! The groups run one after another on one thread. A slow call delays the next group without losing
//! its reading: `getblocktemplate` takes about 300 ms on a Raspberry Pi with a full mempool, and the
//! history graphs take one sample per fast read, so a late sample is drawn late, not missed. The read
//! timeouts and the 120 s deadline of each request bound a call that hangs.
//!
//! The values that feed the history graphs (traffic, mempool size, peer counts) are read whatever
//! screen is shown, so the graphs have no gaps. Showing a screen reads what it needs at once instead
//! of waiting for the next interval. A failed call is logged and counted; the previous values stay.
//!
//! Every group reads on whole multiples of its period on the session clock ([`crate::time::session`]),
//! as the host's reader does at the interval, so readings at the same period come together. A new
//! interval moves the next reading to its next tick and reads nothing extra, however often `+` and
//! `-` are pressed; a longer interval lengthens every period that follows it, so fewer calls are
//! made. Each reading keeps its time, and the graphs place it on the interval they are drawn at
//! (`model::history`).
//!
//! Comparing each read with the last finds the events of the Events screen (`model::events`).
//! Each fast read's `getblockchaininfo` is timed, for the RPC latency the Node screen shows.
//!
//! [`Collector`] does the reading and the bookkeeping on a time it is given, so tests drive it with
//! a fake clock and count its calls; [`spawn`] runs it on a thread with the real clock.

use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::limits::{MASKED_BYTES, NODE_LOG_LINE_KEPT_BYTES, NODE_LOG_LINES_KEPT};
use crate::model::blocks;
use crate::model::chain::{self, Epoch};
use crate::model::events::{self, Events, Kind, Moved, Watch};
use crate::model::fees;
use crate::model::history::History;
use crate::model::miner;
use crate::model::node::{self, Details, Latency, PrivateBroadcast};
use crate::model::peers::{self, PeerList, PeerSummary};
use crate::model::projected;
use crate::model::rates::{SyncRate, TrafficRate};
use crate::rpc::types::{
    BlockStats, BlockchainInfo, EstimateSmartFee, FeeRatePoint, GetAddrmanInfo, GetBlock, GetBlockHash, GetBlockHeader,
    GetBlockStats, GetBlockTemplate, GetBlockchainInfo, GetChainTips, GetIndexInfo, GetMempoolFeeRateDiagram,
    GetMempoolInfo, GetMiningInfo, GetNetTotals, GetNetworkInfo, GetPeerInfo, GetPrivateBroadcastInfo, GetRpcInfo,
    Limited, ListBanned, MempoolInfo, MiningInfo, NetworkInfo, Uptime,
};
use crate::rpc::{Rpc, RpcError};
use crate::ui::app::Screen;

/// How often the fast group runs unless the user chooses otherwise (`--interval`, `+` and `-`).
pub const DEFAULT_INTERVAL: Duration = Duration::from_millis(2000);
/// The shortest interval the user can choose.
pub const MIN_INTERVAL: Duration = Duration::from_millis(500);
/// The longest interval the user can choose.
pub const MAX_INTERVAL: Duration = Duration::from_secs(10);
/// How much `+` and `-` change the interval.
pub const INTERVAL_STEP: Duration = Duration::from_millis(500);
/// The heavy group's interval on the Mempool screen, unless the chosen one is longer.
const HEAVY: Duration = Duration::from_secs(5);
/// The heavy group's interval on the overview, which shows only the fee bands and the next block:
/// a full mempool's diagram is the largest answer read, and between blocks it changes slowly.
const HEAVY_OVERVIEW: Duration = Duration::from_secs(30);
/// The template group's interval, unless the chosen one is longer.
const TEMPLATE: Duration = Duration::from_secs(15);
/// The addresses group's interval, unless the chosen one is longer: the address manager and the
/// bans change slowly.
const ADDRESSES: Duration = Duration::from_secs(60);
/// The Node group's interval, unless the chosen one is longer.
const NODE: Duration = Duration::from_secs(30);
/// How often the node's log is read.
const NODE_LOG: Duration = Duration::from_secs(1);
/// How many of the node's log lines read first are looked at for Core's time.
const NODE_LOG_LINES_CHECKED: usize = 16;
/// How often the log's path is asked for until the node gives one.
const NODE_LOG_LOOKUP: Duration = Duration::from_secs(60);

/// `interval` within [`MIN_INTERVAL`] and [`MAX_INTERVAL`].
pub fn clamp_interval(interval: Duration) -> Duration {
    interval.clamp(MIN_INTERVAL, MAX_INTERVAL)
}

/// The last block, as the overview shows it.
pub type LastBlock = blocks::Summary;

/// Failed reads of older blocks in a row before the Blocks group pauses.
const BLOCKS_FAILURES: u32 = 3;
/// How many of its turns the Blocks group then skips: about a minute at the default interval.
const BLOCKS_BACKOFF: u32 = 30;

/// How many older blocks the Blocks group reads at a time, in two batched calls: about 1.2 s of a
/// Raspberry Pi's time (2.8 s for 24, measured with `examples/blocks`), so the fast group, which
/// waits for it, is held up for little more than an interval.
const BLOCKS_PER_READ: usize = 12;

/// How many times a tip's statistics and miner are read at most: when it comes, and on the next
/// polls if that failed. A failure that lasts, such as a method the node doesn't allow, then costs
/// the node and the log a few calls a block rather than one every poll.
const TIP_READS: u32 = 3;

/// The network's traffic.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Traffic {
    /// Bytes received since the node started.
    pub received: u64,
    /// Bytes sent since the node started.
    pub sent: u64,
    /// Bytes per second received and sent, once two readings are apart.
    pub rates: Option<(f64, f64)>,
}

/// The session histories the graphs draw, one sample per fast read.
#[derive(Clone, Debug, Default, PartialEq)]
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
}

/// Everything the overview shows from the node, as last read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overview {
    /// `getblockchaininfo`.
    pub chain: Option<BlockchainInfo>,
    /// `getmempoolinfo`.
    pub mempool: Option<MempoolInfo>,
    /// `getnetworkinfo`.
    pub network: Option<NetworkInfo>,
    /// The peers, summarised.
    pub peers: Option<PeerSummary>,
    /// The peers one by one, with their traffic, the address manager and the bans. Shared,
    /// since every update carries it.
    pub peer_list: Arc<PeerList>,
    /// What happened, found by comparing reads and in the node's log, oldest first. Shared,
    /// since every update carries it and it changes rarely.
    pub events: Arc<Events>,
    /// Whether and where the node's log is read.
    pub node_log: NodeLog,
    /// The last lines of the node's log, oldest first, at most [`NODE_LOG_LINES_KEPT`], each cut at
    /// [`NODE_LOG_LINE_KEPT_BYTES`]; addresses masked under `--hide-addresses`. Shared.
    pub log_lines: Arc<VecDeque<crate::nodelog::LogLine>>,
    /// Traffic totals and rates.
    pub traffic: Option<Traffic>,
    /// The mempool's fee-rate diagram, best chunks first. Shared.
    pub diagram: Arc<Vec<FeeRatePoint>>,
    /// The projected blocks and fee bands of `diagram`, worked out when it was read.
    pub projection: Arc<projected::Projection>,
    /// Fee estimates in sat/vB for 2, 3, 6 and 144 blocks.
    pub estimates: [Option<f64>; 4],
    /// `getmininginfo`.
    pub mining: Option<MiningInfo>,
    /// The tip block.
    pub last_block: Option<LastBlock>,
    /// When the tip moved to the block it is now, seconds since 1970; none for a tip found by the
    /// first read or reached during the initial download, when blocks come by the thousand.
    pub new_block_at: Option<u64>,
    /// The recent blocks, newest first: the tip always, older ones read while the Blocks
    /// screen is open. Shared, since every update carries it and it changes once a block.
    pub blocks: Arc<blocks::Recent>,
    /// The difficulty epoch.
    pub epoch: Option<Epoch>,
    /// During the initial download: blocks per second and the seconds left, once measured.
    pub sync: Option<(f64, Option<f64>)>,
    /// The histories.
    pub histories: Histories,
    /// The next block as `getblocktemplate` proposes it, while the Mempool screen is open.
    pub template: Option<fees::BlockProjection>,
    /// When the fast group last succeeded, seconds since 1970.
    pub updated: Option<u64>,
    /// Whether the last fast read failed: the node is unreachable or failing.
    pub failing: bool,
    /// Calls that failed since startup.
    pub failures: u64,
    /// What the Node screen reads, while it is open.
    pub node: Details,
    /// How long `getblockchaininfo` takes to answer.
    pub latency: Latency,
}

/// Whether and where the node's log is read, for the Events screen to say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum NodeLog {
    /// Not read: the node isn't on this host, or is simulated.
    #[default]
    Off,
    /// Waiting for the node to say where its log is.
    Looking,
    /// Read from this path.
    Reading(PathBuf),
    /// The log at this path can't be read, and why.
    Unreadable(PathBuf, String),
}

/// A group of calls with its own schedule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    /// Chain, mempool and traffic.
    Fast,
    /// Network and peers.
    Peers,
    /// The fee-rate diagram.
    Heavy,
    /// The block template.
    Template,
    /// Older blocks for the Blocks screen.
    Blocks,
    /// The address manager and the bans, for the Peers and Node screens.
    Addresses,
    /// The Node screen's reads.
    Node,
    /// The node's log.
    NodeLog,
}

impl Group {
    /// What the group reads on `screen`, one bit for each kind of reading the screen decides, so
    /// that a switch can tell what the new screen needs and the one left didn't read.
    fn reads(self, screen: Screen) -> u8 {
        match (self, screen) {
            // Network info on every screen; the peer list where a screen shows it.
            (Self::Peers, Screen::Overview | Screen::Peers | Screen::Events | Screen::Node) => 0b11,
            (Self::Fast | Self::Peers | Self::NodeLog, _)
            | (Self::Heavy, Screen::Overview | Screen::Mempool)
            | (Self::Template, Screen::Mempool)
            | (Self::Blocks, Screen::Overview)
            | (Self::Addresses, Screen::Peers | Screen::Node)
            | (Self::Node, Screen::Node) => 0b01,
            // The Blocks screen wants every recent block, the overview a dozen.
            (Self::Blocks, Screen::Blocks) => 0b11,
            _ => 0,
        }
    }
}

/// The node's log as the collector reads it.
#[derive(Debug)]
struct LogReader {
    /// Where the node writes its log, as its data directory and `bitcoin.conf` say: the only path
    /// read, whatever `getrpcinfo` answers.
    expected: PathBuf,
    /// Whether the first line read was a Core log line, with its time.
    checked: bool,
    /// The reader, once the node has confirmed the path.
    tail: Option<crate::nodelog::Tail>,
    /// Whether addresses are masked (`--hide-addresses`).
    hide: bool,
    /// When to ask for the path next.
    lookup: Duration,
}

/// Reads the node into an [`Overview`] on a schedule.
pub struct Collector<R> {
    /// The node.
    rpc: R,
    /// What has been read.
    overview: Overview,
    /// Turns traffic counters into rates.
    traffic: TrafficRate,
    /// Turns heights and progress into a sync speed.
    sync: SyncRate,
    /// When each group is due next: fast, peers, heavy, template, blocks, addresses, node, node log.
    due: [Duration; 8],
    /// Each group's last read, in the same order: when, and what it covered, as [`Group::reads`]
    /// gives it for the screen it was made on. None before the first, and once what it read was
    /// dropped.
    last: [Option<(Duration, u8)>; 8],
    /// The screen shown.
    screen: Screen,
    /// The tip whose per-block values have been read.
    tip: Option<String>,
    /// The tip whose statistics and miner have been read: until they are, they are read again on
    /// the next polls, up to [`TIP_READS`] times in all.
    tip_block: Option<String>,
    /// How many times the current tip's statistics and miner have been read.
    tip_reads: u32,
    /// The epoch's first block and its time, kept until the epoch changes.
    epoch_start: Option<(u64, u64)>,
    /// How often the fast group runs; the peers group runs at twice it.
    interval: Duration,
    /// How many older blocks the Blocks group reads next: [`BLOCKS_PER_READ`], halved after a
    /// failure, doubled back after a success.
    blocks_batch: usize,
    /// Failed reads of older blocks in a row.
    blocks_failures: u32,
    /// Turns of the Blocks group to skip after repeated failures.
    blocks_backoff: u32,
    /// What the last reads said, to find events.
    watch: Watch,
    /// The node's log, when it is read.
    log: Option<LogReader>,
    /// Whether addresses are masked in the node's warnings when read, both those the overview
    /// holds and their events (`--hide-addresses`).
    hide: bool,
}

impl<R: Rpc> Collector<R> {
    /// A collector for `rpc`, with every group due at once.
    pub fn new(rpc: R) -> Self {
        Self {
            rpc,
            overview: Overview::default(),
            traffic: TrafficRate::default(),
            sync: SyncRate::default(),
            due: [Duration::ZERO; 8],
            last: [None; 8],
            screen: Screen::default(),
            tip: None,
            tip_block: None,
            tip_reads: 0,
            epoch_start: None,
            interval: DEFAULT_INTERVAL,
            blocks_batch: BLOCKS_PER_READ,
            blocks_failures: 0,
            blocks_backoff: 0,
            watch: Watch::default(),
            log: None,
            hide: false,
        }
    }

    /// Masks the addresses in the node's warnings when read, both those the overview holds and
    /// their events (`--hide-addresses`). A warning that differs only by an address is then the same
    /// warning, so it raises no new event.
    pub fn hide_addresses(&mut self) {
        self.hide = true;
    }

    /// Reads the node's log too, at `expected`, where the node's data directory and `bitcoin.conf`
    /// put it, once `getrpcinfo` confirms it, masking addresses if `hide`.
    /// Only for a node on this host: elsewhere the path names another machine's file.
    pub fn read_node_log(&mut self, expected: PathBuf, hide: bool) {
        self.log = Some(LogReader { expected, checked: false, tail: None, hide, lookup: Duration::ZERO });
        self.overview.node_log = NodeLog::Looking;
    }

    /// Masks the addresses in the node's `warnings` under `--hide-addresses`, once when read rather
    /// than at every draw, so events and the Node screen show them masked.
    fn mask_warnings(&self, warnings: &mut [String]) {
        if self.hide {
            for warning in warnings {
                *warning = crate::nodelog::mask(warning);
            }
        }
    }

    /// Keeps `found` as events at `unix`; copies the shared list only when there is something to add.
    fn record(&mut self, unix: u64, found: Vec<Kind>) {
        if found.is_empty() {
            return;
        }
        let list = Arc::make_mut(&mut self.overview.events);
        for kind in found {
            list.push(unix, kind);
        }
    }

    /// Reads every `interval` from `now` on, within [`MIN_INTERVAL`] and [`MAX_INTERVAL`]: the fast
    /// and peers groups next read at the new interval's next tick on the session clock, as the
    /// host's reader does, so the readings stay together and pressing `+` or `-` again and again
    /// makes no extra calls.
    pub fn set_interval(&mut self, interval: Duration, now: Duration) {
        let interval = clamp_interval(interval);
        if interval != self.interval {
            self.interval = interval;
            // A group already due, as at startup, still reads at once.
            for (slot, every) in self.due.iter_mut().zip([interval, interval * 2]) {
                if *slot > now {
                    *slot = crate::time::next_tick(now, every);
                }
            }
        }
    }

    /// What has been read so far.
    pub fn overview(&self) -> &Overview {
        &self.overview
    }

    /// Shows `screen` from `now`. A group whose last read covered everything the screen needs is
    /// read again once that read is as old as its period on the new screen, at once if it already
    /// is; one that never read, dropped what it read, or reads more here, at the next step. So
    /// moving from screen to screen, or back within a period, doesn't read everything each time.
    pub fn show(&mut self, screen: Screen, now: Duration) {
        if screen == self.screen {
            return;
        }
        self.screen = screen;
        for (i, group, every) in self.groups() {
            let (Some(due), Some(&last)) = (self.due.get_mut(i), self.last.get(i)) else { continue };
            let wanted = group.reads(screen);
            match last {
                Some((at, covered)) if wanted & !covered == 0 => *due = (*due).min(at.saturating_add(every)),
                _ if wanted != 0 => *due = now,
                _ => {}
            }
        }
    }

    /// The groups with their place in [`Self::due`] and their period on the screen shown.
    fn groups(&self) -> [(usize, Group, Duration); 8] {
        [
            (0, Group::Fast, self.interval),
            (1, Group::Peers, self.interval * 2),
            (2, Group::Heavy, if self.screen == Screen::Mempool { HEAVY } else { HEAVY_OVERVIEW }.max(self.interval)),
            (3, Group::Template, TEMPLATE.max(self.interval)),
            (4, Group::Blocks, self.interval),
            (5, Group::Addresses, ADDRESSES.max(self.interval)),
            (6, Group::Node, NODE.max(self.interval)),
            (7, Group::NodeLog, NODE_LOG.max(self.interval)),
        ]
    }

    /// When the next group is due; the node log's only when it is read, so an idle collector
    /// doesn't wake every second for it.
    pub fn next_due(&self) -> Duration {
        let groups = if self.log.is_some() { self.due.len() } else { self.due.len() - 1 };
        self.due.iter().take(groups).copied().min().unwrap_or_default()
    }

    /// Runs every group due at `now` (time since start), with `unix` the time since 1970; returns
    /// whether anything was read, so an idle group doesn't send the UI a copy of what it has.
    pub fn step(&mut self, now: Duration, unix: u64) -> bool {
        let mut read = false;
        for (i, group, every) in self.groups() {
            let Some(due) = self.due.get(i).copied() else { continue };
            if due > now || (group == Group::NodeLog && self.log.is_none()) {
                continue;
            }
            let did = match group {
                Group::Fast => {
                    self.fast(now, unix);
                    true
                }
                Group::Peers => {
                    self.peers(now, unix);
                    true
                }
                Group::Heavy => self.heavy(),
                Group::Template => self.template(),
                Group::Blocks => self.older_blocks(),
                Group::Addresses => self.addresses(),
                Group::Node => self.node(),
                Group::NodeLog => self.node_log(now, unix),
            };
            read |= did;
            if let Some(last) = self.last.get_mut(i) {
                if did {
                    *last = Some((now, group.reads(self.screen)));
                } else if group == Group::Template {
                    // Off its screen the template is dropped, not kept: nothing read is left.
                    *last = None;
                }
            }
            if let Some(slot) = self.due.get_mut(i) {
                // On the next whole multiple of its period on the session clock: the rhythm doesn't
                // drift, and groups at the same period read together with the host's reader.
                *slot = crate::time::next_tick(now, every);
            }
        }
        read
    }

    /// Notes a failed call.
    fn failed(&mut self, call: &str, error: &RpcError) {
        self.overview.failures += 1;
        crate::warn!("{call}: {}", crate::log::chain(error));
    }

    /// Chain, mempool, traffic; the per-block reads when the tip changed.
    fn fast(&mut self, now: Duration, unix: u64) {
        let started = Instant::now();
        let answer = self.rpc.request(&GetBlockchainInfo);
        self.overview.latency.push(u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX));
        let mut chain = match answer {
            Ok(chain) => chain,
            Err(error) => {
                self.failed("getblockchaininfo", &error);
                self.overview.failing = true;
                return;
            }
        };
        self.mask_warnings(&mut chain.warnings);
        let found = self.watch.chain(&chain);
        self.record(unix, found);
        match self.rpc.request(&GetMempoolInfo) {
            Ok(mempool) => {
                let found = self.watch.mempool(&mempool);
                self.record(unix, found);
                let at = now.as_secs_f64();
                self.overview.histories.mempool_txs.push(at, mempool.size as f64);
                self.overview.histories.mempool_vbytes.push(at, mempool.bytes as f64);
                self.overview.histories.min_fee.push(at, mempool.mempoolminfee * 1e5);
                self.overview.mempool = Some(mempool);
            }
            Err(error) => self.failed("getmempoolinfo", &error),
        }
        match self.rpc.request(&GetNetTotals) {
            Ok(totals) => {
                self.traffic.add(now.as_secs_f64(), totals.totalbytesrecv, totals.totalbytessent);
                let rates = self.traffic.rates();
                let (down, up) = rates.unwrap_or((0.0, 0.0));
                self.overview.histories.download.push(now.as_secs_f64(), down);
                self.overview.histories.upload.push(now.as_secs_f64(), up);
                self.overview.traffic =
                    Some(Traffic { received: totals.totalbytesrecv, sent: totals.totalbytessent, rates });
            }
            Err(error) => self.failed("getnettotals", &error),
        }
        if chain.initialblockdownload {
            self.sync.add(now.as_secs_f64(), chain.blocks, chain.verificationprogress);
            self.overview.sync = self.sync.blocks_per_second().map(|speed| (speed, self.sync.eta_seconds()));
        } else {
            self.overview.sync = None;
        }
        let new_tip = self.tip.as_deref() != Some(chain.bestblockhash.as_str());
        let (height, hash, tip_time) = (chain.blocks, chain.bestblockhash.clone(), chain.time);
        let initial_download = chain.initialblockdownload;
        let previous = self.overview.chain.replace(chain).map(|old| (old.blocks, old.bestblockhash));
        self.overview.updated = Some(unix);
        self.overview.failing = false;
        if new_tip {
            // During the initial download blocks come by the thousand: no event for each.
            let moved = match (&previous, &self.tip) {
                (Some((from, old)), Some(_)) if !initial_download => Some((*from, self.moved(*from, old, height))),
                _ => None,
            };
            self.overview.new_block_at = moved.is_some().then_some(unix);
            self.tip_reads = 0;
            self.read_tip(height, &hash);
            self.per_block(height, tip_time);
            if let Some((from, moved)) = moved {
                let found = events::new_tip(from, height, moved, &self.overview.blocks);
                self.record(unix, found);
            }
            self.tip = Some(hash);
            // A new block changes the mempool and the next block: read the diagram and the
            // template at once; off the Mempool screen that drops the template, now out of date.
            for group in self.due.get_mut(2..=3).into_iter().flatten() {
                *group = now;
            }
        } else if self.tip_block.as_deref() != Some(hash.as_str()) && self.tip_reads < TIP_READS {
            // The tip's block couldn't be read when it came: once more.
            self.read_tip(height, &hash);
        }
    }

    /// How the tip moved from `from`, whose hash was `old`, to a new one at `to`: forward when the
    /// node still has `old` at its height, otherwise a reorganisation, whose depth is found among the
    /// blocks held. A failed read counts as forward, the usual case.
    fn moved(&mut self, from: u64, old: &str, to: u64) -> Moved {
        if to > from {
            match self.rpc.request(&GetBlockHash { height: from }) {
                Ok(hash) if hash.0 == old => return Moved::Ahead,
                Ok(_) => {}
                Err(error) => {
                    self.failed("getblockhash", &error);
                    return Moved::Ahead;
                }
            }
        }
        let held: Vec<(u64, String)> = self
            .overview
            .blocks
            .blocks()
            .iter()
            .filter(|b| b.stats.height <= from.min(to))
            .map(|b| (b.stats.height, b.stats.blockhash.clone()))
            .collect();
        let calls: Vec<GetBlockHash> = held.iter().map(|&(height, _)| GetBlockHash { height }).collect();
        let current: Vec<Option<String>> = match self.rpc.request_batch(&calls) {
            Ok(answers) => answers.into_iter().map(|answer| answer.ok().map(|hash| hash.0)).collect(),
            Err(error) => {
                self.failed("getblockhash", &error);
                Vec::new()
            }
        };
        let held: Vec<(u64, &str)> = held.iter().map(|(height, hash)| (*height, hash.as_str())).collect();
        let current: Vec<Option<&str>> = current.iter().map(Option::as_deref).collect();
        Moved::Reorg(events::fork(from, &held, &current))
    }

    /// The tip's statistics and miner, both of the block `hash`. When either can't be read, or the
    /// statistics, asked by height, are of another block because the tip moved in between, nothing
    /// is kept, and the next poll reads them again, up to [`TIP_READS`] times in all.
    fn read_tip(&mut self, height: u64, hash: &str) {
        self.tip_reads = self.tip_reads.saturating_add(1);
        let stats = match self.rpc.request(&GetBlockStats { height }) {
            Ok(stats) if stats.blockhash == hash => stats,
            Ok(_) => return,
            Err(error) => return self.failed("getblockstats", &error),
        };
        let block = match self.rpc.request(&GetBlock { hash: hash.to_owned() }) {
            Ok(block) => block,
            Err(error) => return self.failed("getblock", &error),
        };
        let tip = LastBlock { stats, miner: block_miner(&block), previous: block.previousblockhash };
        // Blocks that came since the newest held, read first so the chain stays whole rather than
        // being taken for a reorganisation and read again.
        let missing = self.overview.blocks.missing_below(height, BLOCKS_PER_READ);
        for block in self.read_blocks(&missing) {
            Arc::make_mut(&mut self.overview.blocks).tip(block);
        }
        Arc::make_mut(&mut self.overview.blocks).tip(tip.clone());
        self.overview.last_block = Some(tip);
        self.tip_block = Some(hash.to_owned());
    }

    /// The mining info, fee estimates and the epoch, read with each new tip.
    fn per_block(&mut self, height: u64, tip_time: u64) {
        match self.rpc.request(&GetMiningInfo) {
            Ok(mining) => self.overview.mining = Some(mining),
            Err(error) => self.failed("getmininginfo", &error),
        }
        for (slot, target) in self.overview.estimates.iter_mut().zip(fees::ESTIMATE_TARGETS) {
            *slot = match self.rpc.request(&EstimateSmartFee { target }) {
                Ok(estimate) => fees::estimate_sats_per_vbyte(&estimate),
                Err(error) => {
                    self.overview.failures += 1;
                    crate::warn!("estimatesmartfee: {}", crate::log::chain(&error));
                    None
                }
            };
        }
        let start = height - height % chain::EPOCH_BLOCKS;
        let start_time = match self.epoch_start {
            Some((known, time)) if known == start => Some(time),
            _ => {
                let header = self
                    .rpc
                    .request(&GetBlockHash { height: start })
                    .and_then(|hash| self.rpc.request(&GetBlockHeader { hash: hash.0 }));
                match header {
                    Ok(header) => {
                        self.epoch_start = Some((start, header.time));
                        Some(header.time)
                    }
                    Err(error) => {
                        self.failed("getblockheader", &error);
                        None
                    }
                }
            }
        };
        self.overview.epoch = start_time.map(|time| chain::epoch(height, time, tip_time));
    }

    /// Network info always; the peer list while a screen shows it, at `now` on the collector's clock
    /// and `unix` seconds since 1970.
    fn peers(&mut self, now: Duration, unix: u64) {
        match self.rpc.request(&GetNetworkInfo) {
            Ok(mut network) => {
                self.mask_warnings(&mut network.warnings);
                let found = self.watch.network(&network);
                self.record(unix, found);
                self.overview.histories.peers.push(now.as_secs_f64(), f64::from(network.connections));
                self.overview.network = Some(network);
            }
            Err(error) => self.failed("getnetworkinfo", &error),
        }
        if matches!(self.screen, Screen::Overview | Screen::Peers | Screen::Events | Screen::Node) {
            match self.rpc.request(&GetPeerInfo) {
                Ok(Limited(list)) => {
                    self.overview.peers = Some(peers::summarize(&list));
                    let found = Arc::make_mut(&mut self.overview.peer_list).update(list, now.as_secs_f64(), unix);
                    self.record(unix, found.into_iter().map(Kind::Peer).collect());
                }
                Err(error) => self.failed("getpeerinfo", &error),
            }
        }
    }

    /// The node's new log lines, once its path is known; returns whether anything changed.
    fn node_log(&mut self, now: Duration, unix: u64) -> bool {
        let Some(log) = &mut self.log else { return false };
        if log.tail.is_none() {
            if now < log.lookup {
                return false;
            }
            log.lookup = now + NODE_LOG_LOOKUP;
            match self.rpc.request(&GetRpcInfo) {
                Ok(info) if !info.logpath.is_empty() => {
                    let given = PathBuf::from(info.logpath);
                    if !same_file(&given, &log.expected) {
                        let state = NodeLog::Unreadable(
                            given,
                            "not the log in the node's data directory: give --datadir, or set debuglogfile in bitcoin.conf"
                                .to_owned(),
                        );
                        let changed = self.overview.node_log != state;
                        if changed {
                            crate::warn!(
                                "the node's log: getrpcinfo gives a path other than {}; not read",
                                crate::sanitize::for_message(&log.expected.to_string_lossy())
                            );
                        }
                        self.overview.node_log = state;
                        return changed;
                    }
                    if let Some(log) = &mut self.log {
                        log.tail = Some(crate::nodelog::Tail::new(log.expected.clone()));
                    }
                }
                Ok(_) => return false,
                Err(error) => {
                    self.failed("getrpcinfo", &error);
                    return false;
                }
            }
        }
        let Some(log) = &mut self.log else { return false };
        let hide = log.hide;
        let Some(tail) = &mut log.tail else { return false };
        let path = tail.path().to_path_buf();
        let lines = match tail.poll() {
            Ok(lines) => lines,
            Err(error) => {
                let state = NodeLog::Unreadable(path.clone(), error.to_string());
                if self.overview.node_log == state {
                    return false;
                }
                crate::warn!("the node's log {}: {error}", crate::sanitize::for_message(&path.to_string_lossy()));
                self.overview.node_log = state;
                return true;
            }
        };
        if !lines.is_empty() && !log.checked {
            // Core writes the time at the start of its lines; a file none of whose first lines has
            // one isn't its log. Not only the first: after the cut near the end of
            // a large log, the first whole line may continue a message.
            if !lines.iter().take(NODE_LOG_LINES_CHECKED).any(|line| crate::nodelog::parse(line).time.is_some()) {
                log.tail = None;
                log.lookup = now + NODE_LOG_LOOKUP;
                let state = NodeLog::Unreadable(
                    path,
                    "not a Bitcoin Core log: its lines have no time (or the node runs with -logtimestamps=0)"
                        .to_owned(),
                );
                let changed = self.overview.node_log != state;
                self.overview.node_log = state;
                return changed;
            }
            log.checked = true;
        }
        let reading = NodeLog::Reading(path);
        let changed = self.overview.node_log != reading;
        self.overview.node_log = reading;
        if lines.is_empty() {
            return changed;
        }
        let mut found = Vec::new();
        let kept = Arc::make_mut(&mut self.overview.log_lines);
        // Only the last lines stay in the raw tail; masking the others would cost for nothing.
        let first_kept = lines.len().saturating_sub(NODE_LOG_LINES_KEPT);
        for (at, line) in lines.iter().enumerate() {
            if at >= first_kept {
                let shown = if hide { crate::nodelog::mask_bounded(line, MASKED_BYTES) } else { line.clone() };
                if kept.len() >= NODE_LOG_LINES_KEPT {
                    kept.pop_front();
                }
                kept.push_back(crate::nodelog::LogLine::new(events::bounded_to(&shown, NODE_LOG_LINE_KEPT_BYTES)));
            }
            let parsed = crate::nodelog::parse(line);
            if let Some((severity, text)) = crate::nodelog::classify(&parsed) {
                let text = crate::nodelog::event_text(&text, hide);
                // A line stamped in the future is taken as now, so it can't stay at the top or keep the
                // banner up.
                found.push((parsed.time.map_or(unix, |time| time.min(unix)), Kind::Log { severity, text }));
            }
        }
        if !found.is_empty() {
            let list = Arc::make_mut(&mut self.overview.events);
            for (time, kind) in found {
                list.push(time, kind);
            }
        }
        true
    }

    /// While the Peers screen is open: the address manager's counts and the bans. Returns whether
    /// it read.
    fn addresses(&mut self) -> bool {
        if !matches!(self.screen, Screen::Peers | Screen::Node) {
            return false;
        }
        match self.rpc.request(&GetAddrmanInfo) {
            Ok(counts) => Arc::make_mut(&mut self.overview.peer_list).addrman = Some(counts.0),
            Err(error) => self.failed("getaddrmaninfo", &error),
        }
        match self.rpc.request(&ListBanned) {
            Ok(banned) => Arc::make_mut(&mut self.overview.peer_list).banned = Some(peers::Bans::of(&banned.0)),
            Err(error) => self.failed("listbanned", &error),
        }
        true
    }

    /// While the Node screen is open: the node's uptime, indexes, chain tips and private broadcast.
    /// Returns whether it read.
    fn node(&mut self) -> bool {
        if self.screen != Screen::Node {
            return false;
        }
        match self.rpc.request(&Uptime) {
            Ok(seconds) => self.overview.node.uptime = Some(seconds),
            Err(error) => self.failed("uptime", &error),
        }
        match self.rpc.request(&GetIndexInfo) {
            Ok(indexes) => self.overview.node.indexes = Some(indexes.0.into_iter().collect()),
            Err(error) => self.failed("getindexinfo", &error),
        }
        match self.rpc.request(&GetChainTips) {
            Ok(tips) => self.overview.node.tips = Some(node::tips(&tips.0)),
            Err(error) => self.failed("getchaintips", &error),
        }
        self.overview.node.private_broadcast = match self.rpc.request(&GetPrivateBroadcastInfo) {
            Ok(info) => PrivateBroadcast::Queued(info.transactions.0.len()),
            // Core's answer when `-privatebroadcast` is off; not a failure.
            Err(RpcError::Node { message, .. }) if message.contains("not enabled") => PrivateBroadcast::Off,
            Err(error) => {
                self.failed("getprivatebroadcastinfo", &error);
                PrivateBroadcast::Unknown
            }
        };
        true
    }

    /// While the Blocks screen is open and fewer than [`blocks::RECENT`] blocks are held, or the
    /// overview, whose recent blocks show a dozen, and fewer than [`BLOCKS_PER_READ`]: the next
    /// [`BLOCKS_PER_READ`] older ones, their statistics in one batch and their miners in another.
    /// Returns whether it read.
    fn older_blocks(&mut self) -> bool {
        let wanted = match self.screen {
            Screen::Blocks => true,
            Screen::Overview => self.overview.blocks.blocks().len() < BLOCKS_PER_READ,
            _ => false,
        };
        if !wanted {
            return false;
        }
        if self.blocks_backoff > 0 {
            self.blocks_backoff -= 1;
            return false;
        }
        let heights = self.overview.blocks.wanted(self.blocks_batch);
        if heights.is_empty() {
            return false;
        }
        let older = self.read_blocks(&heights);
        let read = older.len();
        let added = Arc::make_mut(&mut self.overview.blocks).extend(older);
        if read < heights.len() || added == 0 {
            // A batch too large for the answer's limit, a node that failed, or a chain that moved:
            // smaller batches, then a pause.
            self.blocks_batch = (self.blocks_batch / 2).max(1);
            self.blocks_failures += 1;
            if self.blocks_failures >= BLOCKS_FAILURES {
                crate::warn!("older blocks keep failing; trying again in a minute");
                self.blocks_failures = 0;
                self.blocks_backoff = BLOCKS_BACKOFF;
            }
        } else {
            self.blocks_failures = 0;
            self.blocks_batch = (self.blocks_batch * 2).min(BLOCKS_PER_READ);
        }
        if added < read {
            crate::debug!("{} older blocks didn't follow the chain held; read again next time", read - added);
        }
        true
    }

    /// The blocks at `heights`, in that order: their statistics in one batch and their miners and
    /// parents in another. Stops at the first that couldn't be read, so no gap is left.
    fn read_blocks(&mut self, heights: &[u64]) -> Vec<LastBlock> {
        let calls: Vec<GetBlockStats> = heights.iter().map(|&height| GetBlockStats { height }).collect();
        let stats = match self.rpc.request_batch(&calls) {
            Ok(stats) => stats,
            Err(error) => {
                self.failed("getblockstats", &error);
                return Vec::new();
            }
        };
        let stats: Vec<BlockStats> = stats.into_iter().map_while(Result::ok).collect();
        let calls: Vec<GetBlock> = stats.iter().map(|s| GetBlock { hash: s.blockhash.clone() }).collect();
        let blocks = match self.rpc.request_batch(&calls) {
            Ok(blocks) => blocks,
            Err(error) => {
                self.failed("getblock", &error);
                return Vec::new();
            }
        };
        stats
            .into_iter()
            .zip(blocks)
            .map_while(|(stats, block)| {
                let block = block.ok()?;
                Some(LastBlock { stats, miner: block_miner(&block), previous: block.previousblockhash })
            })
            .collect()
    }

    /// The block template while the Mempool screen is open; returns whether it was read. Other
    /// screens drop it, so it isn't copied into every update.
    fn template(&mut self) -> bool {
        if self.screen != Screen::Mempool {
            self.overview.template = None;
            return false;
        }
        match self.rpc.request(&GetBlockTemplate) {
            Ok(template) => self.overview.template = Some(fees::project_from_template(&template)),
            Err(error) => self.failed("getblocktemplate", &error),
        }
        true
    }

    /// The fee-rate diagram while a screen shows it; returns whether it was read.
    fn heavy(&mut self) -> bool {
        if !matches!(self.screen, Screen::Overview | Screen::Mempool) {
            return false;
        }
        match self.rpc.request(&GetMempoolFeeRateDiagram) {
            Ok(Limited(diagram)) => {
                self.overview.projection = Arc::new(projected::Projection::of(&diagram));
                self.overview.diagram = Arc::new(diagram);
            }
            Err(error) => self.failed("getmempoolfeeratediagram", &error),
        }
        true
    }
}

/// Whether `given`, a path the node sent, is `expected`: absolute, and the same path or the same
/// file once links are followed.
fn same_file(given: &Path, expected: &Path) -> bool {
    given.is_absolute()
        && (given == expected
            || std::fs::canonicalize(given).ok().zip(std::fs::canonicalize(expected).ok()).is_some_and(|(a, b)| a == b))
}

/// The miner named in `block`'s coinbase, or nothing when it has none.
fn block_miner(block: &crate::rpc::types::Block) -> String {
    block.coinbase_tx.as_ref().map(|tx| miner::miner(&tx.coinbase)).unwrap_or_default()
}

/// What a background thread tells the UI.
#[derive(Clone, Debug)]
pub enum Update {
    /// A new reading of the node.
    Overview(Box<Overview>),
    /// A new reading of the host.
    System(Box<crate::system::Sample>),
    /// The outcome of a price fetch: the prices, or why they couldn't be fetched.
    Price(Result<crate::price::Prices, String>),
}

/// What the UI tells the collector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// The user switched to this screen.
    Show(Screen),
    /// The user changed the interval.
    Interval(Duration),
}

/// How many updates wait for the UI at most. A UI that falls behind, say on a write stalled over
/// SSH, misses the node's and the host's readings rather than letting them pile up in memory: each
/// one is a whole reading, and a newer one follows within an interval. The price, read every five
/// minutes, waits for room instead.
pub const UPDATES_QUEUED: usize = 16;

/// Hands `update` to the UI, or drops it when [`UPDATES_QUEUED`] are already waiting; false once the
/// UI has gone.
fn deliver(updates: &SyncSender<Update>, update: Update) -> bool {
    match updates.try_send(update) {
        Ok(()) => true,
        Err(TrySendError::Full(_)) => {
            crate::debug!("the UI is behind: an update was dropped");
            true
        }
        Err(TrySendError::Disconnected(_)) => false,
    }
}

/// Runs a collector for `rpc` on its own thread, sending an update after every read and taking the
/// screen shown from `commands`; with `node_log` as `Some(path)` it reads the node's log at `path`
/// too, once the node confirms it. With `hide`, addresses are masked in the log and the node's
/// warnings. It stops when either channel is closed.
pub fn spawn<R: Rpc + Send + 'static>(
    rpc: R,
    interval: Duration,
    hide: bool,
    node_log: Option<PathBuf>,
    updates: SyncSender<Update>,
    commands: Receiver<Command>,
) -> io::Result<JoinHandle<()>> {
    crate::log::crash::spawn("collector", move || {
        let mut collector = Collector::new(rpc);
        collector.set_interval(interval, crate::time::session());
        if hide {
            collector.hide_addresses();
        }
        if let Some(path) = node_log {
            collector.read_node_log(path, hide);
        }
        loop {
            if collector.step(crate::time::session(), crate::time::now())
                && !deliver(&updates, Update::Overview(Box::new(collector.overview().clone())))
            {
                return;
            }
            let wait = collector.next_due().saturating_sub(crate::time::session());
            match commands.recv_timeout(wait) {
                Ok(Command::Show(screen)) => collector.show(screen, crate::time::session()),
                Ok(Command::Interval(interval)) => collector.set_interval(interval, crate::time::session()),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    })
}

/// Reads the host on its own thread on every tick of `interval` on the session clock, with
/// the disks and processes while `details` is set (the Node screen is open), until the UI goes
/// away. A new interval from `intervals` sets the next tick, as the collector's does, so the node's
/// and the host's readings stay together.
pub fn spawn_system(
    datadir: Option<PathBuf>,
    interval: Duration,
    intervals: Receiver<Duration>,
    details: Arc<std::sync::atomic::AtomicBool>,
    updates: SyncSender<Update>,
) -> io::Result<JoinHandle<()>> {
    crate::log::crash::spawn("system", move || {
        let mut reader = crate::system::Reader::new(datadir);
        let mut interval = clamp_interval(interval);
        loop {
            let at = crate::time::session();
            let Some(mut sample) = reader.sample(details.load(std::sync::atomic::Ordering::Relaxed)) else { return };
            sample.at = at.as_secs_f64();
            if !deliver(&updates, Update::System(Box::new(sample))) {
                return;
            }
            // Until the interval's next tick, which a new interval moves.
            loop {
                let now = crate::time::session();
                match intervals.recv_timeout(crate::time::next_tick(now, interval).saturating_sub(now)) {
                    Ok(new) => interval = clamp_interval(new),
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        }
    })
}

/// Fetches the price on its own thread along `route`: once at start, then every five
/// minutes with a random spread, until the UI goes away or `stop` is closed, which also ends the
/// wait between two fetches. Nothing runs when the route is off.
///
/// The thread's SOCKS credentials are a [`crate::secret::Secret`], wiped when the thread ends: a
/// thread still asleep when the process exits would never wipe them. `done` is closed once they
/// are, or at once when nothing runs, so the UI can wait for that on closing.
pub fn spawn_price(
    route: crate::price::Route,
    updates: SyncSender<Update>,
    stop: Receiver<()>,
    done: Sender<()>,
) -> io::Result<()> {
    use crate::net::socks::Credentials;
    if matches!(route, crate::price::Route::Off(_)) {
        return Ok(());
    }
    // One set of SOCKS credentials for the session, so Tor keeps one circuit for it.
    let credentials = Credentials::random()?;
    crate::log::crash::spawn("price", move || {
        fetch_prices(&route, &credentials, &updates, &stop);
        // Closed only once the credentials are wiped.
        drop(credentials);
        drop(done);
    })
    .map(drop)
}

/// The price thread's work: a fetch, then a wait, until the UI goes away or `stop` is closed.
fn fetch_prices(
    route: &crate::price::Route,
    credentials: &crate::net::socks::Credentials,
    updates: &SyncSender<Update>,
    stop: &Receiver<()>,
) {
    let connector = crate::net::connector::Connector::new(route.endpoints());
    loop {
        let result = crate::price::fetch(&connector, route, credentials).map_err(|error| {
            let message = crate::log::chain(&error);
            crate::warn!("price: {message}");
            message
        });
        // Waits for room rather than dropping it: a price comes every five minutes, and the
        // thread only sleeps meanwhile, so nothing piles up.
        if updates.send(Update::Price(result)).is_err() {
            return;
        }
        let random = crate::rand::u64().unwrap_or(0);
        if let Err(RecvTimeoutError::Disconnected) | Ok(()) = stop.recv_timeout(crate::price::next_refresh(random)) {
            return;
        }
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_in_result, reason = "the test double fails the test on a poisoned lock")]
mod tests {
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
            assert!(
                blocks > 0 && failures <= u64::from(TIP_READS) * (blocks + 1),
                "{fail}: {failures} in {blocks} blocks"
            );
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
        assert_eq!(calls.lock().unwrap().get("getpeerinfo"), Some(&1));
        assert_eq!(collector.overview().histories.peers.len(), 16);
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
        let first = list.peers().first().unwrap().id;
        assert!(
            list.traffic(first)
                .is_some_and(|t| t.len() > 30 && t.received().series(1.0, 1000, 0.0).iter().all(|&r| r > 0.0))
        );
        // The simulated feeler connected and left at least once in two and a half minutes.
        let feeler =
            |connected: bool| {
                collector.overview().events.iter().any(
                    |e| matches!(e.kind, Kind::Peer(p) if p.connected == connected && p.connection_type == "feeler"),
                )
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

    /// Traffic rates and histories build up second by second.
    #[test]
    fn histories() {
        let (mut collector, clock, _) = collector();
        run(&mut collector, &clock, 0, 20);
        let overview = collector.overview();
        assert_eq!(overview.histories.download.len(), 10);
        assert_eq!(overview.histories.mempool_txs.len(), 10);
        assert!(overview.traffic.is_some_and(|t| t.rates.is_some()));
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
        std::fs::write(&path, include_str!("../tests/fixtures/core/debug.log")).unwrap();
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
        assert_eq!(overview.log_lines.len(), include_str!("../tests/fixtures/core/debug.log").lines().count());
        let found: Vec<String> = overview
            .events
            .iter()
            .filter(|e| e.kind.source() == events::Source::Log)
            .map(|e| e.kind.to_string())
            .collect();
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
        std::fs::write(&log, include_str!("../tests/fixtures/core/debug.log")).unwrap();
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
        assert!(
            overview.log_lines.is_empty() && overview.events.iter().all(|e| e.kind.source() != events::Source::Log)
        );
    }
}
