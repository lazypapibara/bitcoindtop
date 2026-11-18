//! The overview: "is everything OK?" at a glance, in three rows:
//!
//! - **top**: System, Bitcoin Core and Network;
//! - **middle**: the mempool beside the node's networks, or the initial block download's progress
//!   while it lasts (7a);
//! - **bottom**: the traffic's history beside the recent events, taking the rows left.
//!
//! The panels of a row share its columns by what they hold, each in its full form where its
//! columns and rows allow it, and rows are as tall as their panels need. Windows narrower
//! than 80 columns, or too short for the three rows, show the panels that fit in order of
//! importance (Bitcoin Core, System, Network, Networks, the next block, the mempool), side by side
//! where they fit; the rest stay on their screens. An error of the last quarter of an hour
//! shows as a banner above the panels at every size.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::app::App;
use super::common::{
    Ctx, FRAME, block_rate, dot, estimate_lines, fee_legend, fg, gib, kv, l, network_color, network_name, none, points,
    put, ranged, rows, scaled, share, si, steady_natural, stretch, v, whole,
};
use super::layout::{self, Need, Width};
use super::term::color::TermColor;
use super::theme::Theme;
use super::widgets::{self, Direction, Symbols};
use crate::model::fees::FEE_BANDS;
use crate::model::history::{History, peak};
use crate::{format, sanitize, time};

/// The fewest rows above which the banner shows.
const BANNER_LEAST: u16 = 8;
/// The rows of the mempool's text in its shorter form, the minimum fee included, without its
/// graph: where it is measured.
const MEMPOOL_TEXT: usize = 6;
/// The fewest rows of the bottom row, the traffic's graph and the recent events.
const BOTTOM_LEAST: u16 = 6;
/// The narrowest the traffic's graph and the recent events get beside each other.
const BOTTOM_COLUMN: u16 = 30;
/// The fewest and the most rows of the initial block download's panel: two lines, or all of them.
const DOWNLOAD: (u16, u16) = (4, 13);
/// The most panels a row of the smaller layout holds.
const ROW_PANELS: usize = 3;

/// Draws the overview into `area`.
pub fn draw(frame: &mut Frame<'_>, area: Rect, app: &App, theme: &Theme, symbols: Symbols, now: u64) {
    let ctx = Ctx { app, theme, styles: theme.styles(), symbols, now };
    let syncing = app.overview.as_ref().and_then(|o| o.chain.as_ref()).is_some_and(|c| c.initialblockdownload);
    // An error of the last quarter of an hour, in a line above the panels.
    let area = match super::events::banner(&ctx, usize::from(area.width)) {
        Some(banner) if area.height > BANNER_LEAST => {
            let parts = rows(area, &[1, area.height - 1]);
            let (Some(&top), Some(&rest)) = (parts.first(), parts.get(1)) else { return };
            frame.render_widget(Paragraph::new(banner), top);
            rest
        }
        _ => area,
    };
    if !three_rows(frame, area, &ctx, syncing) {
        smaller(frame, area, &ctx, syncing);
    }
}

// --- Layouts ----------------------------------------------------------------------------------------

/// The three rows, from 80 columns when they fit: whether they did.
fn three_rows(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>, syncing: bool) -> bool {
    if layout::classes(area.width, area.height).0 == Width::Compact {
        return false;
    }
    let top = place(ctx, &[Panel::System, Panel::Core, Panel::Network], area.width, syncing);
    let top_height = height(ctx, &top, syncing);
    let middle = if syncing { Vec::new() } else { place(ctx, &[Panel::Mempool, Panel::Networks], area.width, syncing) };
    let middle_need = if syncing {
        Need::new(DOWNLOAD.0, DOWNLOAD.1)
    } else {
        let h = height(ctx, &middle, syncing);
        Need::new(h, h)
    };
    let needs = [Need::new(top_height, top_height), middle_need, Need::new(BOTTOM_LEAST, BOTTOM_LEAST).growing()];
    if area.height < needs.iter().map(|need| need.least).sum() {
        return false;
    }
    let heights = layout::share(area.height, &needs);
    let [top_area, middle_area, bottom_area] = rows(area, &heights)[..] else { return true };
    draw_row(frame, top_area, ctx, &top, syncing);
    if syncing {
        download(frame, middle_area, ctx);
    } else {
        draw_row(frame, middle_area, ctx, &middle, syncing);
    }
    let column = Need::new(BOTTOM_COLUMN, BOTTOM_COLUMN).growing();
    let widths = layout::share(bottom_area.width, &[column, column.at(1)]);
    if let [traffic_area, events_area] = split(bottom_area, &widths)[..] {
        traffic_history(frame, traffic_area, ctx);
        super::events::recent(frame, events_area, ctx);
    }
    true
}

/// Narrower or shorter windows (1e, 1f): the panels in order of importance, as many side by
/// side as their short forms fit, and as many rows as fit, the rest left to their screens; while
/// the chain downloads, its progress below them in the rows left.
fn smaller(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>, syncing: bool) {
    let order: &[Panel] = if syncing {
        &[Panel::Core, Panel::System, Panel::Network, Panel::Networks]
    } else {
        &[Panel::Core, Panel::System, Panel::Network, Panel::Networks, Panel::Next, Panel::Mempool]
    };
    // Rows of panels in order, each as many as fit side by side.
    let mut grouped: Vec<Vec<Panel>> = Vec::new();
    let mut used = 0_u16;
    for &panel in order {
        let short = natural(
            ctx,
            &format!("{panel:?} short"),
            |inner| lines(ctx, panel, inner, false, MEMPOOL_TEXT, syncing),
            area.width,
        );
        match grouped.last_mut() {
            Some(row) if row.len() < ROW_PANELS && used.saturating_add(short) <= area.width => {
                row.push(panel);
                used = used.saturating_add(short);
            }
            _ => {
                grouped.push(vec![panel]);
                used = short;
            }
        }
    }
    // The rows that fit, in order; a row that doesn't is left out and the next tried.
    let mut left = area.height;
    let mut chosen: Vec<(Vec<Placed>, u16)> = Vec::new();
    for row in &grouped {
        let placed = place(ctx, row, area.width, syncing);
        let h = height(ctx, &placed, syncing);
        if h <= left {
            left -= h;
            chosen.push((placed, h));
        }
    }
    let download_rows = if syncing && left >= DOWNLOAD.0 { left } else { 0 };
    let mut needs: Vec<Need> = chosen
        .iter()
        .map(|(placed, h)| {
            let need = Need::new(*h, *h);
            if placed.iter().any(|p| p.panel == Panel::Mempool) { need.growing() } else { need }
        })
        .collect();
    if download_rows > 0 {
        needs.push(Need::new(download_rows, download_rows));
    }
    let heights = layout::share(area.height, &needs);
    let cells = rows(area, &heights);
    for ((placed, _), cell) in chosen.iter().zip(&cells) {
        draw_row(frame, *cell, ctx, placed, syncing);
    }
    if download_rows > 0
        && let Some(&cell) = cells.last()
    {
        download(frame, cell, ctx);
    }
}

// --- Space by content ------------------------------------------------------------------------------

/// A panel of the overview, drawn from its lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Panel {
    /// The host.
    System,
    /// The chain, peers and mempool as the node sees them.
    Core,
    /// The traffic, outbound types, v2 and the peers' networks.
    Network,
    /// Each network's reachability and peers, and the proxies, as on the Node screen.
    Networks,
    /// The mempool.
    Mempool,
    /// The last and next block, in the smallest windows.
    Next,
}

impl Panel {
    /// Which goes first for columns: the order of importance for small windows.
    fn priority(self) -> u8 {
        match self {
            Self::Core => 0,
            Self::System => 1,
            Self::Network => 2,
            Self::Networks => 3,
            Self::Next => 4,
            Self::Mempool => 5,
        }
    }

    /// Its title and accent.
    fn title(self, ctx: &Ctx<'_>) -> (&'static str, TermColor) {
        let accent = &ctx.theme.accent;
        match self {
            Self::System => ("System", accent.host),
            Self::Core => ("Bitcoin Core", accent.chain),
            Self::Network => ("Network", accent.network),
            Self::Networks => ("Networks", accent.network),
            Self::Mempool => ("Mempool", accent.mempool),
            Self::Next => ("Next block", accent.mempool),
        }
    }
}

/// A panel placed in its row.
#[derive(Clone, Copy, Debug)]
struct Placed {
    /// Which.
    panel: Panel,
    /// Its columns.
    width: u16,
    /// Whether it is drawn in its full form, whose content it has the columns for.
    full: bool,
}

/// `panel`'s lines in `inner` columns and `rows` rows, in its full form or its short one.
fn lines(ctx: &Ctx<'_>, panel: Panel, inner: usize, full: bool, rows: usize, syncing: bool) -> Vec<Line<'static>> {
    match panel {
        Panel::System => system(ctx, inner, full),
        Panel::Core => core(ctx, full, syncing),
        Panel::Network => network(ctx, full),
        Panel::Networks => super::node::networks_lines(ctx, inner),
        Panel::Mempool => mempool_lines(ctx, inner, rows, full),
        Panel::Next => next_lines(ctx),
    }
}

/// The columns, borders included, at which `build`'s lines show all they hold, in a row `most`
/// columns wide, or the most the panel `key` has needed since the window changed size.
fn natural(ctx: &Ctx<'_>, key: &str, build: impl Fn(usize) -> Vec<Line<'static>>, most: u16) -> u16 {
    steady_natural(ctx, key, FRAME, most, build)
}

/// The panels `panels` side by side in `width` columns: each gets its short form's columns
/// when they all fit, or an equal share at least when they don't; the spare columns bring each to
/// its full form, in the order of [`Panel::priority`], and what is left is shared.
fn place(ctx: &Ctx<'_>, panels: &[Panel], width: u16, syncing: bool) -> Vec<Placed> {
    let count = u16::try_from(panels.len()).unwrap_or(u16::MAX).max(1);
    let measured: Vec<(u16, u16)> = panels
        .iter()
        .map(|&panel| {
            let form = |full: bool| move |inner: usize| lines(ctx, panel, inner, full, MEMPOOL_TEXT, syncing);
            let short = natural(ctx, &format!("{panel:?} short"), form(false), width);
            let full = natural(ctx, &format!("{panel:?} full"), form(true), width).max(short);
            (short, full)
        })
        .collect();
    // Every short form first, when they all fit; the full forms only from what is left.
    let shorts_fit = measured.iter().map(|&(short, _)| short).sum::<u16>() <= width;
    let needs: Vec<Need> = measured
        .iter()
        .zip(panels)
        .map(|(&(short, full), panel)| {
            let least = if shorts_fit { short } else { short.min(width / count) };
            Need::new(least, full).at(panel.priority())
        })
        .collect();
    layout::share(width, &needs)
        .into_iter()
        .zip(panels.iter().zip(measured))
        .map(|(width, (&panel, (_, full)))| Placed { panel, width, full: width >= full })
        .collect()
}

/// The rows the panels `row` need, borders included: the most lines any has, without the mempool's
/// graph.
fn height(ctx: &Ctx<'_>, row: &[Placed], syncing: bool) -> u16 {
    let most = row
        .iter()
        .map(|p| lines(ctx, p.panel, usize::from(p.width.saturating_sub(FRAME)), p.full, MEMPOOL_TEXT, syncing).len())
        .max()
        .unwrap_or(0);
    u16::try_from(most).unwrap_or(u16::MAX).saturating_add(2)
}

/// Draws the panels `row` side by side in `area`, each in its full form where its lines fit.
fn draw_row(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>, row: &[Placed], syncing: bool) {
    let widths: Vec<u16> = row.iter().map(|p| p.width).collect();
    for (rect, placed) in split(area, &widths).into_iter().zip(row) {
        let (title, accent) = placed.panel.title(ctx);
        let block = widgets::panel(title, accent, &ctx.styles, ctx.symbols);
        let inner = block.inner(rect);
        let (width, rows) = (usize::from(inner.width), usize::from(inner.height));
        // The full form only when its lines fit the rows too.
        let full = placed.full && lines(ctx, placed.panel, width, true, MEMPOOL_TEXT, syncing).len() <= rows;
        put(frame, rect, block, lines(ctx, placed.panel, width, full, rows, syncing));
    }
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

// --- Panels -----------------------------------------------------------------------------------------

/// The host in `inner` columns; rows without a value are left out.
fn system(ctx: &Ctx<'_>, inner: usize, wide: bool) -> Vec<Line<'static>> {
    let Some(sample) = &ctx.app.system else {
        return vec![Line::styled("Host readings need Linux", ctx.styles.faint)];
    };
    let label = if wide { 6 } else { 5 };
    let meter =
        |fraction: f64, width: usize| widgets::meter(fraction, width, &ctx.theme.usage, ctx.theme.faint, ctx.symbols);
    let mut lines = Vec::new();
    if let Some((total, _)) = &sample.cpu {
        let text = format!("{:.0}%", total * 100.0);
        let mut spans = vec![v(format!("{text:<4} "))];
        let room = inner.saturating_sub(label + 6);
        spans.extend(widgets::trail(&points(ctx, &ctx.app.cpu, 1, room * 2), room, &ctx.theme.usage, ctx.symbols));
        lines.push(kv(ctx, "CPU", label, spans));
    }
    match sample.frequency {
        Some((now, max)) if wide => lines.push(kv(
            ctx,
            "Freq",
            label,
            vec![
                v(format!("{:.1}", now as f64 / 1000.0)),
                l(ctx, " of "),
                v(format!("{:.1}", max as f64 / 1000.0)),
                l(ctx, " GHz"),
                dot(ctx),
                v(sample.cores.to_string()),
                l(ctx, " cores"),
            ],
        )),
        Some((now, _)) => lines.push(kv(
            ctx,
            "Freq",
            label,
            vec![
                v(format!("{:.1}", now as f64 / 1000.0)),
                l(ctx, " GHz"),
                dot(ctx),
                v(sample.cores.to_string()),
                l(ctx, " cores"),
            ],
        )),
        None => {}
    }
    if let Some(m) = &sample.memory {
        let used = m.total.saturating_sub(m.available);
        let swap_used = m.swap_total.saturating_sub(m.swap_free);
        let rows = [("RAM", used, m.total), ("Swap", swap_used, m.swap_total)];
        for (name, part, whole) in rows {
            if name == "Swap" && whole == 0 {
                continue;
            }
            let numbers = if wide {
                format!(" {} / {} GB", gib(part), gib(whole))
            } else {
                format!(" {}/{}G", gib(part), gib(whole))
            };
            let width = inner.saturating_sub(label + numbers.chars().count()).min(if wide { 16 } else { 7 });
            let mut spans = meter(share(part, whole), width);
            spans.push(v(numbers));
            lines.push(kv(ctx, name, label, spans));
        }
    }
    if wide {
        if let Some([one, five, fifteen]) = sample.load {
            lines.push(kv(ctx, "Load", label, vec![v(format!("{one:.2} {five:.2} {fifteen:.2}"))]));
        }
        if let Some(t) = sample.temperature {
            lines.push(kv(ctx, "Temp", label, vec![v(format!("{t:.0}°C"))]));
        }
    } else {
        let mut spans = Vec::new();
        if let Some([one, _, _]) = sample.load {
            spans.push(v(format!("{one:.2}  ")));
        }
        if let Some(t) = sample.temperature {
            spans.push(l(ctx, "Temp "));
            spans.push(v(format!("{t:.0}°C")));
        }
        if !spans.is_empty() {
            lines.push(kv(ctx, if sample.load.is_some() { "Load" } else { "" }, label, spans));
        }
    }
    if let Some((free, total)) = sample.disk {
        let mut spans = Vec::new();
        if wide {
            spans.extend(meter(share(total.saturating_sub(free), total), 16));
            spans.push(v(" "));
        }
        spans.push(v(format::bytes(free as f64, 0)));
        spans.push(l(ctx, " free"));
        lines.push(kv(ctx, "Disk", label, spans));
    }
    lines
}

/// Bitcoin Core: chain, sync, peers, mempool, difficulty.
fn core(ctx: &Ctx<'_>, wide: bool, syncing: bool) -> Vec<Line<'static>> {
    let label = if wide { 9 } else { 8 };
    let overview = ctx.app.overview.as_deref();
    let Some(chain) = overview.and_then(|o| o.chain.as_ref()) else {
        let waiting = if overview.is_some_and(|o| o.failing) { "Node unreachable" } else { "Waiting for the node…" };
        return vec![Line::styled(waiting, ctx.styles.faint)];
    };
    let mut lines = Vec::new();
    if wide {
        let version = ctx.app.status.version.clone().unwrap_or_default();
        lines.push(kv(
            ctx,
            "Chain",
            label,
            vec![v(sanitize::for_screen(&chain.chain).into_owned()), dot(ctx), v(version)],
        ));
    }
    lines.push(kv(ctx, "Height", label, vec![Span::styled(format::count(chain.blocks), ctx.styles.strong)]));
    let mut headers = vec![v(format::count(chain.headers))];
    if chain.headers == chain.blocks && !syncing {
        headers.push(Span::styled(" ✓", ctx.styles.good));
        if wide {
            headers.push(l(ctx, " in sync"));
        }
    }
    lines.push(kv(ctx, "Headers", label, headers));
    lines.push(kv(ctx, "Verify", label, vec![v(format!("{:.2}%", chain.verificationprogress * 100.0))]));
    if let Some(n) = overview.and_then(|o| o.network.as_ref()) {
        lines.push(kv(
            ctx,
            "Peers",
            label,
            vec![
                v(n.connections_out.to_string()),
                l(ctx, " out"),
                dot(ctx),
                v(n.connections_in.to_string()),
                l(ctx, " in"),
            ],
        ));
    }
    match overview.and_then(|o| o.mempool.as_ref()) {
        _ if syncing => lines.push(kv(ctx, "Mempool", label, vec![none(ctx), l(ctx, " (syncing)")])),
        Some(m) => {
            let mut spans = vec![v(format::count(m.size)), l(ctx, " tx")];
            if wide {
                spans.extend([dot(ctx), v(format!("{:.1}", m.bytes as f64 / 1e6)), l(ctx, " MvB")]);
            }
            lines.push(kv(ctx, "Mempool", label, spans));
        }
        None => {}
    }
    lines.push(kv(ctx, "Diff", label, vec![v(si(chain.difficulty))]));
    lines
}

/// The download and upload rates as one line.
fn rates_line(ctx: &Ctx<'_>, gap: &str) -> Vec<Span<'static>> {
    let traffic = ctx.app.overview.as_ref().and_then(|o| o.traffic).and_then(|t| t.rates);
    let (down, up) = traffic.map_or(("–".to_owned(), "–".to_owned()), |(d, u)| (format::rate(d), format::rate(u)));
    vec![
        Span::styled("↓ ", fg(ctx.theme.download)),
        v(format!("{down}{gap}")),
        Span::styled("↑ ", fg(ctx.theme.upload)),
        v(up),
    ]
}

/// Network: rates, totals, outbound types, v2, networks, top client; tighter in its short form.
fn network(ctx: &Ctx<'_>, full: bool) -> Vec<Line<'static>> {
    let overview = ctx.app.overview.as_deref();
    let gap = if full { "   " } else { " " };
    let mut lines = vec![Line::from(rates_line(ctx, if full { "    " } else { " " }))];
    if let Some(t) = overview.and_then(|o| o.traffic) {
        lines.push(kv(
            ctx,
            "Total",
            6,
            vec![
                Span::styled("↓ ", fg(ctx.theme.download)),
                v(format::bytes(t.received as f64, 1)),
                v(gap),
                Span::styled("↑ ", fg(ctx.theme.upload)),
                v(format::bytes(t.sent as f64, 1)),
            ],
        ));
    }
    if let Some(p) = overview.and_then(|o| o.peers.as_ref()) {
        let mut out = Vec::new();
        for (i, (kind, count)) in p.outbound_types.iter().enumerate() {
            if i > 0 {
                out.push(dot(ctx));
            }
            out.extend([v(count.to_string()), l(ctx, format!(" {kind}"))]);
        }
        lines.push(kv(ctx, "Out", 6, out));
        let connected = overview.and_then(|o| o.network.as_ref()).map_or(0, |n| n.connections);
        let v2 = if full {
            vec![v(format!("{} of {connected}", p.v2)), l(ctx, " encrypted")]
        } else {
            vec![v(format!("{}/{connected}", p.v2))]
        };
        lines.push(kv(ctx, "v2", 6, v2));
        let mut networks = Vec::new();
        for (i, (name, count)) in p.networks.iter().enumerate() {
            if i > 0 {
                networks.push(if full { dot(ctx) } else { v("  ") });
            }
            networks.extend([
                Span::styled(format!("{} ", network_name(name)), fg(network_color(ctx, name))),
                v(count.to_string()),
            ]);
        }
        lines.push(Line::from(networks));
        if let Some((client, count)) = p.clients.first() {
            lines.push(kv(
                ctx,
                "Top",
                6,
                vec![v(sanitize::for_screen(client).into_owned()), l(ctx, format!(" ×{count}"))],
            ));
        }
    }
    lines
}

/// The mempool's fee bands as small bars, or one stacked bar in the wide layout.
fn band_spans(ctx: &Ctx<'_>, wide_width: Option<usize>) -> Vec<Span<'static>> {
    let bands = ctx.app.overview.as_ref().map_or([0; FEE_BANDS.len()], |o| o.projection.bands);
    let colors = FEE_BANDS.map(|bound| ctx.theme.fee_rate(bound as f64));
    match wide_width {
        Some(width) => {
            let parts: Vec<(f64, TermColor)> = bands.iter().zip(colors).map(|(&vb, c)| (vb as f64, c)).collect();
            widgets::stacked_bar(&parts, width)
        }
        None => {
            let top = bands.iter().copied().max().unwrap_or(0);
            let values: Vec<(f64, TermColor)> = bands.iter().zip(colors).map(|(&vb, c)| (share(vb, top), c)).collect();
            widgets::sparkline(&values, ctx.symbols)
        }
    }
}

/// The mempool's lines in `inner` columns and `rows` rows; the narrower form uses spare rows for
/// the minimum fee and the session's history.
fn mempool_lines(ctx: &Ctx<'_>, inner: usize, rows: usize, wide: bool) -> Vec<Line<'static>> {
    let Some(m) = ctx.app.overview.as_ref().and_then(|o| o.mempool.as_ref()) else {
        return vec![Line::styled("Waiting for the node…", ctx.styles.faint)];
    };
    let mb = |bytes: u64| format!("{:.0}", bytes as f64 / 1e6);
    let mut lines = Vec::new();
    let mut size = vec![
        v(format::count(m.size)),
        l(ctx, " tx"),
        dot(ctx),
        v(format!("{:.1}", m.bytes as f64 / 1e6)),
        l(ctx, " MvB"),
    ];
    let usage = share(m.usage, m.maxmempool);
    if wide {
        size.extend([dot(ctx), l(ctx, "fees "), v(format!("{:.3}", m.total_fee)), l(ctx, " BTC")]);
        lines.push(Line::from(size));
        let numbers = format!(" {} / {} MB", mb(m.usage), mb(m.maxmempool));
        let mut spans = widgets::meter(
            usage,
            inner.saturating_sub(8 + numbers.chars().count()),
            &ctx.theme.usage,
            ctx.theme.faint,
            ctx.symbols,
        );
        spans.push(v(numbers));
        lines.push(kv(ctx, "Usage", 8, spans));
        let full = m.mempoolminfee > m.minrelaytxfee;
        let state =
            if full { Span::styled("full", ctx.styles.warning) } else { Span::styled("not full", ctx.styles.good) };
        lines.push(kv(
            ctx,
            "Min fee",
            8,
            vec![v(format!("{:.2}", m.mempoolminfee * 1e5)), l(ctx, " sat/vB"), dot(ctx), state],
        ));
        lines.extend(estimate_lines(ctx, "Fee est", 8));
        lines.push(Line::raw(""));
        lines.push(Line::from(band_spans(ctx, Some(inner))));
        lines.push(fee_legend(ctx));
    } else {
        size.extend([dot(ctx), v(format!("{}/{}", mb(m.usage), mb(m.maxmempool))), l(ctx, " MB")]);
        lines.push(Line::from(size));
        let mut spans =
            widgets::meter(usage, inner.saturating_sub(6).min(30), &ctx.theme.usage, ctx.theme.faint, ctx.symbols);
        spans.push(v(format!(" {:.0}%", usage * 100.0)));
        lines.push(Line::from(spans));
        lines.extend(estimate_lines(ctx, "Fees", 5));
        let mut bands = vec![l(ctx, "Bands "), l(ctx, "<2 ")];
        bands.extend(band_spans(ctx, None));
        bands.push(l(ctx, " 1000+"));
        lines.push(Line::from(bands));
        // Spare rows: the minimum fee, then the session's history of the mempool's size, as
        // the traffic graph beside it uses its own.
        if rows > lines.len() {
            let full = m.mempoolminfee > m.minrelaytxfee;
            let state =
                if full { Span::styled("full", ctx.styles.warning) } else { Span::styled("not full", ctx.styles.good) };
            let min_fee = Line::from(vec![
                l(ctx, "Min fee "),
                v(format!("{:.2}", m.mempoolminfee * 1e5)),
                l(ctx, " sat/vB"),
                dot(ctx),
                state,
            ]);
            // After the size and the usage meter.
            let rest = lines.split_off(2.min(lines.len()));
            lines.push(min_fee);
            lines.extend(rest);
        }
        if let Some(history) = ctx.app.overview.as_ref().map(|o| &o.histories.mempool_txs)
            && rows >= lines.len() + 4
        {
            lines.extend(mempool_graph(ctx, history, inner, rows - lines.len()));
        }
    }
    lines
}

/// The mempool's transactions over the session in `rows` rows: a graph scaled to the range
/// shown, since the mempool rarely empties and a graph from zero would be a flat block, then a line
/// with that range.
fn mempool_graph(ctx: &Ctx<'_>, history: &History, width: usize, rows: usize) -> Vec<Line<'static>> {
    let shown = &points(ctx, history, 1, width * 2)[..];
    let low = shown.iter().copied().fold(f64::INFINITY, f64::min);
    let high = shown.iter().copied().fold(0.0, f64::max);
    let scaled = ranged(shown, 0.5);
    // Until the session has a panel's worth of samples, those there are fill its width; the line
    // below says how long they cover.
    let filled = stretch(&scaled, width * 2);
    let mut lines = widgets::graph(&filled, width, rows - 1, &ctx.theme.mempool_graph, Direction::Up, ctx.symbols);
    let covered = ctx.app.interval.as_secs_f64() * shown.len().saturating_sub(1) as f64;
    let span = format::duration(covered);
    let range = if shown.is_empty() {
        none(ctx)
    } else {
        v(format!("{}–{}", format::count(whole(low)), format::count(whole(high))))
    };
    lines.push(Line::from(vec![l(ctx, "Txs "), range, l(ctx, format!(", last {span}"))]));
    lines
}

/// The last and next block in two lines, for the smallest windows (1f).
fn next_lines(ctx: &Ctx<'_>) -> Vec<Line<'static>> {
    let overview = ctx.app.overview.as_deref();
    // The next block only: the rest of the mempool is the Mempool screen's.
    let projected = overview.map_or(&[][..], |o| o.projection.first(2));
    let mut lines = Vec::new();
    if let Some(b) = overview.and_then(|o| o.last_block.as_ref()) {
        let mut spans = vec![
            l(ctx, "Last "),
            v(format::count(b.stats.height)),
            dot(ctx),
            v(last_block_age(ctx, ctx.now.saturating_sub(b.stats.time) as f64)),
        ];
        if !b.miner.is_empty() {
            spans.extend([dot(ctx), Span::styled(sanitize::for_screen(&b.miner).into_owned(), fg(ctx.theme.miner))]);
        }
        lines.push(Line::from(spans));
    }
    if let Some(p) = projected.first() {
        lines.push(Line::from(vec![
            l(ctx, "Next "),
            v(format!("{}–{}", block_rate(p.min_rate), block_rate(p.max_rate))),
            dot(ctx),
            l(ctx, "median "),
            v(block_rate(p.median_rate)),
        ]));
    }
    lines
}

/// The last block's age: in seconds for its first minute, which then draws every second; from then
/// on in minutes, which move on with the next update, so the screen needn't draw every second.
fn last_block_age(ctx: &Ctx<'_>, seconds: f64) -> String {
    if seconds < 60.0 {
        ctx.app.ticking.set(true);
        format::duration(seconds)
    } else {
        format::age(seconds)
    }
}

/// The traffic's history, download above upload (wide layout).
fn traffic_history(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
    let overview = ctx.app.overview.as_deref();
    let width = usize::from(area.width.saturating_sub(2));
    let series = overview
        .map(|o| (points(ctx, &o.histories.download, 1, width * 2), points(ctx, &o.histories.upload, 1, width * 2)));
    let peaks = series.as_ref().map(|(down, up)| (peak(down), peak(up)));
    let peak_text = peaks.map(|(d, u)| format!("peak ↓ {} ↑ {}", format::rate(d), format::rate(u))).unwrap_or_default();
    // The peaks in the border where they fit beside the title.
    let hints: &[(&str, &str)] =
        if usize::from(area.width) >= peak_text.chars().count() + 20 { &[("", peak_text.as_str())] } else { &[] };
    let block = widgets::panel_with_hints("Traffic", ctx.theme.accent.network, hints, &ctx.styles, ctx.symbols);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let rows = usize::from(inner.height).saturating_sub(2);
    let mut lines = vec![Line::from(vec![Span::styled("↓ ", fg(ctx.theme.download)), l(ctx, "download")])];
    if let (Some((down, up)), Some((down_peak, up_peak))) = (series, peaks) {
        let top = down_peak.max(up_peak);
        let up_rows = rows / 2;
        lines.extend(widgets::graph(
            &scaled(&down, top),
            width,
            rows - up_rows,
            &ctx.theme.download_graph,
            Direction::Up,
            ctx.symbols,
        ));
        lines.extend(widgets::graph(
            &scaled(&up, top),
            width,
            up_rows,
            &ctx.theme.upload_graph,
            Direction::Down,
            ctx.symbols,
        ));
    }
    lines.push(Line::from(vec![Span::styled("↑ ", fg(ctx.theme.upload)), l(ctx, "upload")]));
    frame.render_widget(Paragraph::new(lines), inner);
}

/// The initial block download (7a): progress, speed, time left.
fn download(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
    // The tip's date and the time left count seconds.
    ctx.app.ticking.set(true);
    let block = widgets::panel("Initial block download", ctx.theme.accent.chain, &ctx.styles, ctx.symbols);
    let inner = usize::from(block.inner(area).width);
    let overview = ctx.app.overview.as_deref();
    let Some(chain) = overview.and_then(|o| o.chain.as_ref()) else {
        put(frame, area, block, Vec::new());
        return;
    };
    let progress = chain.verificationprogress.clamp(0.0, 1.0);
    let mut meter = widgets::meter(progress, inner.saturating_sub(9), &ctx.theme.usage, ctx.theme.faint, ctx.symbols);
    meter.push(v(format!("  {:.2}%", progress * 100.0)));
    if block.inner(area).height < 8 {
        // The smallest windows: the progress and the blocks to go.
        let left = vec![v(format::count(chain.headers.saturating_sub(chain.blocks))), l(ctx, " blocks to go")];
        put(frame, area, block, vec![Line::from(meter), Line::from(left)]);
        return;
    }
    let label = 13;
    let mut lines = vec![
        Line::raw(""),
        Line::from(meter),
        Line::raw(""),
        kv(
            ctx,
            "Blocks",
            label,
            vec![
                v(format::count(chain.blocks)),
                l(ctx, " of "),
                v(format::count(chain.headers)),
                l(ctx, " known · "),
                v(format::count(chain.headers.saturating_sub(chain.blocks))),
                l(ctx, " to go"),
            ],
        ),
    ];
    match overview.and_then(|o| o.sync) {
        Some((speed, eta)) => {
            lines.push(kv(
                ctx,
                "Speed",
                label,
                vec![v(format!("{speed:.1}")), l(ctx, " blocks/s, measured over the last 2 minutes")],
            ));
            if let Some(eta) = eta {
                lines.push(kv(
                    ctx,
                    "Time left",
                    label,
                    vec![v(format!("~{}", format::duration(eta))), l(ctx, ", extrapolated from verification progress")],
                ));
            }
        }
        None => lines.push(kv(ctx, "Speed", label, vec![l(ctx, "measuring…")])),
    }
    lines.push(kv(ctx, "Block date", label, vec![v(time::date(chain.time)), l(ctx, " UTC")]));
    lines.push(kv(ctx, "On disk", label, vec![v(format::bytes(chain.size_on_disk as f64, 0))]));
    if let Some(o) = overview {
        let room = inner.saturating_sub(label + 16).min(40);
        let download = points(ctx, &o.histories.download, 1, room * 2);
        let history = scaled(&download, peak(&download));
        let mut spans = widgets::trail(&history, room, &ctx.theme.download_graph, ctx.symbols);
        spans.extend([
            v("  "),
            Span::styled("↓ ", fg(ctx.theme.download)),
            v(o.histories.download.last().map_or("–".to_owned(), format::rate)),
        ]);
        lines.push(kv(ctx, "Download", label, spans));
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled("The mempool returns once the node has caught up.", ctx.styles.label));
    put(frame, area, block, lines);
}
