//! The screens at every size, as text snapshots (`tests/snapshots/`), and the
//! escape sequences a frame sends at each colour depth.
//!
//! Snapshots are reviewed like code: a change to a screen shows up as a change to its file. To
//! update them after an intended change, run the tests with `INSTA_UPDATE=always` and read the diff.

#![expect(clippy::unwrap_used, reason = "test helpers fail the test on error")]

use std::cell::RefCell;
use std::io::{self, Write};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use bitcoindtop::collector::{Collector, Overview, Update};
use bitcoindtop::log::Level;
use bitcoindtop::log::recent::Recent;
use bitcoindtop::price;
use bitcoindtop::rpc::sim::SimulatedNode;
use bitcoindtop::system::{Memory, Sample};
use bitcoindtop::ui::app::{App, Screen, Status};
use bitcoindtop::ui::screens;
use bitcoindtop::ui::term::Depth;
use bitcoindtop::ui::term::palette::Palette;
use bitcoindtop::ui::theme::{Source, Theme, bundled};
use bitcoindtop::ui::widgets::Symbols;
use ratatui::backend::{CrosstermBackend, TestBackend};
use ratatui::layout::Rect;
use ratatui::{Terminal, TerminalOptions, Viewport};

/// Every size tested: too small, the strip and compact, then the regular classes.
const SIZES: [(u16, u16); 12] = [
    (36, 10),
    (120, 4),
    (50, 1),
    (40, 12),
    (59, 47),
    (80, 23),
    (80, 24),
    (100, 30),
    (120, 40),
    (160, 23),
    (160, 48),
    (240, 67),
];

/// An app with a known node, as the footer shows it.
fn app(screen: Screen, help: bool) -> App {
    App {
        screen,
        help,
        status: Status { updated: Some(1), alerts: 2, ..Status::of_node(310_000, "main") },
        about: "Theme terminal · colours 256 (from TERM) · braille graphs".to_owned(),
        interval: bitcoindtop::collector::DEFAULT_INTERVAL,
        ..App::default()
    }
}

/// An app fed as on a real run: five simulated minutes of the collector on the simulated node,
/// a host reading, a CPU history and a price. Everything is fixed, so the snapshots are stable.
fn live(screen: Screen) -> App {
    let start = 1_800_000_000;
    let clock = Arc::new(AtomicU64::new(start + 3 * 3600));
    let read = Arc::clone(&clock);
    let node = SimulatedNode::new(start, Arc::new(move || read.load(Ordering::SeqCst)));
    let mut collector = Collector::new(node);
    collector.show(screen, Duration::ZERO);
    let mut app = app(screen, false);
    // Every reading reaches the app, as the collector sends it.
    for second in 0..300 {
        clock.fetch_add(1, Ordering::SeqCst);
        collector.step(Duration::from_secs(second), clock.load(Ordering::SeqCst));
        app.apply(Update::Overview(Box::new(collector.overview().clone())));
    }
    let now = clock.load(Ordering::SeqCst);
    app.now = now;
    let gib = 1024 * 1024 * 1024;
    app.system = Some(Box::new(Sample {
        at: 958.0,
        cpu: Some((0.12, vec![0.1, 0.2, 0.05, 0.13])),
        memory: Some(Memory {
            total: 8 * gib,
            available: 5 * gib,
            free: gib,
            cached: 3 * gib + gib / 2,
            swap_total: 2 * gib,
            swap_free: 2 * gib,
        }),
        load: Some([0.84, 0.91, 0.77]),
        frequency: Some((1800, 2400)),
        cores: 4,
        temperature: Some(52.0),
        disk: Some((412 * gib, 1024 * gib)),
        uptime: Some(14 * 86_400 + 6 * 3600),
        disk_io: Some((2.0e6, 5.0e5)),
        mounts: None,
        processes: None,
    }));
    for i in 0..480_u32 {
        // Read every 2 s, the default interval.
        let at = f64::from(i) * 2.0;
        app.cpu.push(at, 0.1 + 0.08 * (f64::from(i) / 9.0).sin().abs());
        app.disk_read.push(at, 4.0e6 * (f64::from(i) / 13.0).sin().abs());
        app.disk_write.push(at, 1.0e6 * (f64::from(i) / 7.0).cos().abs());
    }
    let prices = price::parse_prices(br#"{"time": 1800010000, "USD": 69559, "EUR": 64012}"#).unwrap();
    app.price.record(Ok::<_, String>(prices), Instant::now());
    app
}

/// The text of `app` drawn at `width` × `height`.
fn render(app: &App, width: u16, height: u16) -> String {
    let theme = Theme::new(&Source::Terminal, Depth::C256, &Palette::default());
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| screens::draw(frame, app, &theme, Symbols::Braille)).unwrap();
    let buffer = terminal.backend().buffer();
    let mut text = String::new();
    for y in 0..height {
        for x in 0..width {
            text.push_str(buffer[(x, y)].symbol());
        }
        text.push('\n');
    }
    text
}

/// The overview at every size, with data.
#[test]
fn every_size() {
    let app = live(Screen::Overview);
    for (width, height) in SIZES {
        insta::assert_snapshot!(format!("overview_{width}x{height}"), render(&app, width, height));
    }
}

/// The traffic graphs end at their newest reading, at the panel's right edge, and both show down
/// to the fewest rows the panel has.
#[test]
fn traffic_to_the_edge() {
    let mut app = live(Screen::Overview);
    let at = app.clock;
    app.histories.download.push(at, 1e9);
    app.histories.upload.push(at, 1e9);
    for (width, height) in [(160, 23), (160, 48), (188, 53)] {
        let text = render(&app, width, height);
        let lines: Vec<&str> = text.lines().skip_while(|line| !line.contains("┐Traffic┌")).collect();
        let caption = |caption: &str| lines.iter().position(|line| line.contains(caption)).unwrap();
        let graphs = lines.get(caption("↓ download") + 1..caption("↑ upload")).unwrap();
        // Only the newest reading is high enough for the first row and the last.
        assert!(graphs.len() >= 2, "{width}x{height}\n{text}");
        for line in [graphs.first().unwrap(), graphs.last().unwrap()] {
            let row: Vec<char> = line.chars().skip(2).take(28).collect();
            let (newest, before) = row.split_last().unwrap();
            assert!(
                ('\u{2801}'..='\u{28ff}').contains(newest) && !before.contains(newest),
                "{width}x{height}: {row:?}\n{text}"
            );
        }
    }
}

/// The overview's star: a dot for every peer on it at every size it is drawn whole, none covered by
/// a label or a line; at the largest size every connected peer has its id beside it.
#[test]
fn star_dots() {
    let app = live(Screen::Overview);
    let star = app.overview.as_ref().unwrap().peer_list.star();
    let connected = star.points().values().filter(|p| p.gone.is_none()).count();
    let gone = star.points().len() - connected;
    assert!(connected >= 16 && gone >= 1, "{connected} connected, {gone} gone");
    for (width, height) in [
        (60, 50),
        (80, 24),
        (88, 30),
        (100, 30),
        (100, 60),
        (120, 40),
        (122, 32),
        (160, 23),
        (160, 48),
        (188, 53),
        (240, 67),
    ] {
        let text = render(&app, width, height);
        let legend = usize::from(text.contains("● full"));
        assert_eq!(text.matches('●').count(), connected + 5 * legend, "{width}x{height}\n{text}");
        assert_eq!(text.matches('○').count(), gone + legend, "{width}x{height}\n{text}");
    }
    let text = render(&app, 240, 67);
    for (id, _) in star.points().iter().filter(|(_, p)| p.gone.is_none()) {
        assert!(text.contains(&format!("#{id}")), "#{id}\n{text}");
    }
}

/// The Mempool screen at every size, with data: five minutes open, so the template has been read.
#[test]
fn mempool_every_size() {
    let app = live(Screen::Mempool);
    let overview = app.overview.as_ref().unwrap();
    assert!(overview.template.is_some());
    for (width, height) in SIZES {
        insta::assert_snapshot!(format!("mempool_{width}x{height}"), render(&app, width, height));
    }
}

/// The Peers screen at every size, with data: five minutes open, so every peer has a traffic history
/// and the address manager and the bans have been read.
#[test]
fn peers_every_size() {
    let app = live(Screen::Peers);
    let list = &app.overview.as_ref().unwrap().peer_list;
    assert!(list.addrman.is_some() && list.banned.is_some() && list.peers().len() >= 16);
    for (width, height) in SIZES {
        insta::assert_snapshot!(format!("peers_{width}x{height}"), render(&app, width, height));
    }
}

/// The selected peer's detail full screen, after moving down the table, beside the table in wide
/// windows, and the table sorted by age; with `--hide-addresses`, no address shows anywhere.
#[test]
fn peers_detail_sort_and_hidden() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let press = |app: &mut App, code| app.key(KeyEvent::new(code, KeyModifiers::NONE));
    let mut app = live(Screen::Peers);
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Enter);
    for (width, height) in [(40, 12), (80, 24), (160, 48)] {
        insta::assert_snapshot!(format!("peers_detail_{width}x{height}"), render(&app, width, height));
    }
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Char('s'));
    insta::assert_snapshot!("peers_by_age_80x24", render(&app, 80, 24));
    app.hide_addresses = true;
    let mut texts = vec![render(&app, 80, 24), render(&app, 160, 48)];
    press(&mut app, KeyCode::Enter);
    texts.push(render(&app, 80, 24));
    // The extended view's columns too, scrolled through: the session id and the ASN go as well.
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Char('x'));
    for _ in 0..40 {
        texts.push(render(&app, 240, 67));
        press(&mut app, KeyCode::Right);
    }
    for text in &texts {
        for address in ["198.51.100.", "203.0.113.", "2001:db8", ".onion", "127.0.0.1", "6449", "ASN 6", "0a0a0a0a"] {
            assert!(!text.contains(address), "{address} shown:\n{text}");
        }
    }
    assert!(texts.iter().any(|text| text.contains("Session")), "the extended view shows its columns");
    insta::assert_snapshot!("peers_hidden_160x48", texts.get(1).unwrap());
}

/// Wide windows show the selected peer beside the table already: `Enter` has nothing to open
/// there, and opens the detail in narrower ones.
#[test]
fn peers_enter_beside() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let press = |app: &mut App, code| app.key(KeyEvent::new(code, KeyModifiers::NONE));
    let mut app = live(Screen::Peers);
    let wide = render(&app, 160, 48);
    assert!(wide.contains("Selected peer") && !wide.contains("Enter"), "{wide}");
    press(&mut app, KeyCode::Enter);
    assert!(!app.peers.detail);
    assert!(render(&app, 80, 24).contains("Enter detail"));
    press(&mut app, KeyCode::Enter);
    assert!(app.peers.detail);
}

/// The extended view (`x`): every field as a column, scrolled sideways a whole column at a time up
/// to the last that leaves no room unused, then back; addresses stay hidden in it too.
#[test]
fn peers_extended() {
    use bitcoindtop::ui::app::Action;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let press = |app: &mut App, code| app.key(KeyEvent::new(code, KeyModifiers::NONE));
    let mut app = live(Screen::Peers);
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Char('x'));
    assert!(app.peers.extended);
    for (width, height) in [(40, 12), (80, 24), (160, 48), (240, 67)] {
        insta::assert_snapshot!(format!("peers_extended_{width}x{height}"), render(&app, width, height));
    }
    // Scrolled to the end at 80 columns: the last column shows, and further presses do nothing.
    render(&app, 80, 24);
    let mut steps = 0;
    while press(&mut app, KeyCode::Right) == Action::Redraw {
        steps += 1;
        assert!(steps < 40, "the scrolling never stops");
    }
    let end = render(&app, 80, 24);
    assert!(end.contains("Local address") && !end.contains(" Type "), "{end}");
    insta::assert_snapshot!("peers_extended_end_80x24", end);
    // A wider window scrolls less far; the view follows it.
    let wide = render(&app, 240, 67);
    assert!(wide.contains("Local address"), "{wide}");
    press(&mut app, KeyCode::Left);
    assert!(app.peers.column < steps);
    while press(&mut app, KeyCode::Char('h')) == Action::Redraw {}
    assert_eq!(app.peers.column, 0);
    // Enter opens the detail over it; Esc goes back to it, then to the compact table.
    press(&mut app, KeyCode::Enter);
    assert!(app.peers.detail);
    press(&mut app, KeyCode::Esc);
    assert!(!app.peers.detail && app.peers.extended);
    app.hide_addresses = true;
    let mut texts = Vec::new();
    for _ in 0..40 {
        texts.push(render(&app, 80, 24));
        press(&mut app, KeyCode::Right);
    }
    for text in &texts {
        for address in ["198.51.100.", "203.0.113.", "2001:db8", ".onion", "127.0.0.1", "192.0.2.1"] {
            assert!(!text.contains(address), "{address} shown:\n{text}");
        }
    }
    press(&mut app, KeyCode::Esc);
    assert!(!app.peers.extended);
}

/// The Peers screen with what a broken node could report draws without a panic or an escape: a
/// hostile address, user agent, service and message names, the largest counters, a negative ping.
#[test]
fn peers_extremes() {
    let mut app = live(Screen::Peers);
    let overview = app.overview.as_mut().unwrap();
    let mut peers = overview.peer_list.peers().to_vec();
    let evil = "\u{1b}[2J\u{202e}evil\u{7}";
    if let Some(p) = peers.first_mut() {
        p.addr = format!("{evil}:8333");
        p.subver = format!("/{evil}:{evil}/");
        p.network = evil.to_owned();
        p.connection_type = evil.to_owned();
        p.servicesnames = vec![evil.to_owned(); 40];
        p.services = evil.to_owned();
        p.session_id = evil.repeat(20);
        p.addrbind = Some(evil.to_owned());
        p.transport_protocol_type = evil.to_owned();
        p.pingwait = Some(f64::MAX);
        p.timeoffset = i64::MIN;
        p.presynced_headers = i64::MAX;
        p.addr_processed = u64::MAX;
        p.mapped_as = Some(u32::MAX);
        p.permissions = vec![evil.to_owned()];
        p.bytesrecv = u64::MAX;
        p.bytessent = u64::MAX;
        p.pingtime = Some(-1.0);
        p.minping = Some(f64::NAN);
        p.minfeefilter = f64::INFINITY;
        p.conntime = u64::MAX;
        p.synced_blocks = i64::MIN;
        p.bytesrecv_per_msg.insert(evil.to_owned(), u64::MAX);
    }
    Arc::make_mut(&mut overview.peer_list).update(peers, 1e9, app.now);
    app.peers.selected = app.sorted_peers().first().map(|p| p.id);
    for (width, height) in [(40, 12), (80, 24), (160, 48), (240, 67)] {
        for detail in [false, true] {
            app.peers.detail = detail;
            let text = render(&app, width, height);
            assert!(!text.contains('\u{1b}') && !text.contains('\u{202e}') && !text.contains('\u{7}'));
        }
        app.peers.detail = false;
        app.peers.extended = true;
        for column in 0..34 {
            app.peers.column = column;
            let text = render(&app, width, height);
            assert!(!text.contains('\u{1b}') && !text.contains('\u{202e}') && !text.contains('\u{7}'));
        }
        app.peers.extended = false;
    }
}

/// The Blocks screen at every size, with data: five minutes open, so the 144 recent blocks are held.
#[test]
fn blocks_every_size() {
    let app = live(Screen::Blocks);
    assert_eq!(app.overview.as_ref().unwrap().blocks.blocks().len(), bitcoindtop::model::blocks::RECENT);
    for (width, height) in SIZES {
        insta::assert_snapshot!(format!("blocks_{width}x{height}"), render(&app, width, height));
    }
}

/// The Blocks screen with what a broken node could report draws without a panic: the largest
/// numbers in a block, a block timed before its parent, a hostile miner name, and no epoch.
#[test]
fn blocks_extremes() {
    let mut app = live(Screen::Blocks);
    let overview = app.overview.as_mut().unwrap();
    let top = overview.blocks.blocks().first().unwrap().clone();
    let mut block = top.clone();
    block.stats.height = top.stats.height + 1;
    block.stats.blockhash = "f".repeat(64);
    block.previous = Some(top.stats.blockhash.clone());
    block.stats.time = 0;
    block.stats.txs = u64::MAX;
    block.stats.total_size = u64::MAX;
    block.stats.total_weight = u64::MAX;
    block.stats.totalfee = u64::MAX;
    block.stats.subsidy = u64::MAX;
    block.stats.swtxs = u64::MAX;
    block.stats.ins = u64::MAX;
    block.stats.outs = u64::MAX;
    block.stats.utxo_increase = i64::MIN;
    block.stats.maxfeerate = u64::MAX;
    block.stats.feerate_percentiles = [u64::MAX; 5];
    block.miner = "\u{1b}[2J\u{202e}evil\u{7}".to_owned();
    Arc::make_mut(&mut overview.blocks).tip(block);
    overview.epoch = None;
    if let Some(m) = overview.mining.as_mut() {
        m.networkhashps = f64::NAN;
        m.difficulty = f64::INFINITY;
    }
    for (width, height) in [(40, 12), (80, 24), (160, 48), (240, 67)] {
        let text = render(&app, width, height);
        assert!(!text.contains('\u{1b}') && !text.contains('\u{202e}'));
    }
}

/// The Mempool screen with what a broken node could report draws without a panic: the largest
/// numbers in the summary and the trends, an empty template, usage above the limit.
#[test]
fn mempool_extremes() {
    let mut app = live(Screen::Mempool);
    let overview = app.overview.as_mut().unwrap();
    if let Some(m) = overview.mempool.as_mut() {
        m.size = u64::MAX;
        m.bytes = u64::MAX;
        m.usage = u64::MAX;
        m.maxmempool = 1;
        m.total_fee = f64::MAX;
        m.mempoolminfee = f64::NAN;
        m.unbroadcastcount = u64::MAX;
    }
    overview.template = Some(Default::default());
    for value in [f64::MAX, f64::NAN, -1.0, f64::INFINITY] {
        app.histories.mempool_txs.push(0.0, value);
        app.histories.mempool_vbytes.push(0.0, value);
        app.histories.min_fee.push(0.0, value);
    }
    for (width, height) in [(40, 12), (80, 24), (160, 48), (240, 67)] {
        render(&app, width, height);
    }
    let overview = app.overview.as_mut().unwrap();
    overview.diagram = Arc::default();
    overview.projection = Arc::default();
    overview.template = None;
    for (width, height) in [(40, 12), (80, 24), (160, 48)] {
        render(&app, width, height);
    }
}

/// Extreme values a broken node could report draw without a panic: the highest heights and
/// times, and an empty mempool.
#[test]
fn extreme_values() {
    let mut app = live(Screen::Overview);
    if let Some(overview) = app.overview.as_mut() {
        if let Some(chain) = overview.chain.as_mut() {
            chain.blocks = u64::MAX;
            chain.headers = u64::MAX;
            chain.time = u64::MAX;
            chain.difficulty = f64::MAX;
            chain.verificationprogress = f64::NAN;
        }
        if let Some(block) = overview.last_block.as_mut() {
            block.stats.height = u64::MAX;
            block.stats.time = u64::MAX;
        }
        overview.diagram = Arc::default();
        overview.projection = Arc::default();
    }
    for (width, height) in [(40, 12), (80, 24), (160, 48)] {
        render(&app, width, height);
        if let Some(chain) = app.overview.as_mut().and_then(|o| o.chain.as_mut()) {
            chain.initialblockdownload = !chain.initialblockdownload;
        }
        render(&app, width, height);
    }
}

/// The overview during the initial block download.
#[test]
fn initial_download() {
    let mut app = live(Screen::Overview);
    if let Some(overview) = app.overview.as_mut() {
        if let Some(chain) = overview.chain.as_mut() {
            chain.initialblockdownload = true;
            chain.headers = chain.blocks + 358_522;
            chain.verificationprogress = 0.3841;
        }
        overview.sync = Some((41.2, Some(108_000.0)));
    }
    insta::assert_snapshot!("initial_download_80x24", render(&app, 80, 24));
    insta::assert_snapshot!("initial_download_160x48", render(&app, 160, 48));
    insta::assert_snapshot!("initial_download_188x80", render(&app, 188, 80));
    insta::assert_snapshot!("initial_download_40x12", render(&app, 40, 12));
    // The speed is there from the start, and nothing in the panel counts seconds.
    app.overview.as_mut().unwrap().sync = None;
    assert!(render(&app, 160, 48).contains("│ Speed      measuring…"));
    assert!(!app.view.ticking.get());
}

/// The Events screen's app: five simulated minutes on it, so blocks and peers have come and gone,
/// plus an event of every other kind and some lines of the node's log, read from a log at a path.
fn with_events() -> App {
    use bitcoindtop::collector::NodeLog;
    use bitcoindtop::model::events::{Kind, Severity};
    let mut app = live(Screen::Events);
    let now = app.now;
    let overview = app.overview.as_mut().unwrap();
    let events = Arc::make_mut(&mut overview.events);
    let log = |severity, text: &str| Kind::Log { severity, text: text.into() };
    let kinds = [
        Kind::Mempool { full: true, min_fee: 1.08 },
        log(Severity::Warning, "Potential stale tip: no new block for 34 minutes"),
        Kind::Reorg { tip: 900_002, replaced: Some((1, 900_001)) },
        log(Severity::Error, "Couldn't listen: Cannot connect to 127.0.0.1:7656"),
        Kind::Warning { text: "This is a pre-release test build".into(), raised: true },
        log(Severity::Info, "Tor: onion service published"),
    ];
    for (i, kind) in (0_u64..).zip(kinds) {
        events.push(now - 3600 + i * 400, kind);
    }
    let lines = Arc::make_mut(&mut overview.log_lines);
    for (i, text) in (0_u64..).zip(["torcontrol thread start", "Got tor service ID (hidden)", "Shutdown done"]) {
        let at = now - 3600 + 5 * 400 + i * 10;
        lines.push_back(
            format!("{} {text}", bitcoindtop::time::date(at) + "T" + &bitcoindtop::time::clock(at) + "Z").into(),
        );
    }
    overview.node_log = NodeLog::Reading("/home/satoshi/.bitcoin/debug.log".into());
    app.events.push(now - 3600 + 200, Kind::Price { reachable: false, shown_from: Some(now - 4000) });
    app
}

/// The Node screen's app: five simulated minutes on it. The simulated node has no index, a chain
/// tip only, private broadcast off, and IPv6, I2P and CJDNS unreachable; the host has three disks
/// and a few processes.
fn with_node() -> App {
    use bitcoindtop::system::{Mount, Process};
    let mut app = live(Screen::Node);
    let gib = 1024 * 1024 * 1024;
    let sample = app.system.as_mut().unwrap();
    sample.mounts = Some(vec![
        Mount { point: "/".into(), free: 18 * gib, total: 29 * gib },
        Mount { point: "/boot/firmware".into(), free: gib / 2, total: gib / 2 + gib / 8 },
        Mount { point: "/mnt/ssd".into(), free: 412 * gib, total: 1024 * gib },
    ]);
    let process =
        |pid, command: &str, threads, cpu, memory| Process { pid, command: command.into(), threads, cpu, memory };
    sample.processes = Some(vec![
        process(812, "/usr/local/bin/bitcoind", 31, Some(0.21), 2 * gib + gib / 4),
        process(640, "/usr/bin/tor", 3, Some(0.04), 180 * 1024 * 1024),
        process(9120, "bitcoindtop", 4, Some(0.012), 6 * 1024 * 1024),
        process(1, "/sbin/init", 1, Some(0.0), 12 * 1024 * 1024),
        process(15, "[kworker/0:1-events]", 1, None, 0),
        process(530, "/usr/lib/systemd/systemd-journald", 1, Some(0.0), 40 * 1024 * 1024),
        process(702, "/usr/sbin/sshd", 1, Some(0.0), 8 * 1024 * 1024),
    ]);
    // Timed on this machine: fixed, so the snapshots are stable.
    let latency = &mut app.overview.as_mut().unwrap().latency;
    *latency = bitcoindtop::model::node::Latency::default();
    for ms in [4, 3, 31, 5, 4] {
        latency.push(ms);
    }
    app
}

/// The Node screen fed with responses recorded from a node instead: an index, a stale fork,
/// a pruned chain, transactions broadcast privately and a warning.
fn with_recorded_node() -> App {
    use bitcoindtop::model::node::{self, PrivateBroadcast};
    use bitcoindtop::rpc::types::{ChainTip, IndexInfo};
    let result = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap().get("result").cloned().unwrap();
    let mut app = with_node();
    let overview = app.overview.as_mut().unwrap();
    let indexes: std::collections::BTreeMap<String, IndexInfo> =
        serde_json::from_value(result(include_str!("fixtures/core/getindexinfo.json"))).unwrap();
    overview.node.indexes = Some(indexes.into_iter().collect());
    let tips: Vec<ChainTip> = serde_json::from_value(result(include_str!("fixtures/core/getchaintips.json"))).unwrap();
    overview.node.tips = Some(node::tips(&tips));
    overview.node.private_broadcast = PrivateBroadcast::Queued(2);
    let chain = overview.chain.as_mut().unwrap();
    chain.pruned = true;
    chain.warnings = vec!["This is a pre-release test build".into()];
    app
}

/// The Node screen at every size.
#[test]
fn node_every_size() {
    let app = with_node();
    for (width, height) in SIZES {
        insta::assert_snapshot!(format!("node_{width}x{height}"), render(&app, width, height));
    }
}

/// A line's start, and what must follow it in its panel.
type Whole = (&'static str, &'static str);

/// Space by content at widths from 40 to 240 columns, every class boundary among them, and heights from the compact to
/// the tall: wherever a line shows, it shows whole, never cut by its panel's border. Each check is
/// a line's start and the whole line from there; short windows may leave lines out, but never
/// cut one.
#[test]
fn space_by_content() {
    let checks: [(Screen, App, &[Whole]); 2] = [
        (
            Screen::Overview,
            live(Screen::Overview),
            &[
                ("│ Verify ", "100.00%"),
                ("│ Peers ", "11 out · 6 in"),
                ("│ Freq ", "4 cores"),
                ("│ Load ", "0.84"),
                ("│ Disk ", "412 GB free"),
                ("│ Diff ", "135.0 T"),
                ("│ Total ", "276.3 MB"),
                ("│ Out ", "9 full · 2 block"),
                ("│ Top ", "Satoshi:29.1.0 ×5"),
                ("│ Proxy ", "127.0.0.1:9050 · onion"),
                ("│ Min fee ", "sat/vB · not full"),
            ],
        ),
        (
            Screen::Node,
            with_node(),
            &[
                ("│ Version ", "31.0.0 · /Satoshi:31.0.0/"),
                ("│ Latency ", "4 ms median · 31 ms max"),
                ("│ basic block filter index", "— off"),
                ("│ valid-headers", "0"),
                ("│ Available ", "5.0 GB"),
                ("│ Temperature ", "52°C"),
            ],
        ),
    ];
    for (screen, app, wanted) in &checks {
        for height in [12, 23, 24, 30, 32, 40, 48, 53, 67, 80] {
            for width in (40..=240)
                .step_by(3)
                .chain([60, 79, 80, 88, 90, 92, 96, 99, 100, 119, 120, 122, 128, 152, 159, 160, 184, 188])
            {
                let text = render(app, width, height);
                for (start, rest) in *wanted {
                    for line in text.lines() {
                        let Some(at) = line.find(start) else { continue };
                        let after = line.get(at + start.len()..).unwrap_or_default();
                        let cell = after.split('│').next().unwrap_or_default();
                        assert!(
                            cell.contains(rest),
                            "{screen:?} at {width}x{height}: {start:?} without {rest:?}\n{text}"
                        );
                    }
                }
            }
        }
    }
}

/// The Node screen with recorded responses; `Enter` opens the rest in narrower windows and does
/// nothing where every panel shows; `--hide-addresses` hides the local addresses and proxies.
#[test]
fn node_recorded() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let press = |app: &mut App, code| app.key(KeyEvent::new(code, KeyModifiers::NONE));
    let mut app = with_recorded_node();
    insta::assert_snapshot!("node_recorded_80x24", render(&app, 80, 24));
    insta::assert_snapshot!("node_recorded_160x48", render(&app, 160, 48));
    press(&mut app, KeyCode::Enter);
    assert!(!app.node_more);
    render(&app, 80, 24);
    press(&mut app, KeyCode::Enter);
    insta::assert_snapshot!("node_more_80x24", render(&app, 80, 24));
    insta::assert_snapshot!("node_more_40x20", render(&app, 40, 20));
    press(&mut app, KeyCode::Esc);
    assert!(!app.node_more);
    app.hide_addresses = true;
    let hidden = render(&app, 160, 48);
    assert!(!hidden.contains(".onion") && !hidden.contains("127.0.0.1:9050"), "{hidden}");
    insta::assert_snapshot!("node_hidden_160x48", hidden);
}

/// The Events screen at every size.
#[test]
fn events_every_size() {
    let app = with_events();
    for (width, height) in SIZES {
        insta::assert_snapshot!(format!("events_{width}x{height}"), render(&app, width, height));
    }
}

/// The Events screen's keys: the detail full screen in narrow windows and beside the list in wide
/// ones, the filters, the search, the raw log; and the overview's banner for a recent error.
#[test]
fn events_keys() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let press = |app: &mut App, code| app.key(KeyEvent::new(code, KeyModifiers::NONE));
    let mut app = with_events();
    // The Tor event, the newest of the log's.
    let text = render(&app, 80, 24);
    let rows = text.lines().filter(|l| l.contains(" log ") || l.contains(" rpc ")).count();
    assert!(rows >= 10, "{text}");
    while !render(&app, 160, 48).contains("▶")
        || !render(&app, 160, 48).lines().any(|l| l.contains("▶") && l.contains("Tor: onion"))
    {
        press(&mut app, KeyCode::Down);
    }
    // Wide windows show the detail beside the list already: Enter has nothing to open.
    insta::assert_snapshot!("events_detail_160x48", render(&app, 160, 48));
    press(&mut app, KeyCode::Enter);
    assert!(!app.events_view.detail);
    render(&app, 80, 24);
    press(&mut app, KeyCode::Enter);
    insta::assert_snapshot!("events_detail_80x24", render(&app, 80, 24));
    press(&mut app, KeyCode::Esc);
    assert!(!app.events_view.detail);
    press(&mut app, KeyCode::Char('f'));
    press(&mut app, KeyCode::Char('s'));
    press(&mut app, KeyCode::Char('s'));
    insta::assert_snapshot!("events_warnings_from_log_80x24", render(&app, 80, 24));
    press(&mut app, KeyCode::Char('f'));
    press(&mut app, KeyCode::Char('f'));
    press(&mut app, KeyCode::Char('s'));
    press(&mut app, KeyCode::Char('/'));
    for c in "peer 1".chars() {
        press(&mut app, KeyCode::Char(c));
    }
    // Typed keys go into the search, not to the screens or quitting.
    assert_eq!(app.screen, Screen::Events);
    insta::assert_snapshot!("events_search_80x24", render(&app, 80, 24));
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Esc);
    assert!(app.events_view.search.is_empty());
    press(&mut app, KeyCode::Char('r'));
    insta::assert_snapshot!("events_raw_80x24", render(&app, 80, 24));
    // The overview shows the error of a few minutes ago above its panels.
    let mut overview = with_events();
    overview.screen = Screen::Overview;
    overview.now -= 3600 - 3 * 400 - 120;
    let shown = render(&overview, 80, 24);
    assert!(shown.lines().next().is_some_and(|l| l.contains("✖") && l.contains("Couldn't listen")), "{shown}");
    insta::assert_snapshot!("overview_banner_80x24", shown);
}

/// Every screen at the most common size.
#[test]
fn every_screen() {
    for screen in Screen::ALL {
        insta::assert_snapshot!(
            format!("screen_{}", screen.name().to_lowercase()),
            render(&app(screen, false), 80, 24)
        );
    }
}

/// A node that stops answering says so where its state shows: the overview's Bitcoin Core panel
/// and the strip, whose dot turns red (the original's `test_node_error_is_shown`).
#[test]
fn node_unreachable() {
    let mut app = app(Screen::Overview, false);
    app.overview = Some(Box::new(Overview { failing: true, failures: 3, ..Overview::default() }));
    assert!(render(&app, 80, 24).contains("Node unreachable"));
    let strip = render(&app, 80, 1);
    assert!(strip.starts_with('●') && !strip.contains("block"), "{strip}");
}

/// A frame says whether it shows an age in seconds, so the next second needs one too: the
/// overview doesn't once the last block is a minute old, nor do the Mempool, Blocks, Node and Events
/// screens; the strip, the peers, late data and, in its first minute, the last block's age do.
#[test]
fn ticking_frames() {
    let ticks = |app: &App, width, height| {
        render(app, width, height);
        app.view.ticking.get()
    };
    let overview = live(Screen::Overview);
    assert!(!ticks(&overview, 160, 48) && !ticks(&overview, 80, 24));
    assert!(ticks(&overview, 120, 4), "the strip's time since the last block");
    // The star's centre shows the last block's age: in seconds, and drawn every second, only in its
    // first minute.
    let found = overview.overview.as_ref().and_then(|o| o.last_block.as_ref()).map(|b| b.stats.time);
    let mut young = live(Screen::Overview);
    young.now = found.unwrap() + 30;
    assert!(ticks(&young, 59, 47), "a block's age under a minute");
    young.now += 60;
    assert!(!ticks(&young, 59, 47), "a block's age in minutes");
    for screen in [Screen::Mempool, Screen::Blocks, Screen::Node, Screen::Events] {
        assert!(!ticks(&live(screen), 160, 48), "{screen:?}");
    }
    assert!(ticks(&live(Screen::Peers), 160, 48));
    let mut late = live(Screen::Overview);
    late.status.updated = Some(60);
    assert!(late.stale() && ticks(&late, 160, 48), "late data's age");
}

/// The star's centre panel takes the colour of a line carrying a block for ten seconds after a new
/// block, and the frame is drawn every second meanwhile so it goes out on time. Its age counts
/// from the same moment, whatever time the block's miner gave it.
#[test]
fn new_block_lights_the_node() {
    let theme = Theme::new(&Source::Terminal, Depth::C256, &Palette::default());
    let lit_cells = |app: &App| {
        let mut terminal = Terminal::new(TestBackend::new(160, 48)).unwrap();
        terminal.draw(|frame| screens::draw(frame, app, &theme, Symbols::Braille)).unwrap();
        let orange = ratatui::style::Color::from(theme.star.line_block);
        let buffer = terminal.backend().buffer();
        buffer.content().iter().filter(|cell| cell.symbol() == "─" && cell.fg == orange).count()
    };
    let mut app = live(Screen::Overview);
    let block_time = app.now + 300;
    app.overview.as_mut().unwrap().last_block.as_mut().unwrap().stats.time = block_time;
    app.overview.as_mut().unwrap().new_block_at = Some(app.now - 9);
    let lit = lit_cells(&app);
    assert!(app.view.ticking.get());
    assert!(render(&app, 160, 48).contains("9s ago"), "the age counts from the new block");
    app.overview.as_mut().unwrap().new_block_at = Some(app.now - 10);
    // Other panels may share the colour: the centre's top and bottom borders are the difference.
    let unlit = lit_cells(&app);
    assert!(lit >= unlit + 20, "{lit} lit, {unlit} not");
    assert!(render(&app, 160, 48).contains("10s ago"), "unlit as its age passes ten seconds");
    app.overview.as_mut().unwrap().new_block_at = Some(app.now - 60);
    assert_eq!(lit_cells(&app), unlit);
    assert!(!app.view.ticking.get());
    // A tip found already there counts from the block's own time, here ahead of the clock.
    app.overview.as_mut().unwrap().new_block_at = None;
    assert!(render(&app, 160, 48).contains("0s ago"));
    app.overview.as_mut().unwrap().last_block.as_mut().unwrap().stats.time = app.now - 30;
    assert!(render(&app, 160, 48).contains("30s ago"));
    // A block timed after the clock, which has since stepped back, doesn't light it.
    app.overview.as_mut().unwrap().new_block_at = Some(app.now + 60);
    assert_eq!(lit_cells(&app), unlit);
}

/// The help, at a common size and at the smallest dashboard.
#[test]
fn help() {
    insta::assert_snapshot!("help_80x24", render(&app(Screen::Mempool, true), 80, 24));
    insta::assert_snapshot!("help_40x12", render(&app(Screen::Overview, true), 40, 12));
}

/// bitcoindtop's own log (`L`), with a warning repeated and an error with an escape in it.
#[test]
fn own_log() {
    let mut app = app(Screen::Overview, false);
    app.log_open = true;
    let record = |time, level, message: &str, count| Recent {
        time,
        level,
        target: "bitcoindtop::collector".into(),
        message: message.into(),
        count,
    };
    app.log = vec![
        record(
            1_800_000_000,
            Level::Warning,
            "getblockchaininfo: cannot connect to 127.0.0.1:8332: connection refused",
            12,
        ),
        record(1_800_000_065, Level::Error, "price: the proxy answered \x1b[2J nonsense", 1),
    ];
    insta::assert_snapshot!("own_log_80x24", render(&app, 80, 24));
    app.log.clear();
    insta::assert_snapshot!("own_log_empty_40x12", render(&app, 40, 12));
}

/// A writer the test keeps a handle on.
#[derive(Clone, Default)]
struct Shared(Rc<RefCell<Vec<u8>>>);

impl Write for Shared {
    /// Appends to the shared buffer.
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    /// Nothing to flush.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The bytes crossterm sends for one frame of `app` with `source` at `depth`.
fn escapes(source: &Source, depth: Depth) -> String {
    let theme = Theme::new(source, depth, &Palette::default());
    let out = Shared::default();
    let options = TerminalOptions { viewport: Viewport::Fixed(Rect::new(0, 0, 100, 30)) };
    let mut terminal = Terminal::with_options(CrosstermBackend::new(out.clone()), options).unwrap();
    for help in [false, true] {
        terminal.draw(|frame| screens::draw(frame, &app(Screen::Overview, help), &theme, Symbols::Braille)).unwrap();
    }
    String::from_utf8_lossy(&out.0.borrow()).into_owned()
}

/// Below truecolor no frame sends a truecolor escape, whatever the theme.
#[test]
fn no_truecolor_below_truecolor() {
    let mocha = bundled::find("catppuccin-mocha").unwrap();
    let sources = [Source::Terminal, Source::Scheme { name: mocha.name.to_owned(), scheme: mocha.scheme }];
    for source in &sources {
        for depth in [Depth::C256, Depth::C16, Depth::None] {
            let sent = escapes(source, depth);
            assert!(!sent.contains("38;2;") && !sent.contains("48;2;"), "{} at {depth}", source.name());
        }
    }
    // The check can fail: at truecolor a scheme theme does send them.
    assert!(escapes(&sources[1], Depth::Truecolor).contains("48;2;"));
}
