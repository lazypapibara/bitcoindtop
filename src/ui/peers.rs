//! The Peers screen: a summary of the connections, the table of peers and the selected peer's
//! detail.
//!
//! The layout follows the window's size:
//!
//! - **wide** (160 columns and more, 20 rows and more): a summary of three lines, the address
//!   manager's among them, then the table beside the selected peer's detail, which follows the
//!   selection, so `Enter` has nothing to open; the table takes the columns first, until the
//!   longest address shows whole, and the detail the rest, at least 46;
//! - **narrower**: a summary of two lines, then the table; `Enter` opens the detail full screen;
//! - **compact** (under 80 columns): the summary in one line, when there is room, then the table.
//!
//! The table's columns go in this order as the window narrows: the traffic
//! sparkline, the client's name (its version stays), bytes sent, bytes received, then the v2 mark,
//! the client, the connection type and the address; the id, network, ping and age always stay.
//! The address takes the columns left, until the longest one shows whole.
//!
//! `x` switches the table to the extended view: every `getpeerinfo` field as a column, the id kept
//! on the left and the rest scrolling sideways with ← and →, a whole column at a
//! time, so none is ever cut, except the only one there is room for in a very narrow window.
//!
//! Addresses come from the node and are drawn through the sanitiser; with `--hide-addresses` they
//! are never drawn at all.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::app::{App, Screen, WidthKey};
use super::common::{
    Ctx, FRAME, PEER_TRAFFIC, dot, fg, fit, kv, l, network_color, network_name, none, points, put, rows, steady, v,
    whole,
};
use super::layout::{self, Need, Width};
use super::theme::Theme;
use super::widgets::{self, Direction, Symbols};
use crate::model::history::peak;
use crate::model::peers::{self, PeerList};
use crate::rpc::types::PeerInfo;
use crate::{format, sanitize};

/// Where the widest address the table has needed is kept, so its column doesn't jump about.
const ADDRESS_WIDTH: WidthKey = WidthKey { screen: Screen::Peers, panel: 0, full: false };
/// The fewest rows the table gets: a heading and two peers, in their panel.
const TABLE: u16 = 5;
/// The width of the detail beside the table in the wide layout, with room to spare.
const DETAIL_WIDE: u16 = 55;
/// The narrowest the detail beside the table gets: its lines wrap from there.
const DETAIL_LEAST: u16 = 46;
/// The fewest rows for the wide layout.
const WIDE_ROWS: u16 = 20;
/// The narrowest the address column gets.
const ADDRESS_MIN: usize = 12;
/// How much wider than its least the address must be for the sparkline and the client's name to
/// stay: they go before the address is squeezed.
const ADDRESS_ROOMY: usize = 7;
/// The widest the extended view's address columns get: an IPv6 address.
const ADDRESS_MAX: usize = 40;
/// The widest the table's address column gets: an onion address with its port.
const ADDRESS_LONGEST: usize = 70;
/// The cells of the traffic sparkline.
const SPARK: usize = 20;
/// The width of the detail's labels.
const LABEL: usize = 9;
/// How many message types the detail lists at most.
const MESSAGES: usize = 5;

/// Draws the Peers screen into `area`.
pub fn draw(frame: &mut Frame<'_>, area: Rect, app: &App, theme: &Theme, symbols: Symbols, now: u64) {
    // The peers' ages and last sends and receives count seconds.
    app.view.ticking.set(true);
    let ctx = Ctx { app, theme, styles: theme.styles(), symbols, now };
    let sorted = app.sorted_peers();
    let selected = app.selected_row(&sorted);
    let width = layout::classes(area.width, area.height).0;
    let wide = width == Width::Wide && area.height >= WIDE_ROWS;
    // Where the detail stands beside the table, `Enter` has nothing to open.
    let beside = wide && !app.peers.extended;
    app.view.peers_beside.set(beside);
    if app.peers.detail && !beside {
        let peer = selected.and_then(|row| sorted.get(row)).copied();
        detail(frame, area, &ctx, peer, true);
        return;
    }
    let summary_lines: u16 = match width {
        Width::Wide if wide => 3,
        Width::Compact => 1,
        _ => 2,
    };
    let top = summary_lines + 2;
    let table_area = if area.height >= top + TABLE {
        let parts = rows(area, &[top, area.height - top]);
        let [upper, lower] = parts[..] else { return };
        summary(frame, upper, &ctx, summary_lines);
        lower
    } else {
        area
    };
    if app.peers.extended {
        extended(frame, table_area, &ctx, &sorted, selected);
    } else if wide {
        // The table first, until every column and the longest address show; the detail beside it
        // from its least to its full width.
        let longest = steady(&ctx, ADDRESS_WIDTH, longest_address(&ctx, &sorted));
        let (least, full) = table_widths(longest);
        let widths =
            layout::share(table_area.width, &[Need::new(least, full), Need::new(DETAIL_LEAST, DETAIL_WIDE).at(1)]);
        let (Some(&table_width), Some(&detail_width)) = (widths.first(), widths.get(1)) else { return };
        let left = Rect { width: table_width, ..table_area };
        let right = Rect { x: left.right(), width: detail_width, ..table_area };
        table(frame, left, &ctx, &sorted, selected);
        detail(frame, right, &ctx, selected.and_then(|row| sorted.get(row)).copied(), false);
    } else {
        table(frame, table_area, &ctx, &sorted, selected);
    }
}

// --- Helpers ----------------------------------------------------------------------------------------

/// The peer list, as last read.
fn list<'a>(ctx: &Ctx<'a>) -> Option<&'a PeerList> {
    ctx.app.overview.as_ref().map(|o| o.peer_list.as_ref())
}

/// The panel's line while the node hasn't answered yet.
fn waiting(ctx: &Ctx<'_>) -> Vec<Line<'static>> {
    vec![Line::styled("Waiting for the node…", ctx.styles.faint)]
}

/// A byte count in at most four characters: `880`, `4K`, `6.1M`, `1.4G`.
fn short_bytes(bytes: u64) -> String {
    let mut value = bytes as f64;
    if value < 1000.0 {
        return bytes.to_string();
    }
    for unit in ["K", "M", "G", "T", "P"] {
        value /= 1024.0;
        if value < 9.95 {
            return format!("{value:.1}{unit}");
        }
        if value < 1000.0 {
            return format!("{value:.0}{unit}");
        }
    }
    format!("{:.0}E", value / 1024.0)
}

/// A time span in one unit: `45s`, `12m`, `20h`, `3d`.
fn span(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m", seconds / 60),
        3600..86_400 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86_400),
    }
}

/// How long ago `time` (seconds since 1970) was, or `never` for 0.
fn ago(time: u64, now: u64) -> String {
    if time == 0 { "never".to_owned() } else { span(now.saturating_sub(time)) }
}

/// A ping in whole milliseconds.
fn ms(seconds: f64) -> String {
    format::count(whole(seconds * 1000.0))
}

/// A peer's network for the table: `local` for one not publicly routable.
fn net(peer: &PeerInfo) -> String {
    match peer.network.as_str() {
        "not_publicly_routable" => "local".to_owned(),
        other => sanitize::for_screen(other).into_owned(),
    }
}

/// A peer's ping for the table, or `–`.
fn ping(peer: &PeerInfo) -> String {
    peer.pingtime.map_or_else(|| "–".to_owned(), ms)
}

/// The width of `spans` in columns.
fn width_of(spans: &[Span<'_>]) -> usize {
    spans.iter().map(Span::width).sum()
}

/// `pieces` after `label`, joined by `sep`, on as many lines `width` wide as they need; the lines
/// after the first start under the first piece.
fn wrapped(
    ctx: &Ctx<'_>,
    label: &str,
    pieces: Vec<Vec<Span<'static>>>,
    sep: &Span<'static>,
    width: usize,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut current: Vec<Span<'static>> = Vec::new();
    let room = width.saturating_sub(LABEL);
    for piece in pieces {
        if !current.is_empty() && width_of(&current) + sep.width() + width_of(&piece) > room {
            lines.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(sep.clone());
        }
        current.extend(piece);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines.into_iter().enumerate().map(|(i, spans)| kv(ctx, if i == 0 { label } else { "" }, LABEL, spans)).collect()
}

/// Pieces of text that fit in `width` columns joined by ` · `, dropping those at the end that don't.
fn joined(ctx: &Ctx<'_>, pieces: Vec<Vec<Span<'static>>>, width: usize) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    for piece in pieces {
        let extra = if spans.is_empty() { 0 } else { 3 };
        if width_of(&spans) + extra + width_of(&piece) > width {
            break;
        }
        if extra > 0 {
            spans.push(dot(ctx));
        }
        spans.extend(piece);
    }
    Line::from(spans)
}

// --- Summary ----------------------------------------------------------------------------------------

/// What the summary counts.
struct Counts {
    /// Peers.
    total: usize,
    /// Inbound peers.
    inbound: usize,
    /// Outbound peers by short type, most common first.
    outbound: Vec<(String, u32)>,
    /// Peers on v2.
    v2: u32,
    /// The median ping, seconds.
    median_ping: Option<f64>,
    /// Peers by network, most first, every network named.
    networks: Vec<(String, usize)>,
}

/// Networks listed in the summary at most, the five Core names among them.
const NETWORKS_LISTED: usize = 8;

/// Counts `peers`, from the summary made when they were read: in one pass, whatever the node sends.
fn counts(peers: &[PeerInfo], summary: &peers::PeerSummary) -> Counts {
    let mut pings: Vec<f64> = peers.iter().filter_map(|p| p.pingtime).collect();
    pings.sort_by(f64::total_cmp);
    let count = |name: &str| summary.networks.iter().find(|(n, _)| n == name).map_or(0, |&(_, c)| c);
    let mut networks: Vec<(String, usize)> = ["onion", "ipv4", "ipv6", "i2p", "cjdns"]
        .iter()
        .map(|&n| (n.to_owned(), usize::try_from(count(n)).unwrap_or(usize::MAX)))
        .collect();
    let others: Vec<(String, usize)> = summary
        .networks
        .iter()
        .filter(|(name, _)| !networks.iter().any(|(n, _)| n == name))
        .take(NETWORKS_LISTED - networks.len())
        .map(|(name, c)| (name.clone(), usize::try_from(*c).unwrap_or(usize::MAX)))
        .collect();
    networks.extend(others);
    networks.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    Counts {
        total: peers.len(),
        inbound: peers.iter().filter(|p| p.inbound).count(),
        outbound: summary.outbound_types.clone(),
        v2: summary.v2,
        median_ping: pings.get(pings.len() / 2).copied(),
        networks,
    }
}

/// The summary in `lines` lines: one in compact windows, two in narrower ones, three in wide ones.
fn summary(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>, lines: u16) {
    let hint = match (ctx.app.peers.extended, lines >= 3) {
        (true, _) => "compact view",
        (false, true) => "extended view",
        (false, false) => "extended",
    };
    let block = widgets::panel_with_hints("Peers", ctx.theme.accent.network, &[("x", hint)], &ctx.styles, ctx.symbols);
    let width = usize::from(block.inner(area).width);
    let Some(list) = list(ctx).filter(|list| !list.peers().is_empty()) else {
        put(frame, area, block, waiting(ctx));
        return;
    };
    let summary = ctx.app.overview.as_ref().and_then(|o| o.peers.clone()).unwrap_or_default();
    let c = counts(list.peers(), &summary);
    let wide = lines >= 3;
    let outbound: u32 = c.outbound.iter().map(|(_, n)| n).sum();
    let types: Vec<String> = c
        .outbound
        .iter()
        .map(|(kind, n)| match (wide, kind.as_str()) {
            (true, "full") => format!("{n} full relay"),
            (true, "block") => format!("{n} block relay"),
            _ => format!("{n} {}", sanitize::for_screen(kind)),
        })
        .collect();
    let mut first = vec![vec![v(c.total.to_string()), l(ctx, " peers")]];
    let (out, inbound) = if wide { ("outbound ", "inbound ") } else { ("out ", "in ") };
    let mut out_piece = vec![l(ctx, out), v(outbound.to_string())];
    if lines > 1 && !types.is_empty() {
        out_piece.push(l(ctx, format!(" ({})", types.join(", "))));
    }
    first.push(out_piece);
    first.push(vec![l(ctx, inbound), v(c.inbound.to_string())]);
    let v2 = if wide { format!("{} of {}", c.v2, c.total) } else { format!("{}/{}", c.v2, c.total) };
    first.push(vec![l(ctx, "v2 "), v(if lines > 1 { v2 } else { c.v2.to_string() })]);
    if let Some(p) = c.median_ping {
        first.push(vec![l(ctx, "median ping "), v(ms(p)), l(ctx, " ms")]);
    }
    let mut shown = vec![joined(ctx, first, width)];
    if lines > 1 {
        let mut networks: Vec<Vec<Span<'static>>> = c
            .networks
            .iter()
            .map(|(name, n)| {
                vec![Span::styled(format!("{} ", network_name(name)), fg(network_color(ctx, name))), v(n.to_string())]
            })
            .collect();
        let banned = list.banned.map(|b| b.count);
        let next_unban = list.banned.and_then(|b| b.next_end).map(|end| end.saturating_sub(ctx.now));
        if wide {
            let mut line = vec![l(ctx, "By network   ")];
            line.extend(joined(ctx, networks, width / 2).spans);
            if let Some(n) = banned {
                let pad = (width / 2 + 13).saturating_sub(width_of(&line));
                line.extend([v(" ".repeat(pad)), l(ctx, "Banned "), v(n.to_string())]);
                if let Some(next) = next_unban {
                    line.extend([dot(ctx), l(ctx, "next unban in "), v(span(next))]);
                }
            }
            shown.push(Line::from(line));
            shown.push(addrman(ctx, list, width));
        } else {
            if let Some(n) = banned {
                networks.push(vec![l(ctx, "banned "), v(n.to_string())]);
            }
            shown.push(joined(ctx, networks, width));
        }
    }
    put(frame, area, block, shown);
}

/// The address manager's counts: all networks, then each with addresses, most first.
fn addrman(ctx: &Ctx<'_>, list: &PeerList, width: usize) -> Line<'static> {
    let mut line = vec![l(ctx, "Address manager  ")];
    let Some(counts) = &list.addrman else {
        line.push(none(ctx));
        return Line::from(line);
    };
    let mut pieces = Vec::new();
    if let Some(all) = counts.get("all_networks") {
        pieces.push(vec![l(ctx, "new "), v(format::count(all.new)), l(ctx, " / tried "), v(format::count(all.tried))]);
    }
    let mut networks: Vec<_> = counts.iter().filter(|(name, c)| *name != "all_networks" && c.total > 0).collect();
    networks.sort_by_key(|(_, c)| std::cmp::Reverse(c.total));
    for (name, c) in networks {
        pieces.push(vec![
            Span::styled(format!("{} ", network_name(name)), fg(network_color(ctx, name))),
            v(format::count(c.new)),
            l(ctx, " / "),
            v(format::count(c.tried)),
        ]);
    }
    let room = width.saturating_sub(width_of(&line));
    line.extend(joined(ctx, pieces, room).spans);
    Line::from(line)
}

// --- Table ------------------------------------------------------------------------------------------

/// A column of the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Col {
    /// The node's id.
    Id,
    /// The connection type in a word.
    Kind,
    /// The network.
    Net,
    /// The host, as wide as there is room for.
    Address,
    /// The client's name and version.
    Client,
    /// The client's version.
    Version,
    /// The ping, ms.
    Ping,
    /// Bytes received.
    Received,
    /// Bytes sent.
    Sent,
    /// Time connected.
    Age,
    /// The v2 transport's mark.
    V2,
    /// The traffic sparkline.
    Traffic,
}

/// Every column, in order.
const ALL: [Col; 12] = [
    Col::Id,
    Col::Kind,
    Col::Net,
    Col::Address,
    Col::Client,
    Col::Version,
    Col::Ping,
    Col::Received,
    Col::Sent,
    Col::Age,
    Col::V2,
    Col::Traffic,
];

/// One past the last level that goes.
const LAST: u8 = 9;

impl Col {
    /// The heading and the width, the gap before it included; the address's is its least.
    fn shape(self) -> (&'static str, usize) {
        match self {
            Self::Id => ("ID", 5),
            Self::Kind => ("Type", 7),
            Self::Net => ("Net", 6),
            Self::Address => ("Address", 1 + ADDRESS_MIN),
            Self::Client => ("Client", 15),
            Self::Version => ("Client", 9),
            Self::Ping => ("Ping", 6),
            Self::Received => ("↓", 6),
            Self::Sent => ("↑", 6),
            Self::Age => ("Age", 5),
            Self::V2 => ("", 3),
            Self::Traffic => ("Traffic", 1 + SPARK),
        }
    }

    /// Whether it shows once the levels up to `dropped` have gone: the sparkline goes first, then
    /// the client's name, leaving its version, then bytes sent and received, the v2 mark, the
    /// version, the type and the address.
    fn kept(self, dropped: u8) -> bool {
        let level = match self {
            Self::Id | Self::Net | Self::Ping | Self::Age => return true,
            Self::Version => return (2..6).contains(&dropped),
            Self::Traffic => 1,
            Self::Client => 2,
            Self::Sent => 3,
            Self::Received => 4,
            Self::V2 => 5,
            Self::Kind => 7,
            Self::Address => 8,
        };
        level > dropped
    }

    /// Whether its cells are aligned right.
    fn right(self) -> bool {
        matches!(self, Self::Id | Self::Ping | Self::Received | Self::Sent | Self::Age)
    }
}

/// The columns of the longest of the peers' addresses as the table shows them, up to
/// [`ADDRESS_LONGEST`].
fn longest_address(ctx: &Ctx<'_>, peers: &[&PeerInfo]) -> u16 {
    let longest = peers.iter().map(|p| peers::host(p, ctx.app.hide_addresses).chars().count()).max().unwrap_or(0);
    u16::try_from(longest.clamp(ADDRESS_MIN, ADDRESS_LONGEST)).unwrap_or(u16::MAX)
}

/// The table's least and full widths, borders included: every column with the address at its
/// least and roomy enough to keep the sparkline, then with the address `longest` columns wide.
fn table_widths(longest: u16) -> (u16, u16) {
    let columns: usize = ALL.iter().filter(|c| c.kept(0)).map(|c| c.shape().1).sum();
    let least = 1 + columns + ADDRESS_ROOMY;
    let full = 1 + columns - ADDRESS_MIN + usize::from(longest);
    let border = |inner: usize| u16::try_from(inner).unwrap_or(u16::MAX).saturating_add(FRAME);
    (border(least), border(full.max(least)))
}

/// The columns that fit in `width` after the selection mark, and the address's width: at most
/// `longest`.
fn fitting(width: usize, longest: usize) -> (Vec<Col>, usize) {
    let room = width.saturating_sub(1);
    let used = |dropped: u8| ALL.iter().filter(|c| c.kept(dropped)).map(|c| c.shape().1).sum::<usize>();
    let roomy = |dropped: u8| if dropped < 2 { ADDRESS_ROOMY } else { 0 };
    let dropped = (0..=LAST).find(|&d| used(d) + roomy(d) <= room).unwrap_or(LAST);
    let columns: Vec<Col> = ALL.into_iter().filter(|c| c.kept(dropped)).collect();
    let address = if columns.contains(&Col::Address) {
        (room.saturating_sub(used(dropped)) + ADDRESS_MIN).min(longest.max(ADDRESS_MIN))
    } else {
        0
    };
    (columns, address)
}

/// The cell of `col` for `peer`, `width` wide with its gap.
fn cell(ctx: &Ctx<'_>, col: Col, peer: &PeerInfo, width: usize) -> Vec<Span<'static>> {
    let inner = width.saturating_sub(1);
    let pad = |text: String| {
        if col.right() { v(format!("{text:>width$}")) } else { v(format!(" {}", fit(&text, inner))) }
    };
    match col {
        Col::Id => vec![pad(peer.id.to_string())],
        Col::Kind => vec![pad(peers::kind(&peer.connection_type).to_owned())],
        Col::Net => vec![Span::styled(format!(" {}", fit(&net(peer), inner)), fg(network_color(ctx, &peer.network)))],
        Col::Address => {
            let mut host = peers::host(peer, ctx.app.hide_addresses);
            if host.starts_with('(') && host.chars().count() > inner {
                host = format!("({})", sanitize::for_screen(&peer.network));
            }
            let style = if host.starts_with('(') { ctx.styles.label } else { Style::default() };
            vec![Span::styled(format!(" {}", fit(&peers::fit_host(&host, inner), inner)), style)]
        }
        Col::Client => vec![pad(peers::client(&peer.subver))],
        Col::Version => vec![pad(peers::client_version(&peer.subver))],
        Col::Ping => vec![pad(ping(peer))],
        Col::Received => vec![pad(short_bytes(peer.bytesrecv))],
        Col::Sent => vec![pad(short_bytes(peer.bytessent))],
        Col::Age => vec![pad(span(ctx.now.saturating_sub(peer.conntime)))],
        Col::V2 => vec![v(if peer.transport_protocol_type == "v2" { " v2" } else { "   " })],
        Col::Traffic => {
            let mut spans = vec![v(" ")];
            spans.extend(sparkline(ctx, peer.id));
            let drawn = width_of(&spans);
            spans.push(v(" ".repeat(width.saturating_sub(drawn))));
            spans
        }
    }
}

/// A peer's traffic, received and sent together, over its last 40 readings, about two and a half
/// minutes at the default interval, as [`SPARK`]
/// cells on the peers' common scale, so rows compare; the newest on the right.
fn sparkline(ctx: &Ctx<'_>, id: u64) -> Vec<Span<'static>> {
    let Some(traffic) = ctx.app.histories.traffic(id) else { return Vec::new() };
    // Two points a cell, as the trail draws them, a point for each reading: the peers are read
    // every two intervals, so the graph moves on at each read.
    let every = 2;
    let received = points(ctx, traffic.received(), every, SPARK * 2);
    let sent = points(ctx, traffic.sent(), every, SPARK * 2);
    let total: Vec<f64> = received.iter().zip(&sent).map(|(r, s)| r + s).collect();
    widgets::trail(&PEER_TRAFFIC.fractions(&total, peak(&total), 1), SPARK, &ctx.theme.download_graph, ctx.symbols)
}

/// The table of peers in `sorted` order, the selected row marked and kept in view.
fn table(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>, sorted: &[&PeerInfo], selected: Option<usize>) {
    let sort = format!("sort: {}", ctx.app.peers.sort.name());
    let hints: Vec<(&str, &str)> = if area.width >= 80 && !ctx.app.view.peers_beside.get() {
        vec![("s", sort.as_str()), ("Enter", "detail")]
    } else {
        vec![("s", sort.as_str())]
    };
    let block = widgets::panel_with_hints("Connected", ctx.theme.accent.network, &hints, &ctx.styles, ctx.symbols);
    let inner = block.inner(area);
    if sorted.is_empty() {
        put(frame, area, block, waiting(ctx));
        return;
    }
    let width = usize::from(inner.width);
    let longest = steady(ctx, ADDRESS_WIDTH, longest_address(ctx, sorted));
    let (columns, address) = fitting(width, usize::from(longest));
    let col_width = |c: Col| if c == Col::Address { address + 1 } else { c.shape().1 };
    let heads: Vec<(&str, usize, bool)> = columns.iter().map(|&c| (c.shape().0, col_width(c), c.right())).collect();
    let lines = rows_in_view(ctx, &heads, sorted, selected, usize::from(inner.height), |peer| {
        columns.iter().flat_map(|&c| cell(ctx, c, peer, col_width(c))).collect()
    });
    frame.render_widget(block, area);
    frame.render_widget(Paragraph::new(lines), inner);
}

/// The heading of `heads` (name, width with its gap, aligned right), then the rows of `sorted` that
/// fit in `height` lines with the selected one among them and marked, each drawn by `row`.
fn rows_in_view<'p>(
    ctx: &Ctx<'_>,
    heads: &[(&str, usize, bool)],
    sorted: &[&'p PeerInfo],
    selected: Option<usize>,
    height: usize,
    row: impl Fn(&'p PeerInfo) -> Vec<Span<'static>>,
) -> Vec<Line<'static>> {
    let mut heading = String::from(" ");
    for &(name, w, right) in heads {
        if right {
            heading.push_str(&format!("{name:>w$}"));
        } else {
            heading.push_str(&format!(" {}", fit(name, w.saturating_sub(1))));
        }
    }
    let mut lines = vec![Line::styled(heading, ctx.styles.label)];
    let visible = height.saturating_sub(1);
    let offset = (selected.unwrap_or(0) + 1).saturating_sub(visible);
    for (i, &peer) in sorted.iter().enumerate().skip(offset).take(visible) {
        let mine = selected == Some(i);
        let mut spans = vec![if mine { Span::styled("▶", ctx.styles.key) } else { v(" ") }];
        spans.extend(row(peer));
        if mine {
            // The selected row's cells all take the selection's colours: a cell in its own colour
            // could vanish on the selection, as a blue network name on a blue selection does.
            spans.iter_mut().skip(1).for_each(|span| span.style = Style::default());
        }
        let line = Line::from(spans);
        lines.push(if mine { line.style(ctx.styles.selected) } else { line });
    }
    lines
}

// --- Extended view ----------------------------------------------------------------------------------

/// A column of the extended view: every field of `getpeerinfo` but the id, which stays on the left,
/// and the bytes per message, which the detail draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ext {
    /// The connection type in a word.
    Kind,
    /// The network.
    Net,
    /// The peer's address.
    Address,
    /// The local address the connection is bound to.
    Bind,
    /// The user agent.
    Client,
    /// The protocol version.
    Protocol,
    /// The last ping, ms.
    Ping,
    /// The lowest ping, ms.
    MinPing,
    /// A ping in flight, ms so far.
    PingWait,
    /// The clock's offset, seconds.
    Offset,
    /// Bytes received.
    Received,
    /// Bytes sent.
    Sent,
    /// Time connected.
    Age,
    /// Since the last message sent.
    LastSend,
    /// Since the last message received.
    LastRecv,
    /// Since the last new block from it.
    LastBlock,
    /// Since the last new transaction from it.
    LastTx,
    /// The last header in common.
    Headers,
    /// The last block in common.
    Blocks,
    /// Headers presynced.
    Presynced,
    /// Blocks requested from it.
    InFlight,
    /// Whether it relays transactions.
    RelayTx,
    /// Whether addresses are relayed to it.
    RelayAddr,
    /// Addresses processed.
    AddrProcessed,
    /// Addresses dropped by rate limiting.
    AddrLimited,
    /// Whether we asked it for high-bandwidth compact blocks.
    HbTo,
    /// Whether it asked us.
    HbFrom,
    /// The lowest fee rate it accepts, sat/vB.
    FeeFilter,
    /// `v1` or `v2`.
    Transport,
    /// The v2 session's id.
    Session,
    /// Its autonomous system, with asmap.
    Asn,
    /// Its permissions.
    Permissions,
    /// Its service flags, as hexadecimal.
    ServiceBits,
    /// Its service flags, by name.
    Services,
}

/// The extended view's columns, in order: who the peer is, then its pings and traffic, timings,
/// sync, relay, and what it offers.
const EXTENDED: [Ext; 34] = [
    Ext::Kind,
    Ext::Net,
    Ext::Address,
    Ext::Client,
    Ext::Protocol,
    Ext::Ping,
    Ext::MinPing,
    Ext::PingWait,
    Ext::Received,
    Ext::Sent,
    Ext::Age,
    Ext::LastSend,
    Ext::LastRecv,
    Ext::LastBlock,
    Ext::LastTx,
    Ext::Offset,
    Ext::Headers,
    Ext::Blocks,
    Ext::Presynced,
    Ext::InFlight,
    Ext::RelayTx,
    Ext::RelayAddr,
    Ext::AddrProcessed,
    Ext::AddrLimited,
    Ext::HbTo,
    Ext::HbFrom,
    Ext::FeeFilter,
    Ext::Transport,
    Ext::Session,
    Ext::Asn,
    Ext::Permissions,
    Ext::ServiceBits,
    Ext::Services,
    Ext::Bind,
];

/// The width of the id column, kept on the left of the extended view.
const ID: usize = 5;

impl Ext {
    /// The heading, the widest the cells get, and whether they are aligned right.
    fn shape(self) -> (&'static str, usize, bool) {
        match self {
            Self::Kind => ("Type", 6, false),
            Self::Net => ("Net", 5, false),
            Self::Address => ("Address", ADDRESS_MAX, false),
            Self::Bind => ("Local address", ADDRESS_MAX, false),
            Self::Client => ("Client", 30, false),
            Self::Protocol => ("Proto", 6, true),
            Self::Ping => ("Ping", 6, true),
            Self::MinPing => ("Min", 6, true),
            Self::PingWait => ("Wait", 6, true),
            Self::Offset => ("Offset", 8, true),
            Self::Received => ("↓", 5, true),
            Self::Sent => ("↑", 5, true),
            Self::Age => ("Age", 4, true),
            Self::LastSend => ("Send", 5, true),
            Self::LastRecv => ("Recv", 5, true),
            Self::LastBlock => ("Block", 5, true),
            Self::LastTx => ("Tx", 5, true),
            Self::Headers => ("Headers", 10, true),
            Self::Blocks => ("Blocks", 10, true),
            Self::Presynced => ("Presync", 10, true),
            Self::InFlight => ("Flight", 6, true),
            Self::RelayTx => ("TxRelay", 7, false),
            Self::RelayAddr => ("AddrRelay", 9, false),
            Self::AddrProcessed => ("Addrs", 12, true),
            Self::AddrLimited => ("Limited", 12, true),
            Self::HbTo => ("HB to", 5, false),
            Self::HbFrom => ("HB from", 7, false),
            Self::FeeFilter => ("Filter", 10, true),
            Self::Transport => ("Transport", 9, false),
            Self::Session => ("Session", 16, false),
            Self::Asn => ("ASN", 10, true),
            Self::Permissions => ("Permissions", 30, false),
            Self::ServiceBits => ("Bits", 16, false),
            Self::Services => ("Services", 70, false),
        }
    }

    /// The cell's text for `peer`, safe to draw; an address is shortened to `max` columns as the
    /// compact table shortens it.
    fn text(self, ctx: &Ctx<'_>, peer: &PeerInfo, max: usize) -> String {
        let yes = |b: bool| if b { "yes" } else { "no" }.to_owned();
        let dash = || "–".to_owned();
        let height = |h: i64| u64::try_from(h).map_or_else(|_| dash(), format::count);
        let names = |items: &[String], sep: &str| {
            if items.is_empty() { dash() } else { sanitize::for_screen(&items.join(sep)).into_owned() }
        };
        match self {
            Self::Kind => peers::kind(&peer.connection_type).to_owned(),
            Self::Net => net(peer),
            Self::Address => {
                let host = peers::host(peer, ctx.app.hide_addresses);
                if host.starts_with('(') && host.chars().count() > max {
                    format!("({})", sanitize::for_screen(&peer.network))
                } else {
                    peers::fit_host(&host, max)
                }
            }
            Self::Bind => peers::bind(peer, ctx.app.hide_addresses),
            Self::Client => sanitize::for_screen(&peer.subver).into_owned(),
            Self::Protocol => peer.version.to_string(),
            Self::Ping => ping(peer),
            Self::MinPing => peer.minping.map_or_else(dash, ms),
            Self::PingWait => peer.pingwait.map_or_else(dash, ms),
            Self::Offset => format!("{}s", peer.timeoffset),
            Self::Received => short_bytes(peer.bytesrecv),
            Self::Sent => short_bytes(peer.bytessent),
            Self::Age => span(ctx.now.saturating_sub(peer.conntime)),
            Self::LastSend => ago(peer.lastsend, ctx.now),
            Self::LastRecv => ago(peer.lastrecv, ctx.now),
            Self::LastBlock => ago(peer.last_block, ctx.now),
            Self::LastTx => ago(peer.last_transaction, ctx.now),
            Self::Headers => height(peer.synced_headers),
            Self::Blocks => height(peer.synced_blocks),
            Self::Presynced => height(peer.presynced_headers),
            Self::InFlight => peer.inflight.len().to_string(),
            Self::RelayTx => yes(peer.relaytxes),
            Self::RelayAddr => yes(peer.addr_relay_enabled),
            Self::AddrProcessed => format::count(peer.addr_processed),
            Self::AddrLimited => format::count(peer.addr_rate_limited),
            Self::HbTo => yes(peer.bip152_hb_to),
            Self::HbFrom => yes(peer.bip152_hb_from),
            Self::FeeFilter => format!("{:.2}", peer.minfeefilter * 1e5),
            Self::Transport => sanitize::for_screen(&peer.transport_protocol_type).into_owned(),
            // Under --hide-addresses, what identifies a connection or its network goes too.
            Self::Session | Self::Asn if ctx.app.hide_addresses => peers::HIDDEN.to_owned(),
            Self::Session if peer.session_id.is_empty() => dash(),
            Self::Session => sanitize::for_screen(&peer.session_id).into_owned(),
            Self::Asn => peer.mapped_as.map_or_else(dash, |asn| asn.to_string()),
            Self::Permissions => names(&peer.permissions, ","),
            Self::ServiceBits => sanitize::for_screen(&peer.services).into_owned(),
            Self::Services => names(&peer.servicesnames, " "),
        }
    }

    /// The column's width for `peers`, the gap before it included: as wide as its widest cell or
    /// its heading, up to its most.
    fn width(self, ctx: &Ctx<'_>, peers: &[&PeerInfo]) -> usize {
        let (name, max, _) = self.shape();
        let widest = peers.iter().map(|p| self.text(ctx, p, max).chars().count()).max().unwrap_or(0);
        1 + widest.max(name.chars().count()).min(max)
    }

    /// The cell for `peer`, `width` wide with its gap.
    fn cell(self, ctx: &Ctx<'_>, peer: &PeerInfo, width: usize) -> Span<'static> {
        let inner = width.saturating_sub(1);
        let text = self.text(ctx, peer, inner);
        let style = match self {
            Self::Net => fg(network_color(ctx, &peer.network)),
            Self::Address if text.starts_with('(') => ctx.styles.label,
            _ if text == "–" => ctx.styles.faint,
            _ => Style::default(),
        };
        let cut = fit(&text, inner);
        if self.shape().2 {
            Span::styled(format!("{:>width$}", cut.trim_end()), style)
        } else {
            Span::styled(format!(" {cut}"), style)
        }
    }
}

/// The first column the extended view can scroll to with columns `widths` wide in `room`: the first
/// from which every column after it fits.
fn scroll_limit(widths: &[usize], room: usize) -> usize {
    (0..widths.len())
        .find(|&first| widths.iter().skip(first).sum::<usize>() <= room)
        .unwrap_or(widths.len().saturating_sub(1))
}

/// The indices of the columns from `first` that fit whole in `room`, with their widths; the first
/// is cut to fit when it is the only one and doesn't.
fn extended_columns(widths: &[usize], first: usize, room: usize) -> Vec<(usize, usize)> {
    let mut shown = Vec::new();
    let mut used = 0;
    for (i, &width) in widths.iter().enumerate().skip(first) {
        if used + width > room {
            if shown.is_empty() && room > 1 {
                shown.push((i, room));
            }
            break;
        }
        shown.push((i, width));
        used += width;
    }
    shown
}

/// The extended table: the id, then the columns from the scrolled one that fit.
fn extended(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>, sorted: &[&PeerInfo], selected: Option<usize>) {
    let inner = widgets::panel("", ctx.theme.accent.network, &ctx.styles, ctx.symbols).inner(area);
    let room = usize::from(inner.width).saturating_sub(1 + ID);
    let widths: Vec<usize> = EXTENDED.iter().map(|c| c.width(ctx, sorted)).collect();
    let limit = scroll_limit(&widths, room);
    ctx.app.view.peers_scroll.set(limit);
    let first = ctx.app.peers.column.min(limit);
    let shown: Vec<(Ext, usize)> = extended_columns(&widths, first, room)
        .into_iter()
        .filter_map(|(i, w)| EXTENDED.get(i).map(|&c| (c, w)))
        .collect();
    let last = first + shown.len();
    let position = if area.width >= 80 {
        format!("columns {}–{last} of {}", first + 1, EXTENDED.len())
    } else {
        format!("{}–{last}/{}", first + 1, EXTENDED.len())
    };
    let sort = format!("sort: {}", ctx.app.peers.sort.name());
    let hints: Vec<(&str, &str)> = if area.width >= 80 {
        vec![("s", sort.as_str()), ("← →", position.as_str())]
    } else {
        vec![("← →", position.as_str())]
    };
    let block = widgets::panel_with_hints("Every field", ctx.theme.accent.network, &hints, &ctx.styles, ctx.symbols);
    if sorted.is_empty() {
        put(frame, area, block, waiting(ctx));
        return;
    }
    let mut heads = vec![("ID", ID, true)];
    heads.extend(shown.iter().map(|&(c, w)| (c.shape().0, w, c.shape().2)));
    let lines = rows_in_view(ctx, &heads, sorted, selected, usize::from(inner.height), |peer| {
        let mut spans = cell(ctx, Col::Id, peer, ID);
        spans.extend(shown.iter().map(|&(c, w)| c.cell(ctx, peer, w)));
        spans
    });
    frame.render_widget(block, area);
    frame.render_widget(Paragraph::new(lines), inner);
}

// --- Detail -----------------------------------------------------------------------------------------

/// The detail of `peer`: full screen with `Esc` to go back, or beside the table.
fn detail(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>, peer: Option<&PeerInfo>, full: bool) {
    let (title, hint): (&str, &[(&str, &str)]) =
        if full { ("Peer detail", &[("Esc", "back")]) } else { ("Selected peer", &[]) };
    let block = widgets::panel_with_hints(title, ctx.theme.accent.network, hint, &ctx.styles, ctx.symbols);
    let inner = block.inner(area);
    let Some(peer) = peer else {
        put(frame, area, block, waiting(ctx));
        return;
    };
    let width = usize::from(inner.width);
    let mut lines = facts(ctx, peer, width);
    let rows = usize::from(inner.height);
    let left = rows.saturating_sub(lines.len() + 1);
    if left >= 2 {
        lines.push(Line::raw(""));
        lines.extend(traffic(ctx, peer, width, left));
    }
    frame.render_widget(block, area);
    frame.render_widget(Paragraph::new(lines), inner);
}

/// The peer's facts, label by label, wrapped to `width`.
fn facts(ctx: &Ctx<'_>, peer: &PeerInfo, width: usize) -> Vec<Line<'static>> {
    let sep = dot(ctx);
    let yes = |b: bool| v(if b { "yes" } else { "no" });
    let mut head = vec![
        vec![Span::styled(format!("Peer {}", peer.id), ctx.styles.strong)],
        vec![v(peers::kind_long(&peer.connection_type))],
        vec![Span::styled(network_name(&peer.network), fg(network_color(ctx, &peer.network)))],
    ];
    // An inbound peer through the local proxy has only the proxy's address, which says nothing.
    let address = peers::address(peer, ctx.app.hide_addresses);
    if !address.starts_with("(inbound")
        && let Some(network) = head.last_mut()
    {
        network.extend([v(" "), v(address)]);
    }
    if peer.transport_protocol_type == "v2" {
        head.push(vec![v("v2"), l(ctx, " (BIP324)")]);
    }
    // The heading has no label: its lines start at the left edge.
    let mut lines: Vec<Line<'static>> = wrapped(ctx, "", head, &sep, width + LABEL)
        .into_iter()
        .map(|line| Line::from(line.spans.into_iter().skip(1).collect::<Vec<_>>()))
        .collect();
    let connected = format::duration(ctx.now.saturating_sub(peer.conntime) as f64);
    let mut add = |label: &str, pieces: Vec<Vec<Span<'static>>>| lines.extend(wrapped(ctx, label, pieces, &sep, width));
    add(
        "Client",
        vec![
            vec![v(peers::client(&peer.subver))],
            vec![l(ctx, "protocol "), v(peer.version.to_string())],
            vec![l(ctx, "connected "), v(connected)],
        ],
    );
    let mut ping_pieces = vec![match (peer.pingtime, peer.minping) {
        (Some(p), Some(m)) => vec![v(format!("{} ms", ms(p))), l(ctx, format!(" (min {} ms)", ms(m)))],
        (Some(p), None) => vec![v(format!("{} ms", ms(p)))],
        _ => vec![none(ctx)],
    }];
    if let Some(wait) = peer.pingwait {
        ping_pieces.push(vec![l(ctx, "waiting "), v(format!("{} ms", ms(wait)))]);
    }
    ping_pieces.push(vec![l(ctx, "offset "), v(format!("{} s", peer.timeoffset))]);
    add("Ping", ping_pieces);
    let height = |h: i64| u64::try_from(h).map_or_else(|_| "–".to_owned(), format::count);
    add(
        "Synced",
        vec![
            vec![l(ctx, "headers "), v(height(peer.synced_headers))],
            vec![l(ctx, "blocks "), v(height(peer.synced_blocks))],
            vec![l(ctx, "in flight "), v(peer.inflight.len().to_string())],
        ],
    );
    add(
        "Last",
        vec![
            vec![l(ctx, "send "), v(ago(peer.lastsend, ctx.now))],
            vec![l(ctx, "recv "), v(ago(peer.lastrecv, ctx.now))],
            vec![l(ctx, "block "), v(ago(peer.last_block, ctx.now))],
            vec![l(ctx, "tx "), v(ago(peer.last_transaction, ctx.now))],
        ],
    );
    add(
        "Relay",
        vec![
            vec![l(ctx, "tx "), yes(peer.relaytxes)],
            vec![l(ctx, "addresses "), yes(peer.addr_relay_enabled)],
            vec![l(ctx, "fee filter "), v(format!("{:.2}", peer.minfeefilter * 1e5)), l(ctx, " sat/vB")],
        ],
    );
    add(
        "BIP152",
        vec![vec![l(ctx, "hb to "), yes(peer.bip152_hb_to)], vec![l(ctx, "from "), yes(peer.bip152_hb_from)]],
    );
    add(
        "Addr",
        vec![
            vec![v(format::count(peer.addr_processed)), l(ctx, " processed")],
            vec![v(format::count(peer.addr_rate_limited)), l(ctx, " limited")],
        ],
    );
    let names = |items: &[String]| -> Vec<Vec<Span<'static>>> {
        items.iter().map(|s| vec![v(sanitize::for_screen(s).into_owned())]).collect()
    };
    let space = v(" ");
    let services = if peer.servicesnames.is_empty() { vec![vec![none(ctx)]] } else { names(&peer.servicesnames) };
    lines.extend(wrapped(ctx, "Services", services, &space, width));
    let mut perms = if peer.permissions.is_empty() { vec![vec![l(ctx, "none")]] } else { names(&peer.permissions) };
    if let Some(asn) = peer.mapped_as.filter(|_| !ctx.app.hide_addresses) {
        perms.push(vec![l(ctx, "· ASN "), v(asn.to_string())]);
    }
    lines.extend(wrapped(ctx, "Perms", perms, &space, width));
    lines
}

/// The traffic in `rows` rows: the totals, a mirrored graph of the history, and the bytes per
/// message type received, when there is room.
fn traffic(ctx: &Ctx<'_>, peer: &PeerInfo, width: usize, rows: usize) -> Vec<Line<'static>> {
    let mut lines = vec![Line::from(vec![
        l(ctx, format!("{:<LABEL$}", "Traffic")),
        Span::styled("↓ ", fg(ctx.theme.download)),
        v(format::bytes(peer.bytesrecv as f64, 1)),
        v("  "),
        Span::styled("↑ ", fg(ctx.theme.upload)),
        v(format::bytes(peer.bytessent as f64, 1)),
    ])];
    let mut messages: Vec<(&String, &u64)> = peer.bytesrecv_per_msg.iter().filter(|&(_, &n)| n > 0).collect();
    messages.sort_by_key(|&(_, &n)| std::cmp::Reverse(n));
    messages.truncate(MESSAGES);
    let left = rows.saturating_sub(1);
    let message_rows = if messages.is_empty() { 0 } else { messages.len() + 2 };
    let (graph_rows, show_messages) =
        if left >= message_rows + 4 { (left - message_rows, message_rows > 0) } else { (left, false) };
    if let Some(history) = ctx.app.histories.traffic(peer.id) {
        let down = points(ctx, history.received(), 2, width * 2);
        let up = points(ctx, history.sent(), 2, width * 2);
        let top = peak(&down).max(peak(&up));
        let up_rows = graph_rows / 2;
        lines.extend(widgets::graph(
            &PEER_TRAFFIC.fractions(&down, top, graph_rows - up_rows),
            width,
            graph_rows - up_rows,
            &ctx.theme.download_graph,
            Direction::Up,
            ctx.symbols,
        ));
        lines.extend(widgets::graph(
            &PEER_TRAFFIC.fractions(&up, top, up_rows),
            width,
            up_rows,
            &ctx.theme.upload_graph,
            Direction::Down,
            ctx.symbols,
        ));
    }
    if show_messages {
        lines.push(Line::raw(""));
        lines.push(Line::from(l(ctx, "Bytes per message, received")));
        let total: u64 = peer.bytesrecv_per_msg.values().fold(0, |a, &b| a.saturating_add(b));
        let bar = width.saturating_sub(LABEL + 10);
        for (name, &bytes) in messages {
            let fraction = if total == 0 { 0.0 } else { bytes as f64 / total as f64 };
            lines.push(Line::from(vec![
                l(ctx, format!("{} ", fit(&sanitize::for_screen(name), LABEL - 1))),
                widgets::bar(fraction, bar, ctx.theme.download, ctx.symbols),
                v(format!(" {}", format::bytes(bytes as f64, 1))),
            ]));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The columns that fit in `width`.
    fn names(width: usize) -> Vec<Col> {
        fitting(width, ADDRESS_MAX).0
    }

    /// Columns go in the removal order; the essentials always stay, and everything fits.
    #[test]
    fn removal_order() {
        let wide = names(101);
        assert!(wide.contains(&Col::Traffic) && wide.contains(&Col::Client), "{wide:?}");
        let narrow = names(76);
        assert!(!narrow.contains(&Col::Traffic) && narrow.contains(&Col::Version), "{narrow:?}");
        assert!(narrow.contains(&Col::Sent) && narrow.contains(&Col::Received), "{narrow:?}");
        let compact = names(36);
        assert_eq!(compact, [Col::Id, Col::Net, Col::Address, Col::Ping, Col::Age]);
        for width in [36, 55, 76, 96, 101, 116, 156, 236] {
            let (columns, address) = fitting(width, ADDRESS_MAX);
            let used: usize = columns.iter().map(|&c| if c == Col::Address { address + 1 } else { c.shape().1 }).sum();
            assert!(used < width, "{width}: {used}");
        }
    }

    /// Byte counts and spans, written short.
    #[test]
    fn numbers() {
        assert_eq!(short_bytes(880), "880");
        assert_eq!(short_bytes(12 * 1024), "12K");
        assert_eq!(short_bytes(6_400_000), "6.1M");
        assert_eq!(short_bytes(1_500_000_000), "1.4G");
        assert_eq!(short_bytes(u64::MAX), "16E");
        assert_eq!([span(5), span(600), span(72_000), span(3 * 86_400)], ["5s", "10m", "20h", "3d"]);
        assert_eq!(ago(0, 100), "never");
        assert_eq!(ms(0.0384), "38");
    }

    /// Every cell of the selected row, from the selection marker through the last drawn column,
    /// keeps the selection background in both the compact and extended tables, and every cell after
    /// the marker the selection's text colour, so no cell's own style punches through the highlight
    /// or vanishes on it.
    #[test]
    fn selected_row_is_highlighted_in_every_cell() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::style::Color;
        use ratatui::widgets::Block;

        use crate::collector::Overview;
        use crate::rpc::Rpc;
        use crate::ui::term::Depth;
        use crate::ui::term::palette::Palette;
        use crate::ui::theme::{Source, bundled};

        let now = 7200 + 60;
        let peer_infos = crate::rpc::sim::SimulatedNode::at(now).request(&crate::rpc::types::GetPeerInfo).unwrap().0;
        let mut overview = Overview::default();
        std::sync::Arc::make_mut(&mut overview.peer_list).update(peer_infos, 0.0, now);
        let mut app = App { screen: Screen::Peers, overview: Some(Box::new(overview)), now, ..App::default() };

        // Pick a peer with a plain address (not a parenthesised label) so the address cell uses the
        // plain text style in the compact table as well as the extended table.
        let chosen = {
            let sorted = app.sorted_peers();
            sorted.iter().find(|p| !peers::host(p, false).starts_with('(')).unwrap().id
        };
        app.peers.selected = Some(chosen);

        let mocha = bundled::find("catppuccin-mocha").unwrap();
        let source = Source::Scheme { name: mocha.name.to_owned(), scheme: mocha.scheme };
        let theme = Theme::new(&source, Depth::Truecolor, &Palette::default());
        assert_ne!(theme.background, theme.selection);
        let selection_bg = Color::from(theme.selection);
        let selection_fg = Color::from(theme.selection_text);
        let marker_fg = theme.styles().key.fg.unwrap();

        for extended in [false, true] {
            app.peers.extended = extended;
            app.view.widths.borrow_mut().clear();

            let area = Rect::new(0, 0, 120, 30);
            let mut terminal = Terminal::new(TestBackend::new(area.width, area.height)).unwrap();
            terminal
                .draw(|frame| {
                    frame.render_widget(Block::new().style(theme.styles().base), frame.area());
                    draw(frame, frame.area(), &app, &theme, Symbols::Braille, now);
                })
                .unwrap();

            let buffer = terminal.backend().buffer();
            let (marker_x, row_y) = (0..area.height)
                .find_map(|y| (0..area.width).find(|&x| buffer[(x, y)].symbol() == "▶").map(|x| (x, y)))
                .unwrap();
            assert_eq!(buffer[(marker_x, row_y)].fg, marker_fg, "the marker keeps the key colour");

            let ctx = Ctx { app: &app, theme: &theme, styles: theme.styles(), symbols: Symbols::Braille, now };
            let sorted = app.sorted_peers();
            let inner_width = usize::from(area.width.saturating_sub(FRAME));
            let row_width: usize = if extended {
                let room = inner_width.saturating_sub(1 + ID);
                let widths: Vec<usize> = EXTENDED.iter().map(|c| c.width(&ctx, &sorted)).collect();
                let shown = extended_columns(&widths, app.peers.column, room);
                assert!(shown.iter().any(|&(i, _)| EXTENDED[i] == Ext::Address));
                1 + ID + shown.iter().map(|&(_, w)| w).sum::<usize>()
            } else {
                let longest = usize::from(longest_address(&ctx, &sorted));
                let (columns, address) = fitting(inner_width, longest);
                assert!(columns.contains(&Col::Address));
                1 + columns.iter().map(|&c| if c == Col::Address { address + 1 } else { c.shape().1 }).sum::<usize>()
            };

            let mode = if extended { "extended" } else { "compact" };
            for offset in 0..row_width {
                let x = marker_x + u16::try_from(offset).unwrap();
                let cell = &buffer[(x, row_y)];
                assert_eq!(cell.bg, selection_bg, "{mode} table cell at col {offset} ({:?})", cell.symbol());
                if offset > 0 {
                    assert_eq!(cell.fg, selection_fg, "{mode} table cell at col {offset} ({:?})", cell.symbol());
                }
            }
        }
    }
}
