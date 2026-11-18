//! Integration tests against a real Bitcoin Core on regtest.
//!
//! They run only when `BITCOIN_BIN` names a directory holding `bitcoind` and `bitcoin-cli`; CI
//! downloads a pinned release for them and checks its hash. Without it they say so and
//! pass, so `cargo test` needs no node and downloads nothing.
//!
//! The node runs in a data directory of its own under the build's temporary directory, listening
//! on no network and answering RPC on loopback only. `bitcoin-cli` makes a chain, a wallet and a
//! few transactions; then the node restarts with the `rpcwhitelist` lines the README gives, so
//! bitcoindtop reads it as a dedicated user would, and every reader of the collector, on every
//! screen, must get its answer.

#![expect(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "the test starts the node it reads, writes its configuration and finds a free port"
)]
#![expect(clippy::expect_used, reason = "test helpers fail the test on error")]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bitcoindtop::collector::{Collector, NodeLog, Overview};
use bitcoindtop::model::projected;
use bitcoindtop::net::connector::{Connector, Endpoints};
use bitcoindtop::node::Network;
use bitcoindtop::node::settings::{self, Requested};
use bitcoindtop::rpc::{self, Auth, Client};
use bitcoindtop::ui::app::Screen;

/// How long the node may take to start answering.
const START: Duration = Duration::from_secs(90);
/// Blocks mined at the start: past coinbase maturity, so the wallet can spend.
const BLOCKS: u64 = 110;
/// Transactions sent, each at its own fee rate, so the mempool has a few.
const SENT: [u32; 5] = [1, 2, 5, 12, 40];

/// A node on regtest, stopped when dropped, whatever the test did.
struct Node {
    /// The `bitcoind` process.
    child: Child,
    /// The directory of `bitcoind` and `bitcoin-cli`.
    bin: PathBuf,
    /// Its data directory.
    datadir: PathBuf,
}

impl Node {
    /// Starts `bitcoind` on `datadir`.
    fn start(bin: &Path, datadir: &Path) -> Self {
        let child = Command::new(bin.join("bitcoind"))
            .arg(format!("-datadir={}", datadir.display()))
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("bitcoind starts");
        Self { child, bin: bin.to_owned(), datadir: datadir.to_owned() }
    }

    /// `bitcoin-cli` with `args`, its output trimmed; the test fails if it does.
    fn cli(&self, args: &[&str]) -> String {
        let output = Command::new(self.bin.join("bitcoin-cli"))
            .arg(format!("-datadir={}", self.datadir.display()))
            .args(args)
            .output()
            .expect("bitcoin-cli runs");
        assert!(output.status.success(), "bitcoin-cli {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    /// Asks the node to stop and waits until it has.
    fn stop(mut self) {
        self.cli(&["stop"]);
        let deadline = Instant::now() + START;
        while self.child.try_wait().expect("bitcoind's state").is_none() {
            assert!(Instant::now() < deadline, "bitcoind didn't stop");
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        // Already stopped after `stop`; otherwise the test failed, and the node must not outlive it.
        if matches!(self.child.try_wait(), Ok(None)) {
            self.child.kill().ok();
            self.child.wait().ok();
        }
    }
}

/// The directory of `bitcoind` and `bitcoin-cli`, if the test is to run. With `REQUIRE_REGTEST`
/// set, as in CI, the test fails without one rather than passing unrun.
fn bin() -> Option<PathBuf> {
    let Some(bin) = std::env::var_os("BITCOIN_BIN") else {
        assert!(std::env::var_os("REQUIRE_REGTEST").is_none(), "REQUIRE_REGTEST is set but BITCOIN_BIN isn't");
        return None;
    };
    let bin = PathBuf::from(bin);
    assert!(bin.join("bitcoind").is_file() && bin.join("bitcoin-cli").is_file(), "BITCOIN_BIN: {}", bin.display());
    Some(bin)
}

/// A port nothing listens on now; another program could take it before the node does, which in
/// a CI runner only makes the test fail and run again.
fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port");
    listener.local_addr().expect("its address").port()
}

/// Seconds since 1970.
fn unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// `bitcoin.conf` for a node on loopback only, with the indexes the Node screen lists, and `extra`.
fn write_conf(datadir: &Path, port: u16, extra: &str) {
    let conf = format!(
        "regtest=1\n[regtest]\nserver=1\nlisten=0\ndnsseed=0\nrpcbind=127.0.0.1\nrpcallowip=127.0.0.1\n\
         rpcport={port}\ntxindex=1\nblockfilterindex=1\nfallbackfee=0.0001\n{extra}"
    );
    std::fs::write(datadir.join("bitcoin.conf"), conf).expect("bitcoin.conf written");
}

/// The node at `datadir` as bitcoindtop finds it: its `bitcoin.conf`, cookie and log.
fn settings(datadir: &Path) -> settings::Settings {
    let requested =
        Requested { network: Some(Network::Regtest), datadir: Some(datadir.to_owned()), ..Requested::default() };
    settings::resolve(&requested, |_| None).expect("the node's settings")
}

/// A client for the node, as `bitcoindtop` builds one.
fn client(settings: &settings::Settings) -> Client<Connector> {
    let endpoint = settings.endpoint.clone();
    let connector = Connector::new(Endpoints { rpc: Some(endpoint.clone()), ..Endpoints::default() });
    let auth = Auth { password: None, cookie: settings.cookie.clone(), local: true };
    Client::new(connector, endpoint.to_string(), auth)
}

/// A chain, a wallet and a mempool made with `bitcoin-cli`, then every reader of the collector
/// against the restarted node, as a user limited to the README's `rpcwhitelist` reads it.
#[test]
fn regtest_node() {
    let Some(bin) = bin() else {
        let note = "regtest_node skipped: set BITCOIN_BIN to a directory with bitcoind and bitcoin-cli\n";
        std::io::Write::write_all(&mut std::io::stderr(), note.as_bytes()).ok();
        return;
    };
    let datadir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("regtest-{}", std::process::id()));
    std::fs::remove_dir_all(&datadir).ok();
    std::fs::create_dir_all(&datadir).expect("a data directory");
    let port = free_port();

    // The chain and the mempool, with every RPC open to bitcoin-cli.
    write_conf(&datadir, port, "");
    let node = Node::start(&bin, &datadir);
    node.cli(&["-rpcwait", &format!("-rpcwaittimeout={}", START.as_secs()), "createwallet", "test"]);
    let address = node.cli(&["getnewaddress"]);
    node.cli(&["generatetoaddress", &BLOCKS.to_string(), &address]);
    for rate in SENT {
        node.cli(&[
            "-named",
            "sendtoaddress",
            &format!("address={address}"),
            "amount=0.1",
            &format!("fee_rate={rate}"),
        ]);
    }
    assert!(node.cli(&["getmempoolinfo"]).contains("\"size\": 5,"), "five transactions in the mempool");
    // Stopping writes the mempool, which the node loads again when it restarts.
    node.stop();

    // The same node, limited to the methods bitcoindtop may call (README, rpcwhitelist).
    let whitelist = rpc::whitelist_lines("__cookie__");
    write_conf(&datadir, port, &whitelist);
    let _node = Node::start(&bin, &datadir);
    let settings = settings(&datadir);
    let client = client(&settings);
    let deadline = Instant::now() + START;
    let status = loop {
        match rpc::info::check_node(&client) {
            Ok(status) => break status,
            Err(error) => {
                assert!(Instant::now() < deadline, "the node didn't answer: {error}");
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    };
    assert!(status.version >= 310_000, "{status}");
    assert_eq!((status.chain.as_str(), status.blocks), ("regtest", BLOCKS));

    // Each screen in turn, kept open until what it reads has arrived, each read on its schedule.
    let mut collector = Collector::new(client);
    let log = settings.debug_log.clone().expect("the node's log, on this host");
    collector.read_node_log(log.clone(), false);
    let start = Instant::now();
    let mut open = |screen: Screen, arrived: &dyn Fn(&Overview) -> bool| {
        collector.show(screen, start.elapsed());
        let deadline = Instant::now() + START;
        loop {
            collector.step(start.elapsed(), unix());
            if arrived(collector.overview()) {
                break;
            }
            assert!(Instant::now() < deadline, "{screen:?}: its reads didn't arrive");
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    // The overview, until the mempool written at the stop is back.
    open(Screen::Overview, &|o| {
        o.mempool.as_ref().is_some_and(|m| m.size == 5)
            && o.diagram.len() > 1
            && o.peers.is_some()
            && o.last_block.as_ref().is_some_and(|b| b.stats.height == BLOCKS)
    });
    open(Screen::Peers, &|o| o.peers.is_some());
    // The block template, read only while the Mempool screen is open.
    open(Screen::Mempool, &|o| o.template.is_some());
    open(Screen::Blocks, &|o| o.blocks.blocks().len() > 1 && o.mining.is_some() && o.epoch.is_some());
    open(Screen::Node, &|o| {
        o.node.indexes.as_ref().is_some_and(|i| i.iter().all(|(_, info)| info.synced))
            && o.node.tips.is_some()
            && o.node.uptime.is_some()
    });
    open(Screen::Events, &|o| matches!(o.node_log, NodeLog::Reading(_)) && !o.log_lines.is_empty());

    let o = collector.overview();
    assert!(!o.failing && o.failures == 0, "reads failed: {} failures", o.failures);
    let chain = o.chain.as_ref().expect("getblockchaininfo");
    assert_eq!((chain.chain.as_str(), chain.blocks, chain.headers), ("regtest", BLOCKS, BLOCKS));
    assert!(!chain.initialblockdownload);
    let mempool = o.mempool.as_ref().expect("getmempoolinfo");
    assert_eq!(mempool.size, 5, "the mempool came back");
    assert!(o.network.as_ref().is_some_and(|n| n.version >= 310_000), "getnetworkinfo");
    assert!(o.peers.is_some(), "getpeerinfo, with no peers");
    assert!(o.mining.is_some(), "getmininginfo");
    assert!(o.traffic.is_some(), "getnettotals");
    let last = o.last_block.as_ref().expect("the last block, from getblock and getblockstats");
    assert_eq!(last.stats.height, BLOCKS);
    assert!(o.blocks.blocks().len() > 1, "older blocks for the Blocks screen");
    assert!(o.epoch.is_some(), "the difficulty epoch");

    // The fee-rate diagram holds the five transactions, best first, so the projected block does.
    assert!(!o.diagram.is_empty(), "getmempoolfeeratediagram");
    let blocks = projected::blocks(&o.diagram, 8);
    assert_eq!(blocks.len(), 1, "five small transactions make one block");
    let first = blocks.first().expect("a projected block");
    assert!((first.max_rate - 40.0).abs() < 1.0 && (first.min_rate - 1.0).abs() < 0.5, "{first:?}");

    // The Node screen's reads.
    let indexes = o.node.indexes.as_ref().expect("getindexinfo");
    for name in ["txindex", "basic block filter index"] {
        assert!(indexes.iter().any(|(n, info)| n == name && info.synced), "{name} in {indexes:?}");
    }
    assert!(o.node.tips.as_ref().is_some_and(|t| !t.is_empty()), "getchaintips");
    assert!(o.node.uptime.is_some(), "uptime");
    assert!(o.latency.median_and_max().is_some(), "the RPC latency");

    // The node's log, found where bitcoin.conf puts it and confirmed by getrpcinfo.
    assert_eq!(o.node_log, NodeLog::Reading(log));
    assert!(!o.log_lines.is_empty(), "lines read from debug.log");

    // With output redirected, bitcoindtop prints a summary of the node and succeeds.
    let datadir_arg = datadir.to_string_lossy().into_owned();
    let out = Command::new(env!("CARGO_BIN_EXE_bitcoindtop"))
        .args(["--no-config", "--no-price", "--network", "regtest", "--datadir", &datadir_arg])
        .stdin(Stdio::null())
        .output()
        .expect("bitcoindtop ran");
    let summary = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{summary}{}", String::from_utf8_lossy(&out.stderr));
    assert!(summary.lines().any(|line| line.starts_with("Chain") && line.contains("regtest")), "{summary}");
}
