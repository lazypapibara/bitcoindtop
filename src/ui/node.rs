//! The Node screen: the node's configuration and health, and the host it runs on: its
//! memory, disks and processes in place of the relay policy and RPC.
//!
//! Wide and tall windows show every panel, three side by side, then the host beside the processes.
//! Others show rows of two panels (one under 80 columns), as many as fit, in order of importance:
//! the node and its networks, the memory and disks, the indexes and chain tips, the host and its
//! processes, then the local addresses with the address manager and private broadcast. `Enter` opens
//! the rows left out, and does nothing when there are none. The panels of a row share its columns
//! by what they hold, and each row is as tall as its panels need, the host's taking the rows left.
//!
//! Only what the node and the host report is shown, as they report it. Text from the node
//! and the host goes through the sanitiser; local addresses and proxies are hidden under
//! `--hide-addresses`.

use std::borrow::Borrow;
use std::cell::RefCell;
use std::rc::Rc;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::app::{App, Screen, WidthKey};
use super::common::{self, Ctx, DISK, FRAME, dot, fg, kv, l, network_name, points, put, share, v};
use super::layout::{self, Need};
use super::term::color::TermColor;
use super::theme::Theme;
use super::widgets::{self, Direction, Symbols};
use crate::model::history::peak;
use crate::model::node::PrivateBroadcast;
use crate::model::peers::HIDDEN;
use crate::system::Sample;
use crate::{format, sanitize};

/// The fewest columns for three panels side by side.
const ALL_WIDTH: u16 = 120;
/// The fewest rows of the host's panel in the full layout.
const HOST_ROW: u16 = 12;
/// The rows of the private broadcast panel in the full layout.
const BROADCAST_ROWS: u16 = 3;
/// The narrowest a panel gets beside others before the spare columns are shared.
const LEAST: u16 = 30;
/// The rows of panels of the full layout above the host's.
const FULL_ROWS: [[Part; 3]; 2] =
    [[Part::Core, Part::Networks, Part::IndexesAndTips], [Part::Memory, Part::Disks, Part::Addresses]];
/// The columns the processes need inside their border: every column, and 24 for the program.
const PROCESSES_FULL: u16 = 7 + 1 + 24 + 5 + 7 + 10 + 6;
/// The processes listed where the panel is measured, before it is given its rows.
const PROCESSES_LISTED: usize = 5;
/// The indexes listed even when off.
const KNOWN_INDEXES: [&str; 3] = ["txindex", "basic block filter index", "coinstatsindex"];

/// The panels of the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// Version, uptime, chain, disk, network, RPC latency, warnings.
    Core,
    /// Reachability and peers by network, proxies, and the local addresses where there is no panel
    /// for them.
    Networks,
    /// Indexes.
    Indexes,
    /// Chain tips.
    Tips,
    /// Indexes above chain tips, in one panel.
    IndexesAndTips,
    /// The host's memory and swap.
    Memory,
    /// The host's mounted disks.
    Disks,
    /// The local addresses and the address manager.
    Addresses,
    /// Uptime, load, temperature, the data directory's disk traffic.
    Host,
    /// The busiest processes.
    Processes,
    /// Private broadcast.
    PrivateBroadcast,
}

/// What one panel shows.
#[derive(Clone)]
struct Panel {
    /// Its title.
    title: &'static str,
    /// Its accent.
    accent: TermColor,
    /// Its lines.
    lines: Vec<Line<'static>>,
}

/// The panels built for one frame, by part, width inside the border and form: measuring a panel's
/// width, then its height, then drawing it want the same panels, so each is built once.
#[derive(Default)]
struct Built(RefCell<Vec<(BuiltKey, Rc<Panel>)>>);

/// What a built panel is for: its part, its width inside the border, and whether in its wide form.
type BuiltKey = (Part, usize, bool);

/// A built panel's lines, as the width measure takes them.
struct Lines(Rc<Panel>);

impl Borrow<Vec<Line<'static>>> for Lines {
    /// The lines.
    fn borrow(&self) -> &Vec<Line<'static>> {
        &self.0.lines
    }
}

impl Built {
    /// The panel `part` for `width` columns inside its border, built the first time.
    fn panel(&self, ctx: &Ctx<'_>, part: Part, width: usize, wide: bool) -> Rc<Panel> {
        let key = (part, width, wide);
        if let Some((_, panel)) = self.0.borrow().iter().find(|(made, _)| *made == key) {
            return Rc::clone(panel);
        }
        let panel = Rc::new(build(ctx, part, width, wide));
        self.0.borrow_mut().push((key, Rc::clone(&panel)));
        panel
    }

    /// [`Built::panel`] to draw, taken out: no copy when it was built before.
    fn take(&self, ctx: &Ctx<'_>, part: Part, width: usize, wide: bool) -> Panel {
        let key = (part, width, wide);
        let mut made = self.0.borrow_mut();
        match made.iter().position(|(k, _)| *k == key) {
            Some(at) => Rc::unwrap_or_clone(made.swap_remove(at).1),
            None => build(ctx, part, width, wide),
        }
    }
}

/// Draws the Node screen into `area`.
pub fn draw(frame: &mut Frame<'_>, area: Rect, app: &App, theme: &Theme, symbols: Symbols, now: u64) {
    let ctx = Ctx { app, theme, styles: theme.styles(), symbols, now };
    let built = Built::default();
    if area.width >= ALL_WIDTH && full(frame, area, &ctx, &built) {
        app.view.node_all.set(true);
        return;
    }
    let rows: Vec<(u8, Row)> = rows_for(area.width)
        .into_iter()
        .map(|(priority, parts)| (priority, measure(&ctx, &built, parts, area.width)))
        .collect();
    let (shown, hidden) = choose(area, &rows);
    app.view.node_all.set(hidden.is_empty());
    if app.node_more && !hidden.is_empty() {
        place(frame, area, &ctx, &built, &hidden, &[("Esc", "back")]);
    } else {
        let hints: &[(&str, &str)] = if hidden.is_empty() { &[] } else { &[("Enter", "more")] };
        place(frame, area, &ctx, &built, &shown, hints);
    }
}

/// Every panel, three side by side, if they all fit: the node, its networks, indexes and chain
/// tips; the memory, disks, local addresses and address manager; then the host above private
/// broadcast, beside the processes. Each row's columns and each row's height follow what its
/// panels hold, the last row taking the rows left. Whether it was drawn.
fn full(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>, built: &Built) -> bool {
    let placed: Vec<(Vec<u16>, u16)> = FULL_ROWS
        .iter()
        .map(|parts| {
            let widths = widths(ctx, built, parts, area.width, true);
            let height =
                parts.iter().zip(&widths).map(|(&part, &w)| height(ctx, built, part, w, true)).max().unwrap_or(0);
            (widths, height)
        })
        .collect();
    let mut host = need(ctx, built, Part::Host, area.width, true);
    let broadcast = need(ctx, built, Part::PrivateBroadcast, area.width, true);
    host.least = host.least.max(broadcast.least);
    host.full = host.full.max(broadcast.full);
    let processes = need(ctx, built, Part::Processes, area.width, true);
    let bottom_widths = layout::share(area.width, &[host, processes]);
    let (host_width, processes_width) =
        (bottom_widths.first().copied().unwrap_or(0), bottom_widths.get(1).copied().unwrap_or(0));
    let bottom_full = height(ctx, built, Part::Host, host_width, true).saturating_add(BROADCAST_ROWS).max(height(
        ctx,
        built,
        Part::Processes,
        processes_width,
        true,
    ));
    let mut needs: Vec<Need> = placed.iter().map(|&(_, h)| Need::new(h, h)).collect();
    needs.push(Need::new(HOST_ROW + BROADCAST_ROWS, bottom_full).growing());
    let least: u16 = needs.iter().map(|need| need.least).sum();
    if area.height < least {
        return false;
    }
    let heights = layout::share(area.height, &needs);
    let mut y = area.y;
    for ((parts, (widths, _)), &h) in FULL_ROWS.iter().zip(&placed).zip(&heights) {
        let row = Rect { y, height: h, ..area };
        for (rect, &part) in split(row, widths).into_iter().zip(parts) {
            show(frame, rect, ctx, built, part, true, &[]);
        }
        y += h;
    }
    let row = Rect { y, height: heights.last().copied().unwrap_or(0), ..area };
    let cells = split(row, &bottom_widths);
    let (Some(&left), Some(&right)) = (cells.first(), cells.get(1)) else { return true };
    let column = common::rows(left, &[left.height.saturating_sub(BROADCAST_ROWS), BROADCAST_ROWS]);
    for (rect, part) in column.into_iter().zip([Part::Host, Part::PrivateBroadcast]) {
        show(frame, rect, ctx, built, part, true, &[]);
    }
    show(frame, right, ctx, built, Part::Processes, true, &[]);
    true
}

/// What `part` needs across in a window `most` columns wide: the columns that show all of its
/// content, and at least [`LEAST`] or those; the panels whose lines would be clipped go first, and
/// those with meters or graphs take what is left.
fn need(ctx: &Ctx<'_>, built: &Built, part: Part, most: u16, wide: bool) -> Need {
    let key = WidthKey { screen: Screen::Node, panel: part as u8, full: wide };
    let full = if part == Part::Processes {
        // Every column and room for a program's name, whatever the processes listed: the list
        // changes at every reading, and its first has no CPU shares yet.
        common::steady(ctx, key, PROCESSES_FULL.saturating_add(FRAME)).min(most)
    } else {
        common::steady_natural(ctx, key, FRAME, most, |width| Lines(built.panel(ctx, part, width, wide)))
    };
    // Panels whose lines are clipped when narrower go before those that shorten what they show.
    let shortens = matches!(part, Part::Networks | Part::Disks | Part::Addresses | Part::Processes);
    let need = Need::new(LEAST.min(full), full).at(u8::from(shortens));
    // The meters and the disk traffic's graph take the columns left.
    if matches!(part, Part::Memory | Part::Disks | Part::Host) { need.growing() } else { need }
}

/// The widths of `parts` side by side in `width` columns.
fn widths(ctx: &Ctx<'_>, built: &Built, parts: &[Part], width: u16, wide: bool) -> Vec<u16> {
    let needs: Vec<Need> = parts.iter().map(|&part| need(ctx, built, part, width, wide)).collect();
    layout::share(width, &needs)
}

/// `row` split into columns of `widths`, left to right.
fn split(row: Rect, widths: &[u16]) -> Vec<Rect> {
    let mut x = row.x;
    widths
        .iter()
        .map(|&w| {
            let rect = Rect { x, width: w.min(row.right().saturating_sub(x)), ..row };
            x = x.saturating_add(w);
            rect
        })
        .collect()
}

/// The rows of panels of the narrower windows, in the order drawn, each with its priority: from 80
/// columns two panels a row; under 80 one panel a row.
fn rows_for(width: u16) -> Vec<(u8, Vec<Part>)> {
    if width >= 80 {
        vec![
            (0, vec![Part::Core, Part::Networks]),
            (1, vec![Part::Memory, Part::Disks]),
            (2, vec![Part::Indexes, Part::Tips]),
            (3, vec![Part::Host, Part::Processes]),
            (4, vec![Part::Addresses, Part::PrivateBroadcast]),
        ]
    } else {
        [
            Part::Core,
            Part::Memory,
            Part::Networks,
            Part::Disks,
            Part::Indexes,
            Part::Tips,
            Part::Host,
            Part::Processes,
            Part::Addresses,
            Part::PrivateBroadcast,
        ]
        .into_iter()
        .zip(0..)
        .map(|(part, priority)| (priority, vec![part]))
        .collect()
    }
}

/// A row of panels of the narrower windows, measured once for the window.
#[derive(Clone, Debug)]
struct Row {
    /// Its panels, left to right.
    parts: Vec<Part>,
    /// Their widths.
    widths: Vec<u16>,
    /// The rows it needs: as many as its tallest panel.
    height: u16,
}

/// The row of `parts` in a window `width` columns wide, its columns shared by what each holds.
fn measure(ctx: &Ctx<'_>, built: &Built, parts: Vec<Part>, width: u16) -> Row {
    let widths = widths(ctx, built, &parts, width, false);
    let height = parts.iter().zip(&widths).map(|(&part, &w)| height(ctx, built, part, w, false)).max().unwrap_or(0);
    Row { parts, widths, height }
}

/// The rows that fit in `area` by priority, the first always, in the order drawn; and those left
/// for `Enter`.
fn choose(area: Rect, rows: &[(u8, Row)]) -> (Vec<Row>, Vec<Row>) {
    let mut order: Vec<usize> = (0..rows.len()).collect();
    order.sort_by_key(|&i| rows.get(i).map_or(u8::MAX, |(priority, _)| *priority));
    let mut used = 0_u16;
    let mut taken = vec![false; rows.len()];
    for i in order {
        let Some((_, row)) = rows.get(i) else { continue };
        if used > 0 && used.saturating_add(row.height) > area.height {
            break;
        }
        used = used.saturating_add(row.height);
        if let Some(slot) = taken.get_mut(i) {
            *slot = true;
        }
    }
    let (shown, hidden): (Vec<_>, Vec<_>) = rows.iter().zip(taken).partition(|(_, taken)| *taken);
    let rows = |rows: Vec<(&(u8, Row), bool)>| rows.into_iter().map(|((_, row), _)| row.clone()).collect();
    (rows(shown), rows(hidden))
}

/// Draws `rows` top down, each as tall as it needs; the host's row, or else the first, takes the
/// rows left, and rows past the bottom are cut. `hints` go on the first panel.
fn place(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>, built: &Built, rows: &[Row], hints: &[(&str, &str)]) {
    let mut heights: Vec<u16> = rows.iter().map(|row| row.height).collect();
    let spare = area.height.saturating_sub(heights.iter().sum());
    let grows = rows.iter().position(|row| row.parts.contains(&Part::Host)).unwrap_or(0);
    if let Some(h) = heights.get_mut(grows) {
        *h += spare;
    }
    let mut y = area.y;
    for (i, (row, h)) in rows.iter().zip(heights).enumerate() {
        let h = h.min(area.bottom().saturating_sub(y));
        if h < 3 {
            break;
        }
        let rect = Rect { y, height: h, ..area };
        for (j, (cell, &part)) in split(rect, &row.widths).into_iter().zip(&row.parts).enumerate() {
            show(frame, cell, ctx, built, part, false, if i == 0 && j == 0 { hints } else { &[] });
        }
        y += h;
    }
}

/// The rows `part` needs in a panel `width` columns wide, borders included.
fn height(ctx: &Ctx<'_>, built: &Built, part: Part, width: u16, wide: bool) -> u16 {
    let lines = built.panel(ctx, part, usize::from(width.saturating_sub(FRAME)), wide).lines.len();
    u16::try_from(lines + 2).unwrap_or(u16::MAX)
}

/// Draws `part` into `area`, wide or narrow, with `hints` in its border.
fn show(
    frame: &mut Frame<'_>,
    area: Rect,
    ctx: &Ctx<'_>,
    built: &Built,
    part: Part,
    wide: bool,
    hints: &[(&str, &str)],
) {
    let width = usize::from(area.width.saturating_sub(FRAME));
    let panel = built.take(ctx, part, width, wide);
    let block = widgets::panel_with_hints(panel.title, panel.accent, hints, &ctx.styles, ctx.symbols);
    if part == Part::Processes {
        // As many processes as there are rows.
        let inner = block.inner(area);
        let lines = processes(ctx, width, usize::from(inner.height).saturating_sub(1));
        frame.render_widget(block, area);
        frame.render_widget(Paragraph::new(lines), inner);
        return;
    }
    if part != Part::Host {
        put(frame, area, block, panel.lines);
        return;
    }
    // The host's disk traffic fills the rows its lines leave: read above, written below.
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut lines = panel.lines;
    let rows = usize::from(inner.height).saturating_sub(lines.len() + 1);
    let read = points(ctx, &ctx.app.disk_read, 1, width * 2);
    let written = points(ctx, &ctx.app.disk_write, 1, width * 2);
    if rows >= 2 && !read.is_empty() {
        let top = peak(&read).max(peak(&written));
        let down = rows / 2;
        lines.push(Line::raw(""));
        let graph = |values: &[f64], height, gradient, direction| {
            widgets::graph(&DISK.fractions(values, top, height), width, height, gradient, direction, ctx.symbols)
        };
        lines.extend(graph(&read, rows - down, &ctx.theme.download_graph, Direction::Up));
        lines.extend(graph(&written, down, &ctx.theme.upload_graph, Direction::Down));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

/// The panel `part`, for `width` columns inside its border.
fn build(ctx: &Ctx<'_>, part: Part, width: usize, wide: bool) -> Panel {
    let accent = &ctx.theme.accent;
    let (title, accent, lines) = match part {
        Part::Core => ("Bitcoin Core", accent.chain, core(ctx, width, wide)),
        Part::Networks => ("Networks", accent.network, networks(ctx, width, wide)),
        Part::Indexes => ("Indexes", accent.chain, indexes(ctx, wide)),
        Part::Tips => ("Chain tips", accent.chain, tips(ctx)),
        Part::IndexesAndTips => {
            let mut lines = indexes(ctx, wide);
            lines.push(Line::raw(""));
            lines.extend(tips(ctx));
            ("Indexes and chain tips", accent.chain, lines)
        }
        Part::Memory => ("Memory", accent.host, memory(ctx, width)),
        Part::Disks => ("Disks", accent.host, disks(ctx, width)),
        Part::Addresses => ("Local addresses and address manager", accent.network, addresses(ctx, width)),
        Part::Host => ("Host", accent.host, host(ctx)),
        Part::Processes => ("Processes", accent.host, processes(ctx, width, PROCESSES_LISTED)),
        Part::PrivateBroadcast => ("Private broadcast", accent.network, vec![private_broadcast(ctx)]),
    };
    Panel { title, accent, lines }
}

/// A version number such as 310000 as `31.0.0`.
fn version(number: u64) -> String {
    format!("{}.{}.{}", number / 10_000, number / 100 % 100, number % 100)
}

/// A line saying the node hasn't answered yet.
fn waiting(ctx: &Ctx<'_>) -> Vec<Line<'static>> {
    vec![Line::styled("Waiting for the node", ctx.styles.faint)]
}

/// The node: version, uptime, chain, disk, network.
fn core(ctx: &Ctx<'_>, width: usize, wide: bool) -> Vec<Line<'static>> {
    let overview = ctx.app.overview.as_deref();
    let network = overview.and_then(|o| o.network.as_ref());
    let chain = overview.and_then(|o| o.chain.as_ref());
    let sample = ctx.app.system.as_deref();
    let label = if wide { 10 } else { 9 };
    let warned = warnings(ctx);
    let mut lines = Vec::new();
    if let Some(n) = network {
        let agent = sanitize::for_screen(&n.subversion).into_owned();
        lines.push(kv(ctx, "Version", label, vec![v(version(n.version)), dot(ctx), v(agent)]));
        if wide && warned.is_empty() {
            lines.push(kv(ctx, "Protocol", label, vec![v(n.protocolversion.to_string())]));
        }
    }
    let node_uptime = overview.and_then(|o| o.node.uptime);
    // The host's uptime has its own panel in the wide layout.
    let host_uptime = sample.and_then(|s| s.uptime).filter(|_| !wide);
    if node_uptime.is_some() || host_uptime.is_some() {
        let mut spans = Vec::new();
        if let Some(seconds) = node_uptime {
            spans.extend([l(ctx, if wide { "bitcoind " } else { "node " }), v(format::duration(seconds as f64))]);
        }
        if let Some(seconds) = host_uptime {
            if !spans.is_empty() {
                spans.push(dot(ctx));
            }
            spans.extend([l(ctx, "host "), v(format::duration(seconds as f64))]);
        }
        lines.push(kv(ctx, "Uptime", label, spans));
    }
    if let Some(c) = chain {
        let pruned = if c.pruned { "pruned" } else { "not pruned" };
        let name = sanitize::for_screen(&c.chain).into_owned();
        let size = format::bytes(c.size_on_disk as f64, 0);
        lines.push(kv(ctx, "Chain", label, vec![v(name), dot(ctx), v(pruned), dot(ctx), v(size)]));
    }
    if let Some((free, total)) = sample.and_then(|s| s.disk) {
        let text = format!(" {} free", format::bytes(free as f64, 0));
        let bar = width.saturating_sub(label + text.chars().count()).min(if wide { 22 } else { 14 });
        let used = share(total.saturating_sub(free), total);
        let mut spans = widgets::meter(used, bar, &ctx.theme.usage, ctx.theme.faint, ctx.symbols);
        spans.push(v(text));
        lines.push(kv(ctx, "Disk", label, spans));
    }
    if let Some(n) = network {
        let state = if n.networkactive { v("active") } else { Span::styled("off", ctx.styles.warning) };
        let spans = vec![
            state,
            dot(ctx),
            v(n.connections_in.to_string()),
            l(ctx, " in "),
            v(n.connections_out.to_string()),
            l(ctx, " out"),
        ];
        lines.push(kv(ctx, "Network", label, spans));
        if wide && warned.is_empty() && !n.localservicesnames.is_empty() {
            let names: Vec<String> =
                n.localservicesnames.iter().map(|s| sanitize::for_screen(s).into_owned()).collect();
            let text = common::fit(&names.join(" "), width.saturating_sub(label));
            lines.push(kv(ctx, "Services", label, vec![v(text)]));
        }
    }
    if let Some((median, max)) = overview.and_then(|o| o.latency.median_and_max()) {
        let spans =
            vec![v(format!("{median} ms")), l(ctx, " median"), dot(ctx), v(format!("{max} ms")), l(ctx, " max")];
        lines.push(kv(ctx, "Latency", label, spans));
    }
    if lines.is_empty() {
        return waiting(ctx);
    }
    lines.extend(warned);
    lines
}

/// The Networks panel's lines for the overview, in `width` columns: as in the wide layout, the
/// local addresses left to the Node screen.
pub(super) fn networks_lines(ctx: &Ctx<'_>, width: usize) -> Vec<Line<'static>> {
    networks(ctx, width, true)
}

/// The node's own address `address:port`, or [`HIDDEN`], in `width` columns.
fn local_address(ctx: &Ctx<'_>, address: &str, port: u16, width: usize) -> String {
    if ctx.app.hide_addresses {
        return HIDDEN.to_owned();
    }
    format::shorten_middle(&format!("{}:{port}", sanitize::for_screen(address)), width)
}

/// Each network's reachability and peers, inbound, outbound and of those full-relay and
/// block-relay-only, with whether it is limited where there is room; then each proxy with its
/// networks, and the local addresses in the narrower layouts. Under 33 columns the reachability
/// shows as a faint name for networks that can't be reached, and proxies show only whole.
fn networks(ctx: &Ctx<'_>, width: usize, wide: bool) -> Vec<Line<'static>> {
    let overview = ctx.app.overview.as_deref();
    let Some(n) = overview.and_then(|o| o.network.as_ref()) else { return waiting(ctx) };
    let peers = overview.map(|o| o.peer_list.peers()).unwrap_or_default();
    let limited = width >= 44;
    // Narrower than the reach column needs: unreachable networks' names are faint instead.
    let narrow = width < 33;
    let mut heading = if narrow { "Net     In  Out Full Blk" } else { "Net    Reach   In  Out Full Block" }.to_owned();
    if limited {
        heading.push_str("  Limited");
    }
    let mut lines = vec![Line::styled(heading, ctx.styles.label)];
    for net in &n.networks {
        let name = network_name(&net.name);
        let reach = if net.reachable { Span::styled("✓    ", ctx.styles.good) } else { l(ctx, "✗    ") };
        let on: Vec<_> = peers.iter().filter(|p| p.network == net.name).collect();
        let count = |kind: &dyn Fn(&&&crate::rpc::types::PeerInfo) -> bool| on.iter().filter(kind).count();
        let inbound = count(&|p| p.inbound);
        let full = count(&|p| p.connection_type == "outbound-full-relay");
        let block = count(&|p| p.connection_type == "block-relay-only");
        let name_style =
            if narrow && !net.reachable { ctx.styles.faint } else { fg(common::network_color(ctx, &net.name)) };
        let mut spans = vec![Span::styled(format!("{name:<7}"), name_style)];
        if narrow {
            spans.push(v(format!("{inbound:>3}{:>5}{full:>5}{block:>4}", on.len() - inbound)));
        } else {
            spans.extend([reach, v(format!("{inbound:>4}{:>5}{full:>5}{block:>6}", on.len() - inbound))]);
        }
        if limited {
            spans.push(v(format!("  {}", if net.limited { "yes" } else { "no" })));
        }
        lines.push(Line::from(spans));
    }
    // Each proxy once, with the networks it carries.
    let mut proxies: Vec<(&str, Vec<String>)> = Vec::new();
    for net in n.networks.iter().filter(|net| !net.proxy.is_empty()) {
        match proxies.iter_mut().find(|(proxy, _)| *proxy == net.proxy) {
            Some((_, names)) => names.push(network_name(&net.name)),
            None => proxies.push((&net.proxy, vec![network_name(&net.name)])),
        }
    }
    let mut labelled = false;
    for (proxy, names) in &proxies {
        let shown = if ctx.app.hide_addresses { HIDDEN.to_owned() } else { sanitize::for_screen(proxy).into_owned() };
        let names = names.join(" ");
        let room = width.saturating_sub(7 + names.chars().count() + 3);
        // The narrow form leaves out a proxy it can't show whole.
        if narrow && shown.chars().count() > room {
            continue;
        }
        let shown = format::shorten_middle(&shown, room);
        lines.push(kv(ctx, if labelled { "" } else { "Proxy" }, 7, vec![v(shown), dot(ctx), l(ctx, names)]));
        labelled = true;
    }
    if !wide && !n.localaddresses.is_empty() {
        lines.push(Line::raw(""));
        for (i, local) in n.localaddresses.iter().enumerate() {
            let address = local_address(ctx, &local.address, local.port, width.saturating_sub(7));
            lines.push(kv(ctx, if i == 0 { "Local" } else { "" }, 7, vec![v(address)]));
        }
    }
    lines
}

/// The indexes: those the node reports, and the usual ones it doesn't have, as off.
fn indexes(ctx: &Ctx<'_>, wide: bool) -> Vec<Line<'static>> {
    let Some(reported) = ctx.app.overview.as_deref().and_then(|o| o.node.indexes.as_ref()) else {
        return waiting(ctx);
    };
    let mut names: Vec<String> = KNOWN_INDEXES.iter().map(|s| (*s).to_owned()).collect();
    names.extend(reported.iter().map(|(name, _)| name.clone()).filter(|name| !KNOWN_INDEXES.contains(&name.as_str())));
    let column = names.iter().map(|n| n.chars().count()).max().unwrap_or(0) + 2;
    names
        .into_iter()
        .map(|name| {
            let state = match reported.iter().find(|(n, _)| *n == name) {
                Some((_, info)) if info.synced && wide => {
                    vec![Span::styled("✓ ", ctx.styles.good), v(format::count(info.best_block_height))]
                }
                Some((_, info)) if info.synced => vec![Span::styled("✓ ", ctx.styles.good), v("synced")],
                Some((_, info)) => {
                    vec![Span::styled(format!("… {}", format::count(info.best_block_height)), ctx.styles.warning)]
                }
                None => vec![Span::styled("— off", ctx.styles.faint)],
            };
            kv(ctx, &sanitize::for_screen(&name), column, state)
        })
        .collect()
}

/// The chain tips by status: the active tip's height, the others' count and highest.
fn tips(ctx: &Ctx<'_>) -> Vec<Line<'static>> {
    let Some(tips) = ctx.app.overview.as_deref().and_then(|o| o.node.tips.as_ref()) else { return waiting(ctx) };
    tips.iter()
        .map(|t| {
            let spans = match (t.status.as_str(), t.highest) {
                ("active", Some(height)) => vec![v(format::count(height))],
                (_, Some(height)) => vec![v(t.count.to_string()), dot(ctx), v(format::count(height))],
                (_, None) => vec![v(t.count.to_string())],
            };
            kv(ctx, &sanitize::for_screen(&t.status), 15, spans)
        })
        .collect()
}

/// The node's warnings, from `getblockchaininfo` and `getnetworkinfo` without repeats.
fn warnings(ctx: &Ctx<'_>) -> Vec<Line<'static>> {
    let overview = ctx.app.overview.as_deref();
    let chain = overview.and_then(|o| o.chain.as_ref()).map(|c| c.warnings.as_slice()).unwrap_or_default();
    let network = overview.and_then(|o| o.network.as_ref()).map(|n| n.warnings.as_slice()).unwrap_or_default();
    let mut seen: Vec<&str> = Vec::new();
    for warning in chain.iter().chain(network) {
        if !warning.is_empty() && !seen.contains(&warning.as_str()) {
            seen.push(warning);
        }
    }
    seen.into_iter()
        .map(|w| {
            // Masked by the collector when read under `--hide-addresses`.
            Line::from(vec![Span::styled("▲ ", ctx.styles.warning), v(sanitize::for_screen(w).into_owned())])
        })
        .collect()
}

/// The local addresses, then the address manager's new and tried addresses by network.
fn addresses(ctx: &Ctx<'_>, width: usize) -> Vec<Line<'static>> {
    let overview = ctx.app.overview.as_deref();
    let mut lines: Vec<Line<'static>> = overview
        .and_then(|o| o.network.as_ref())
        .map(|n| {
            n.localaddresses.iter().map(|a| Line::from(v(local_address(ctx, &a.address, a.port, width)))).collect()
        })
        .unwrap_or_default();
    if let Some(counts) = overview.and_then(|o| o.peer_list.addrman.as_ref()) {
        if !lines.is_empty() {
            lines.push(Line::raw(""));
        }
        lines.push(Line::styled(format!("{:<7}{:>9}{:>9}", "", "new", "tried"), ctx.styles.label));
        for (name, c) in counts.iter().filter(|(name, c)| name.as_str() != "all_networks" && c.total > 0) {
            lines.push(Line::from(vec![
                Span::styled(format!("{:<7}", network_name(name)), fg(common::network_color(ctx, name))),
                v(format!("{:>9}{:>9}", format::count(c.new), format::count(c.tried))),
            ]));
        }
    }
    if lines.is_empty() { waiting(ctx) } else { lines }
}

/// The host's readings, or why there are none.
fn sample<'a>(ctx: &'a Ctx<'_>) -> Result<&'a Sample, Vec<Line<'static>>> {
    ctx.app.system.as_deref().ok_or_else(|| vec![Line::styled("Host readings need Linux", ctx.styles.faint)])
}

/// The host: uptime, load and temperature, and the data directory's disk traffic now, one a line.
fn host(ctx: &Ctx<'_>) -> Vec<Line<'static>> {
    let sample = match sample(ctx) {
        Ok(sample) => sample,
        Err(lines) => return lines,
    };
    let label = 12;
    let mut lines = Vec::new();
    if let Some(seconds) = sample.uptime {
        lines.push(kv(ctx, "Uptime", label, vec![v(format::duration(seconds as f64))]));
    }
    if let Some([one, five, fifteen]) = sample.load {
        lines.push(kv(ctx, "Load", label, vec![v(format!("{one:.2} {five:.2} {fifteen:.2}"))]));
    }
    if let Some(t) = sample.temperature {
        lines.push(kv(ctx, "Temperature", label, vec![v(format!("{t:.0}°C"))]));
    }
    if let Some((read, written)) = sample.disk_io {
        lines.push(kv(
            ctx,
            "Disk read",
            label,
            vec![Span::styled("↑ ", fg(ctx.theme.download)), v(format::rate(read))],
        ));
        let spans = vec![Span::styled("↓ ", fg(ctx.theme.upload)), v(format::rate(written))];
        lines.push(kv(ctx, "Disk write", label, spans));
    }
    if lines.is_empty() { vec![Line::styled("No host readings", ctx.styles.faint)] } else { lines }
}

/// `part` of `whole` as a whole percentage.
fn percent(part: u64, whole: u64) -> String {
    format!("{:.0}%", share(part, whole) * 100.0)
}

/// The memory: the total, then used, available, cached and free, and the swap used, each with its
/// meter, share and size.
fn memory(ctx: &Ctx<'_>, width: usize) -> Vec<Line<'static>> {
    let sample = match sample(ctx) {
        Ok(sample) => sample,
        Err(lines) => return lines,
    };
    let Some(m) = sample.memory else { return vec![Line::styled("No memory reading", ctx.styles.faint)] };
    let label = 10;
    let size = |bytes: u64| format::bytes(bytes as f64, 1);
    let mut lines = vec![kv(ctx, "Total", label, vec![v(size(m.total))])];
    let mut rows = vec![
        ("Used", m.total.saturating_sub(m.available), m.total),
        ("Available", m.available, m.total),
        ("Cached", m.cached, m.total),
        ("Free", m.free, m.total),
    ];
    if m.swap_total > 0 {
        rows.push(("Swap", m.swap_total.saturating_sub(m.swap_free), m.swap_total));
    }
    for (name, part, whole) in rows {
        let numbers = format!(" {:>4} {:>9}", percent(part, whole), size(part));
        let bar = width.saturating_sub(label + numbers.chars().count()).min(30);
        let mut spans = widgets::meter(share(part, whole), bar, &ctx.theme.usage, ctx.theme.faint, ctx.symbols);
        spans.push(v(numbers));
        lines.push(kv(ctx, name, label, spans));
    }
    lines
}

/// The mounted disks: each one's mount point with its free space and size, then a meter of the
/// space used and the share free.
fn disks(ctx: &Ctx<'_>, width: usize) -> Vec<Line<'static>> {
    let sample = match sample(ctx) {
        Ok(sample) => sample,
        Err(lines) => return lines,
    };
    let Some(mounts) = sample.mounts.as_ref() else { return vec![Line::styled("Reading the disks", ctx.styles.faint)] };
    if mounts.is_empty() {
        return vec![Line::styled("No disks found", ctx.styles.faint)];
    }
    let mut lines = Vec::new();
    for mount in mounts {
        let size = |bytes: u64| format::bytes(bytes as f64, 1);
        let values = format!("{} free of {}", size(mount.free), size(mount.total));
        let point = sanitize::for_screen(&mount.point).into_owned();
        let room = width.saturating_sub(values.chars().count() + 1);
        let point = format::shorten_middle(&point, room);
        let gap = width.saturating_sub(point.chars().count() + values.chars().count());
        lines.push(Line::from(vec![v(point), v(" ".repeat(gap)), l(ctx, values)]));
        let free = format!(" {:>4} free", percent(mount.free, mount.total));
        let bar = width.saturating_sub(free.chars().count());
        let used = share(mount.total.saturating_sub(mount.free), mount.total);
        let mut spans = widgets::meter(used, bar, &ctx.theme.usage, ctx.theme.faint, ctx.symbols);
        spans.push(v(free));
        lines.push(Line::from(spans));
    }
    lines
}

/// A program's path in `width` columns: whole where it fits, else its file name, its end kept.
fn tail(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_owned();
    }
    let text = text.rsplit_once('/').map_or(text, |(_, name)| name);
    let count = text.chars().count();
    if count <= width {
        return text.to_owned();
    }
    let kept: String = text.chars().skip(count - width.saturating_sub(1)).collect();
    format!("…{kept}")
}

/// The busiest processes, at most `rows` under a heading: id, program, threads where there is
/// room, share of the CPU, memory and share of the memory where there is room.
fn processes(ctx: &Ctx<'_>, width: usize, rows: usize) -> Vec<Line<'static>> {
    let sample = match sample(ctx) {
        Ok(sample) => sample,
        Err(lines) => return lines,
    };
    let Some(list) = sample.processes.as_ref() else {
        return vec![Line::styled("Reading the processes", ctx.styles.faint)];
    };
    let total = sample.memory.map_or(0, |m| m.total);
    let all = width >= 56;
    let fixed = if all { 7 + 1 + 5 + 7 + 10 + 6 } else { 7 + 1 + 7 + 10 };
    let program = width.saturating_sub(fixed).max(4);
    let mut heading = format!("{:>7} {:<program$}", "PID", "Program");
    if all {
        heading.push_str(&format!("{:>5}", "Thr"));
    }
    heading.push_str(&format!("{:>7}{:>10}", "CPU%", "Memory"));
    if all {
        heading.push_str(&format!("{:>6}", "Mem%"));
    }
    let mut lines = vec![Line::styled(heading, ctx.styles.label)];
    for p in list.iter().take(rows) {
        let command = tail(&sanitize::for_screen(&p.command), program);
        let cpu = p.cpu.map_or_else(|| "—".to_owned(), |c| format!("{:.1}", c * 100.0));
        let mut text = format!("{:>7} {command:<program$}", p.pid);
        if all {
            text.push_str(&format!("{:>5}", p.threads));
        }
        text.push_str(&format!("{cpu:>7}{:>10}", format::bytes(p.memory as f64, 1)));
        if all {
            text.push_str(&format!("{:>6.1}", share(p.memory, total) * 100.0));
        }
        lines.push(Line::from(v(text)));
    }
    lines
}

/// Whether the node broadcasts privately, and how many transactions are queued.
fn private_broadcast(ctx: &Ctx<'_>) -> Line<'static> {
    match ctx.app.overview.as_deref().map(|o| o.node.private_broadcast) {
        Some(PrivateBroadcast::Off) => Line::from(vec![v("Off"), l(ctx, " (-privatebroadcast not set)")]),
        Some(PrivateBroadcast::Queued(count)) => Line::from(vec![
            Span::styled("On", ctx.styles.good),
            dot(ctx),
            v(count.to_string()),
            l(ctx, if count == 1 { " transaction queued" } else { " transactions queued" }),
        ]),
        _ => Line::styled("Waiting for the node", ctx.styles.faint),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Core's version numbers as written.
    #[test]
    fn versions() {
        assert_eq!(version(310_000), "31.0.0");
        assert_eq!(version(290_100), "29.1.0");
        assert_eq!(version(310_002), "31.0.2");
    }
}
