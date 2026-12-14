//! The overview's panels: what each shows, in its full form and its short one.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::Panel;
use crate::model::fees::FEE_BANDS;
use crate::model::history::{History, peak};
use crate::ui::app::{Screen, WidthKey};
use crate::ui::common::{
    Builds, Ctx, FRAME, NODE_TRAFFIC, dot, estimate_lines, fee_legend, fg, gib, kv, l, network_color, network_name,
    none, points, put, ranged, share, si, steady_natural, stretch, v, whole,
};
use crate::ui::term::color::TermColor;
use crate::ui::widgets::{self, Direction};
use crate::{format, sanitize, time};

/// The most columns a panel's full form is measured in.
const MEASURE_UP_TO: u16 = 200;

/// Draws `panel` in `area`; panels drawn from lines take their full form where it fits.
pub(super) fn draw_panel(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>, panel: Panel, syncing: bool) {
    match panel {
        Panel::Traffic => traffic_history(frame, area, ctx),
        Panel::Events => crate::ui::events::recent(frame, area, ctx),
        Panel::Mempool if syncing => download(frame, area, ctx),
        _ => {
            let (title, accent) = panel.title(ctx);
            let block = widgets::panel(title, accent, &ctx.styles, ctx.symbols);
            let inner = block.inner(area);
            let (width, rows) = (usize::from(inner.width), usize::from(inner.height));
            // Measured up to well past the panel's width, so a full form wider than it shows as such.
            let key = WidthKey { screen: Screen::Overview, panel: panel as u8, full: true };
            let builds = Builds::new(|inner| lines(ctx, panel, inner, true, rows, syncing));
            let natural = steady_natural(ctx, key, FRAME, MEASURE_UP_TO, |inner| builds.at(inner));
            // The full form where it fits across and down, the one measured if it was built at
            // this width, as it is while the panel keeps its width; the short one otherwise.
            let full = (natural <= area.width).then(|| builds.into_lines(width)).filter(|built| built.len() <= rows);
            put(frame, area, block, full.unwrap_or_else(|| lines(ctx, panel, width, false, rows, syncing)));
        }
    }
}

/// `panel`'s lines in `inner` columns and `rows` rows, in its full form or its short one.
fn lines(ctx: &Ctx<'_>, panel: Panel, inner: usize, full: bool, rows: usize, syncing: bool) -> Vec<Line<'static>> {
    match panel {
        Panel::System => system(ctx, inner, full),
        Panel::Core => core(ctx, full, syncing),
        Panel::Network => network(ctx, inner, full),
        Panel::Networks => crate::ui::node::networks_lines(ctx, inner),
        Panel::Mempool => mempool_lines(ctx, inner, rows, full),
        Panel::Traffic | Panel::Events => Vec::new(),
    }
}

/// The line above the star when it is alone: the mempool, or the initial block download's progress
/// while it lasts, the traffic and the CPU; or, before the node first answers, why not.
pub(super) fn status_line(ctx: &Ctx<'_>) -> Line<'static> {
    let overview = ctx.app.overview.as_deref();
    if overview.and_then(|o| o.chain.as_ref()).is_none() {
        let waiting =
            if overview.is_some_and(|o| o.failing) { " Node unreachable" } else { " Waiting for the node…" };
        return Line::styled(waiting, ctx.styles.faint);
    }
    let mut spans = vec![v(" ")];
    let chain = overview.and_then(|o| o.chain.as_ref());
    if let Some(chain) = chain.filter(|c| c.initialblockdownload) {
        spans.extend([
            l(ctx, "Download "),
            v(format!("{:.2}%", chain.verificationprogress.clamp(0.0, 1.0) * 100.0)),
            dot(ctx),
            v(format::count(chain.headers.saturating_sub(chain.blocks))),
            l(ctx, " blocks to go"),
            dot(ctx),
        ]);
    } else if let Some(m) = overview.and_then(|o| o.mempool.as_ref()) {
        spans.extend([
            l(ctx, "Mempool "),
            v(format::count(m.size)),
            l(ctx, " tx"),
            dot(ctx),
            v(format!("{:.1}", m.bytes as f64 / 1e6)),
            l(ctx, " MvB"),
            dot(ctx),
        ]);
    }
    spans.extend(rates_line(ctx, " "));
    if let Some((total, _)) = ctx.app.system.as_ref().and_then(|s| s.cpu.as_ref()) {
        spans.extend([dot(ctx), l(ctx, "CPU "), v(format!("{:.0}%", total * 100.0))]);
    }
    Line::from(spans)
}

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
    let traffic = ctx.app.histories.rates();
    let (down, up) = traffic.map_or(("–".to_owned(), "–".to_owned()), |(d, u)| (format::rate(d), format::rate(u)));
    vec![
        Span::styled("↓ ", fg(ctx.theme.download)),
        v(format!("{down}{gap}")),
        Span::styled("↑ ", fg(ctx.theme.upload)),
        v(up),
    ]
}

/// Network: rates, totals, outbound types, v2, networks, top client; tighter in its short form.
fn network(ctx: &Ctx<'_>, inner: usize, full: bool) -> Vec<Line<'static>> {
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
        lines.push(kv(ctx, "Out", 6, outbound(ctx, &p.outbound_types, inner.saturating_sub(6))));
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

/// The outbound connections by type in `room` columns: separated by dots, or by spaces where the
/// dots don't fit, and only the types that fit whole.
fn outbound(ctx: &Ctx<'_>, types: &[(String, u32)], room: usize) -> Vec<Span<'static>> {
    let entries: Vec<(String, String)> =
        types.iter().map(|(kind, count)| (count.to_string(), format!(" {kind}"))).collect();
    let text: usize = entries.iter().map(|(count, kind)| count.chars().count() + kind.chars().count()).sum();
    let dots = text + 3 * entries.len().saturating_sub(1) <= room;
    let mut spans = Vec::new();
    let mut used = 0;
    for (i, (count, kind)) in entries.into_iter().enumerate() {
        let gap = match (i, dots) {
            (0, _) => 0,
            (_, true) => 3,
            (_, false) => 1,
        };
        used += gap + count.chars().count() + kind.chars().count();
        if used > room {
            break;
        }
        if gap > 0 {
            spans.push(if dots { dot(ctx) } else { v(" ") });
        }
        spans.extend([v(count), l(ctx, kind)]);
    }
    spans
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
        // A column beside the star has room for the size or the usage in MB, not both; the meter
        // below shows the usage anyway.
        let narrow = inner < 32;
        if !narrow {
            size.extend([dot(ctx), v(format!("{}/{}", mb(m.usage), mb(m.maxmempool))), l(ctx, " MB")]);
        }
        lines.push(Line::from(size));
        let mut spans =
            widgets::meter(usage, inner.saturating_sub(6).min(30), &ctx.theme.usage, ctx.theme.faint, ctx.symbols);
        spans.push(v(format!(" {:.0}%", usage * 100.0)));
        lines.push(Line::from(spans));
        let mut fees = estimate_lines(ctx, "Fees", 5);
        if narrow {
            for line in &mut fees {
                if line.spans.last().is_some_and(|span| span.content == " sat/vB") {
                    line.spans.pop();
                }
            }
        }
        lines.extend(fees);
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
            // After the size and the usage meter, where it fits whole.
            if min_fee.width() <= inner {
                let rest = lines.split_off(2.min(lines.len()));
                lines.push(min_fee);
                lines.extend(rest);
            }
        }
        if let Some(history) = ctx.app.overview.as_ref().map(|_| &ctx.app.histories.mempool_txs)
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

/// The last block's age: in seconds for its first minute, which then draws every second; from then
/// on in minutes, which move on with the next update, so the screen needn't draw every second.
pub(super) fn last_block_age(ctx: &Ctx<'_>, seconds: f64) -> String {
    if seconds < 60.0 {
        ctx.app.view.ticking.set(true);
        format::duration(seconds)
    } else {
        format::age(seconds)
    }
}

/// The traffic's history, download above upload (wide layout).
fn traffic_history(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
    let overview = ctx.app.overview.as_deref();
    let width = usize::from(area.width.saturating_sub(2));
    let series = overview.map(|_| {
        (points(ctx, &ctx.app.histories.download, 1, width * 2), points(ctx, &ctx.app.histories.upload, 1, width * 2))
    });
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
            &NODE_TRAFFIC.fractions(&down, top, rows - up_rows),
            width,
            rows - up_rows,
            &ctx.theme.download_graph,
            Direction::Up,
            ctx.symbols,
        ));
        lines.extend(widgets::graph(
            &NODE_TRAFFIC.fractions(&up, top, up_rows),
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
    ctx.app.view.ticking.set(true);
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
    if overview.is_some() {
        let room = inner.saturating_sub(label + 16).min(40);
        let download = points(ctx, &ctx.app.histories.download, 1, room * 2);
        let history = NODE_TRAFFIC.fractions(&download, peak(&download), 1);
        let mut spans = widgets::trail(&history, room, &ctx.theme.download_graph, ctx.symbols);
        spans.extend([
            v("  "),
            Span::styled("↓ ", fg(ctx.theme.download)),
            v(ctx.app.histories.download.last().map_or("–".to_owned(), format::rate)),
        ]);
        lines.push(kv(ctx, "Download", label, spans));
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled("The mempool returns once the node has caught up.", ctx.styles.label));
    put(frame, area, block, lines);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::app::App;
    use crate::ui::theme::Theme;
    use crate::ui::widgets::Symbols;

    /// The outbound types keep their dots where they fit, take spaces where they don't, and drop the
    /// types that don't fit whole.
    #[test]
    fn outbound_fits() {
        let app = App::default();
        let theme = Theme::new(
            &crate::ui::theme::Source::Terminal,
            crate::ui::term::Depth::C16,
            &crate::ui::term::palette::Palette::default(),
        );
        let ctx = Ctx { app: &app, theme: &theme, styles: theme.styles(), symbols: Symbols::Braille, now: 0 };
        let types = [("full".to_owned(), 8), ("block".to_owned(), 2), ("feeler".to_owned(), 1)];
        let text = |room| outbound(&ctx, &types, room).iter().map(|s| s.content.as_ref()).collect::<String>();
        assert_eq!(text(30), "8 full · 2 block · 1 feeler");
        assert_eq!(text(24), "8 full 2 block 1 feeler");
        assert_eq!(text(14), "8 full 2 block");
        assert_eq!(text(5), "");
    }
}
