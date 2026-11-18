//! The Mempool screen: the mempool's size and fees, its fee bands, the projected
//! blocks, the session's trends and the next block's template; no transaction list.
//!
//! The layout follows the window's size:
//!
//! - **wide** (160 columns and 31 rows and more): the summary over the twelve fine fee bands, beside
//!   the projected blocks in columns, each drawn as tall as it is full; then the session's trends as
//!   graphs beside the template's grid;
//! - **narrow and regular** (80–159 columns, or 160 and more with fewer rows): the summary in two
//!   lines, ten fee bands beside the fee estimates and the projected blocks as a list, then the
//!   session's trends in the rows left;
//! - **compact** (40–79 columns, and windows too short for the above): panels stacked by
//!   priority: summary, projected blocks, fee estimates, fee bands, trends.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::app::App;
use super::common::{
    Ctx, block_rate, columns, dot, estimate_lines, fee_legend, fg, kv, l, points, put, ranged, rate, rows, share,
    stretch, v, when_mined, whole,
};
use super::layout::{self, Width};
use super::term::color::TermColor;
use super::theme::Theme;
use super::widgets::{self, Direction, Symbols};
use crate::format;
use crate::model::fees::{BLOCK_CAPACITY_VBYTES, BlockProjection};
use crate::model::history::{History, SAMPLES};
use crate::model::projected::{BLOCK_WEIGHT, FINE_BANDS, NARROW_BANDS, Projected};
use crate::rpc::types::MempoolInfo;

/// The height of the summary in the wide layout.
const SUMMARY_WIDE: u16 = 9;
/// The height of the fee bands in the wide layout: twelve bands.
const BANDS_WIDE: u16 = 14;
/// The fewest rows the wide layout's bottom row gets.
const BOTTOM_WIDE: u16 = 8;
/// The width of the summary and fee bands in the wide layout, and of the template.
const LEFT_WIDE: u16 = 60;
/// The height of the summary in the narrow layout.
const SUMMARY: u16 = 4;
/// The height of the middle row in the narrow layout: ten fee bands.
const MIDDLE: u16 = 12;
/// The height of the fee estimates' panel.
const ESTIMATES: u16 = 4;
/// The fewest rows the session's trends get: a title and two rows of graph.
const TRENDS: u16 = 5;
/// The width of a projected block's column in the wide layout.
const COLUMN_WIDE: usize = 16;
/// The longest the usage meter gets, as 3a draws it.
const METER: usize = 54;
/// The narrowest a trend's graph gets beside the others; narrower, they are stacked.
const TREND_SIDE_BY_SIDE: u16 = 20;

/// Draws the Mempool screen into `area`.
pub fn draw(frame: &mut Frame<'_>, area: Rect, app: &App, theme: &Theme, symbols: Symbols, now: u64) {
    let ctx = Ctx { app, theme, styles: theme.styles(), symbols, now };
    match layout::classes(area.width, area.height).0 {
        Width::Wide if area.height >= SUMMARY_WIDE + BANDS_WIDE + BOTTOM_WIDE => wide(frame, area, &ctx),
        Width::Wide | Width::Regular | Width::Narrow if area.height >= SUMMARY + MIDDLE => narrow(frame, area, &ctx),
        _ => compact(frame, area, &ctx),
    }
}

// --- Layouts ----------------------------------------------------------------------------------------

/// 160 columns and more.
fn wide(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
    let upper = SUMMARY_WIDE + BANDS_WIDE;
    let parts = rows(area, &[upper, area.height.saturating_sub(upper)]);
    let [top, bottom] = parts[..] else { return };
    let split = Layout::horizontal([Constraint::Length(LEFT_WIDE), Constraint::Fill(1)]).split(top);
    if let [left, right] = split[..] {
        let stack = rows(left, &[SUMMARY_WIDE, BANDS_WIDE]);
        if let [summary_area, bands_area] = stack[..] {
            summary_wide(frame, summary_area, ctx);
            fee_bands(frame, bands_area, ctx, &FINE_BANDS, true);
        }
        projected_columns(frame, right, ctx);
    }
    let split = Layout::horizontal([Constraint::Fill(1), Constraint::Length(LEFT_WIDE)]).split(bottom);
    if let [left, right] = split[..] {
        trends(frame, left, ctx);
        template(frame, right, ctx);
    }
}

/// 80–159 columns, and wider windows without the rows for the wide layout.
fn narrow(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
    let rest = area.height.saturating_sub(SUMMARY + MIDDLE);
    // The trends take the rows left when there are enough; the middle row takes them otherwise.
    let (middle, bottom) = if rest >= TRENDS { (MIDDLE, rest) } else { (MIDDLE + rest, 0) };
    let parts = rows(area, &[SUMMARY, middle, bottom]);
    let [top, mid, low] = parts[..] else { return };
    summary(frame, top, ctx);
    let halves = columns(mid, 2);
    if let [left, right] = halves[..] {
        fee_bands(frame, left, ctx, &NARROW_BANDS, false);
        let stack = rows(right, &[ESTIMATES, right.height.saturating_sub(ESTIMATES)]);
        if let [estimates_area, projected_area] = stack[..] {
            estimates(frame, estimates_area, ctx);
            projected_list(frame, projected_area, ctx);
        }
    }
    if bottom > 0 {
        trends(frame, low, ctx);
    }
}

/// A panel of the compact layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// The summary.
    Summary,
    /// The projected blocks as a list.
    Projected,
    /// The fee estimates.
    Estimates,
    /// The fee bands.
    Bands,
    /// The session's trends.
    Trends,
}

/// 40–79 columns, and short windows: the panels that fit, in priority order.
fn compact(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
    let wanted = [
        (Part::Summary, SUMMARY),
        (Part::Projected, 5),
        (Part::Estimates, ESTIMATES),
        (Part::Bands, MIDDLE),
        (Part::Trends, TRENDS),
    ];
    let mut left = area.height;
    let mut chosen: Vec<(Part, u16)> = Vec::new();
    for (part, height) in wanted {
        if height <= left {
            chosen.push((part, height));
            left -= height;
        }
    }
    // Spare rows: the projected blocks up to six, then the trends, or else the blocks.
    if let Some((_, height)) = chosen.iter_mut().find(|(p, _)| *p == Part::Projected) {
        let extra = 8_u16.saturating_sub(*height).min(left);
        *height += extra;
        left -= extra;
    }
    let grow = if chosen.iter().any(|(p, _)| *p == Part::Trends) { Part::Trends } else { Part::Projected };
    if let Some((_, height)) = chosen.iter_mut().find(|(p, _)| *p == grow) {
        *height += left;
    }
    let heights: Vec<u16> = chosen.iter().map(|&(_, h)| h).collect();
    for ((part, _), cell) in chosen.iter().zip(rows(area, &heights)) {
        match part {
            Part::Summary => summary(frame, cell, ctx),
            Part::Projected => projected_list(frame, cell, ctx),
            Part::Estimates => estimates(frame, cell, ctx),
            Part::Bands => fee_bands(frame, cell, ctx, &NARROW_BANDS, false),
            Part::Trends => trends(frame, cell, ctx),
        }
    }
}

// --- Helpers ----------------------------------------------------------------------------------------

/// The panel's line while the node hasn't answered yet.
fn waiting(ctx: &Ctx<'_>, what: &str) -> Vec<Line<'static>> {
    vec![Line::styled(format!("Waiting for {what}…"), ctx.styles.faint)]
}

/// `getmempoolinfo` as last read.
fn info<'a>(ctx: &Ctx<'a>) -> Option<&'a MempoolInfo> {
    ctx.app.overview.as_ref().and_then(|o| o.mempool.as_ref())
}

/// The first `count` projected blocks from the fee-rate diagram, the last holding the rest of the
/// mempool.
fn projected_blocks(ctx: &Ctx<'_>, count: usize) -> Vec<Projected> {
    ctx.app.overview.as_ref().map_or_else(Vec::new, |o| o.projection.first(count).to_vec())
}

/// Why there are no projected blocks: no diagram read yet, or an empty mempool.
fn no_blocks(ctx: &Ctx<'_>) -> Vec<Line<'static>> {
    let read = ctx.app.overview.as_ref().is_some_and(|o| o.projection.read);
    if read {
        vec![Line::styled("The mempool is empty: no projected blocks.", ctx.styles.faint)]
    } else {
        waiting(ctx, "the fee-rate diagram")
    }
}

/// Megabytes of virtual size with one decimal: `31.2`.
fn mvb(vbytes: u64) -> String {
    format!("{:.1}", vbytes as f64 / 1e6)
}

/// A fee band's virtual size in megabytes, five columns wide: two decimals under one, so a quiet
/// band doesn't read as empty.
fn vmb(vbytes: u64) -> String {
    let mvb = vbytes as f64 / 1e6;
    if mvb < 1.0 { format!("{mvb:>5.2}") } else { format!("{mvb:>5.1}") }
}

/// The minimum fee and whether the mempool is full, as `full` or `not full`.
fn full(ctx: &Ctx<'_>, m: &MempoolInfo) -> (String, Span<'static>) {
    let state = if m.mempoolminfee > m.minrelaytxfee {
        Span::styled("full", ctx.styles.warning)
    } else {
        Span::styled("not full", ctx.styles.good)
    };
    (format!("{:.2}", m.mempoolminfee * 1e5), state)
}

/// `spans` added to `line` after a separator, if the line stays within `width`.
fn append_fitting(line: &mut Vec<Span<'static>>, spans: Vec<Span<'static>>, ctx: &Ctx<'_>, width: usize) {
    let used: usize = line.iter().map(Span::width).sum();
    let more: usize = spans.iter().map(Span::width).sum();
    if used + 3 + more <= width {
        line.push(dot(ctx));
        line.extend(spans);
    }
}

/// A projected block's name: `Next`, then `+2`, `+3`…
fn block_name(ctx: &Ctx<'_>, index: usize) -> Span<'static> {
    if index == 0 { Span::styled("Next", ctx.styles.strong) } else { l(ctx, format!("+{}", index + 1)) }
}

// --- Panels -----------------------------------------------------------------------------------------

/// The summary in two lines (3a): size, fees and minimum fee as far as they fit, then the usage.
fn summary(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
    let block = widgets::panel("Mempool", ctx.theme.accent.mempool, &ctx.styles, ctx.symbols);
    let inner = usize::from(block.inner(area).width);
    let Some(m) = info(ctx) else {
        put(frame, area, block, waiting(ctx, "the node"));
        return;
    };
    let mut first = vec![v(format::count(m.size)), l(ctx, " tx")];
    append_fitting(&mut first, vec![v(mvb(m.bytes)), l(ctx, " MvB")], ctx, inner);
    append_fitting(&mut first, vec![l(ctx, "fees "), v(format!("{:.3}", m.total_fee)), l(ctx, " BTC")], ctx, inner);
    let (min_fee, state) = full(ctx, m);
    append_fitting(
        &mut first,
        vec![l(ctx, "min fee "), v(min_fee), l(ctx, " sat/vB ("), state, l(ctx, ")")],
        ctx,
        inner,
    );
    let mb = |bytes: u64| format!("{:.0}", bytes as f64 / 1e6);
    let numbers = format!(" {}/{} MB", mb(m.usage), mb(m.maxmempool));
    let width = inner.saturating_sub(6 + numbers.chars().count()).min(METER);
    let mut usage = widgets::meter(share(m.usage, m.maxmempool), width, &ctx.theme.usage, ctx.theme.faint, ctx.symbols);
    usage.push(v(numbers));
    put(frame, area, block, vec![Line::from(first), kv(ctx, "Usage", 6, usage)]);
}

/// The summary at 160 columns (3b): size and fees, usage, minimum fee, unbroadcast, estimates.
fn summary_wide(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
    let block = widgets::panel("Mempool", ctx.theme.accent.mempool, &ctx.styles, ctx.symbols);
    let inner = usize::from(block.inner(area).width);
    let Some(m) = info(ctx) else {
        put(frame, area, block, waiting(ctx, "the node"));
        return;
    };
    let label = 9;
    let mb = |bytes: u64| format!("{:.0}", bytes as f64 / 1e6);
    let numbers = format!(" {} / {} MB", mb(m.usage), mb(m.maxmempool));
    let width = inner.saturating_sub(label + numbers.chars().count() + 4).min(METER);
    let mut usage = widgets::meter(share(m.usage, m.maxmempool), width, &ctx.theme.usage, ctx.theme.faint, ctx.symbols);
    usage.push(v(numbers));
    let (min_fee, state) = full(ctx, m);
    let mut lines = vec![
        Line::from(vec![
            v(format::count(m.size)),
            l(ctx, " tx"),
            dot(ctx),
            v(mvb(m.bytes)),
            l(ctx, " MvB"),
            dot(ctx),
            l(ctx, "total fees "),
            v(format!("{:.3}", m.total_fee)),
            l(ctx, " BTC"),
        ]),
        kv(ctx, "Usage", label, usage),
        kv(
            ctx,
            "Min fee",
            label,
            vec![
                v(min_fee),
                l(ctx, " sat/vB"),
                dot(ctx),
                l(ctx, "relay "),
                v(format!("{:.2}", m.minrelaytxfee * 1e5)),
                dot(ctx),
                state,
            ],
        ),
        kv(ctx, "Unbroadcast", 13, vec![v(format::count(m.unbroadcastcount)), l(ctx, " transactions")]),
    ];
    lines.extend(estimate_lines(ctx, "Fee est", label));
    put(frame, area, block, lines);
}

/// A session trend: its name, its history, and how a value of it is written.
type Trend<'a> = (&'static str, &'a History, fn(f64) -> String);

/// The session's history of the mempool's transactions, size and minimum fee as
/// graphs: side by side where each gets [`TREND_SIDE_BY_SIDE`] columns, stacked otherwise.
fn trends(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
    let Some(o) = ctx.app.overview.as_deref() else {
        let block = widgets::panel("Session trends", ctx.theme.accent.mempool, &ctx.styles, ctx.symbols);
        put(frame, area, block, waiting(ctx, "the node"));
        return;
    };
    let samples = points(ctx, &o.histories.mempool_txs, 1, SAMPLES).len();
    let covered =
        format!("last {}", format::duration(ctx.app.interval.as_secs_f64() * samples.saturating_sub(1) as f64));
    let block = widgets::panel_with_hints(
        "Session trends",
        ctx.theme.accent.mempool,
        &[("", covered.as_str())],
        &ctx.styles,
        ctx.symbols,
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let series: [Trend<'_>; 3] = [
        ("Transactions", &o.histories.mempool_txs, |x| format::count(whole(x))),
        ("Size (MvB)", &o.histories.mempool_vbytes, |x| format!("{:.1}", x / 1e6)),
        ("Min fee (sat/vB)", &o.histories.min_fee, |x| format!("{x:.2}")),
    ];
    let cells = if inner.width >= TREND_SIDE_BY_SIDE * 3 + 6 {
        Layout::horizontal([Constraint::Ratio(1, 3); 3]).spacing(3).split(inner)
    } else {
        Layout::vertical([Constraint::Ratio(1, 3); 3]).split(inner)
    };
    for (&(name, history, show), &cell) in series.iter().zip(cells.iter()) {
        trend(frame, cell, ctx, name, history, show);
    }
}

/// One trend in `area`: its name and latest value, a graph scaled to the range it shows, and
/// that range when there is a row for it.
fn trend(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>, name: &str, history: &History, show: fn(f64) -> String) {
    let (width, height) = (usize::from(area.width), usize::from(area.height));
    if width == 0 || height == 0 {
        return;
    }
    let shown = &points(ctx, history, 1, width * 2)[..];
    let latest = history.last().map_or_else(|| "–".to_owned(), show);
    let gap = width.saturating_sub(name.chars().count() + latest.chars().count()).max(1);
    let mut lines = vec![Line::from(vec![l(ctx, name), v(" ".repeat(gap)), Span::styled(latest, ctx.styles.strong)])];
    let with_range = height >= 4 && !shown.is_empty();
    let graph_rows = height.saturating_sub(1 + usize::from(with_range));
    if graph_rows > 0 {
        // A steady value draws a line of one dot along the bottom.
        let baseline = 1.0 / (graph_rows * 4) as f64;
        let filled = stretch(&ranged(shown, baseline), width * 2);
        lines.extend(widgets::graph(&filled, width, graph_rows, &ctx.theme.mempool_graph, Direction::Up, ctx.symbols));
    }
    if with_range {
        let low = shown.iter().copied().fold(f64::INFINITY, f64::min);
        let high = shown.iter().copied().fold(0.0, f64::max);
        lines.push(Line::from(vec![l(ctx, "range "), v(format!("{}–{}", show(low), show(high)))]));
    }
    frame.render_widget(Paragraph::new(lines), area);
}

/// The mempool's virtual size in each fee band of `bounds`, from the fee-rate diagram, as bars.
fn fee_bands(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>, bounds: &[u64], wide: bool) {
    let block =
        widgets::panel_with_hints("Fee bands", ctx.theme.accent.mempool, &[("", "vMB")], &ctx.styles, ctx.symbols);
    let inner = usize::from(block.inner(area).width);
    let Some(projection) = ctx.app.overview.as_ref().map(|o| &o.projection).filter(|p| !p.is_empty()) else {
        put(frame, area, block, waiting(ctx, "the fee-rate diagram"));
        return;
    };
    let bands = if bounds == FINE_BANDS.as_slice() { &projection.fine } else { &projection.narrow };
    let top = bands.iter().copied().max().unwrap_or(0);
    let unit = if wide { " vMB" } else { "" };
    let bar_width = inner.saturating_sub(7 + 5 + unit.len() + 2);
    let lines = bounds
        .iter()
        .zip(bands)
        .enumerate()
        .map(|(i, (&bound, &vbytes))| {
            let name = match (i, bounds.get(1)) {
                (0, Some(next)) => format!("< {next}"),
                _ => format!("{bound}+"),
            };
            Line::from(vec![
                l(ctx, format!("{name:>6} ")),
                widgets::bar(share(vbytes, top), bar_width, ctx.theme.fee_rate(bound as f64), ctx.symbols),
                v(vmb(vbytes)),
                l(ctx, unit),
            ])
        })
        .collect();
    put(frame, area, block, lines);
}

/// Core's fee estimates for 2, 3, 6 and 144 blocks.
fn estimates(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
    let block = widgets::panel("Fee estimates", ctx.theme.accent.mempool, &ctx.styles, ctx.symbols);
    put(frame, area, block, estimate_lines(ctx, "", 0));
}

/// The projected blocks as a list (3a): a block a line, as many as fit.
fn projected_list(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
    let block = widgets::panel("Projected blocks", ctx.theme.accent.mempool, &ctx.styles, ctx.symbols);
    let rows = usize::from(block.inner(area).height);
    let projected = projected_blocks(ctx, rows.saturating_sub(1).max(1));
    if projected.is_empty() {
        put(frame, area, block, no_blocks(ctx));
        return;
    }
    // The range and median always; the fees and when it would be mined where they fit.
    let width = usize::from(block.inner(area).width);
    let fees = width >= 7 + 12 + 7 + 7;
    let when = width >= 7 + 12 + 7 + 7 + 11;
    let mut heading = format!("{:7}{:<12}{:>7}", "", "sat/vB", "median");
    if fees {
        heading.push_str(&format!("{:>7}", "BTC"));
    }
    let mut lines = vec![Line::styled(heading, ctx.styles.label)];
    for (i, p) in projected.iter().enumerate() {
        let name = block_name(ctx, i);
        let pad = 5_usize.saturating_sub(name.width());
        let mut spans = vec![
            Span::styled("■ ", fg(ctx.theme.fee_rate(p.median_rate))),
            name,
            v(" ".repeat(pad)),
            v(format!("{:<12}", format!("{}–{}", block_rate(p.min_rate), block_rate(p.max_rate)))),
            v(format!("{:>7}", block_rate(p.median_rate))),
        ];
        if fees {
            spans.push(v(format!("{:>7.3}", p.fees)));
        }
        if when {
            spans.push(l(ctx, format!("  {}", when_mined(i, p.blocks))));
        }
        lines.push(Line::from(spans));
    }
    put(frame, area, block, lines);
}

/// The projected blocks in columns: range, median, size and fees, then the block itself in its
/// median's colour, as tall as it is full, and when it would be mined.
fn projected_columns(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
    let block = widgets::panel_with_hints(
        "Projected blocks",
        ctx.theme.accent.mempool,
        &[("", "sat/vB · from the fee-rate diagram")],
        &ctx.styles,
        ctx.symbols,
    );
    let inner = block.inner(area);
    let projected = projected_blocks(ctx, (usize::from(inner.width) / COLUMN_WIDE).max(1));
    if projected.is_empty() {
        put(frame, area, block, no_blocks(ctx));
        return;
    }
    let shown = projected.len();
    let row = |cells: &dyn Fn(usize, &Projected) -> Vec<Span<'static>>| {
        let mut spans = Vec::new();
        for (i, p) in projected.iter().take(shown).enumerate() {
            let cell = cells(i, p);
            let width: usize = cell.iter().map(Span::width).sum();
            spans.extend(cell);
            spans.push(v(" ".repeat(COLUMN_WIDE.saturating_sub(width))));
        }
        Line::from(spans)
    };
    let mut lines = vec![
        row(&|i, _| vec![block_name(ctx, i)]),
        Line::raw(""),
        row(&|_, p| vec![v(format!("{}–{}", block_rate(p.min_rate), block_rate(p.max_rate)))]),
        row(&|_, p| vec![l(ctx, "median "), v(block_rate(p.median_rate))]),
        row(&|_, p| vec![v(format!("{:.3}", p.fees)), l(ctx, " BTC")]),
        Line::raw(""),
    ];
    // The rows left for the blocks, two at least; a block fills them as it is full.
    let tall = usize::from(inner.height).saturating_sub(lines.len() + 1).max(2);
    let filled = |p: &Projected| (tall as f64 * p.weight as f64 / BLOCK_WEIGHT as f64).ceil().clamp(1.0, tall as f64);
    for level in (1..=tall).rev() {
        lines.push(row(&|_, p| {
            if filled(p) >= level as f64 {
                vec![Span::styled("█".repeat(COLUMN_WIDE - 3), fg(ctx.theme.fee_rate(p.median_rate)))]
            } else {
                Vec::new()
            }
        }));
    }
    lines.push(row(&|i, p| vec![l(ctx, when_mined(i, p.blocks))]));
    put(frame, area, block, lines);
}

/// The next block as `getblocktemplate` proposes it (3b): its size and fee range, then a grid of
/// its virtual bytes, best fee rate first, each cell coloured by the fee rate there.
fn template(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
    let block = widgets::panel("Next block template", ctx.theme.accent.mempool, &ctx.styles, ctx.symbols);
    let inner = block.inner(area);
    let Some(t) = ctx.app.overview.as_ref().and_then(|o| o.template.as_ref()) else {
        put(frame, area, block, waiting(ctx, "the block template"));
        return;
    };
    let low = t.transactions.iter().map(|tx| tx.fee_rate).fold(f64::INFINITY, f64::min);
    let high = t.transactions.iter().map(|tx| tx.fee_rate).fold(0.0, f64::max);
    let mut first = vec![
        v(format::count(t.transactions.len() as u64)),
        l(ctx, " tx"),
        dot(ctx),
        v(format!("{:.3}", t.vbytes as f64 / 1e6)),
        l(ctx, " MvB"),
    ];
    if low.is_finite() {
        first.extend([dot(ctx), v(format!("{}–{}", rate(low), rate(high))), l(ctx, " sat/vB")]);
    }
    let mut lines = vec![Line::from(first), Line::raw("")];
    let grid_rows = usize::from(inner.height).saturating_sub(4);
    if grid_rows > 0 {
        lines.extend(grid(ctx, t, usize::from(inner.width), grid_rows));
        lines.push(Line::raw(""));
    }
    lines.push(fee_legend(ctx));
    put(frame, area, block, lines);
}

/// The template as `rows` rows of `width` cells, each cell an equal share of a block's virtual
/// bytes, coloured by the fee rate of the transaction at its middle; cells past the template's end
/// are left empty.
fn grid(ctx: &Ctx<'_>, t: &BlockProjection, width: usize, rows: usize) -> Vec<Line<'static>> {
    let mut sorted: Vec<(f64, u64)> = t.transactions.iter().map(|tx| (tx.fee_rate, tx.vbytes)).collect();
    sorted.sort_by(|a, b| b.0.total_cmp(&a.0));
    let cells = width * rows;
    let per_cell = BLOCK_CAPACITY_VBYTES.max(t.vbytes) as f64 / cells.max(1) as f64;
    let mut txs = sorted.iter();
    let mut current = txs.next();
    let mut end = current.map_or(0.0, |&(_, vbytes)| vbytes as f64);
    let mut colors = Vec::with_capacity(cells);
    for cell in 0..cells {
        let middle = (cell as f64 + 0.5) * per_cell;
        while current.is_some() && middle >= end {
            current = txs.next();
            end += current.map_or(0.0, |&(_, vbytes)| vbytes as f64);
        }
        colors.push(current.map(|&(fee_rate, _)| ctx.theme.fee_rate(fee_rate)));
    }
    colors
        .chunks(width.max(1))
        .map(|row| {
            let mut spans: Vec<Span<'static>> = Vec::new();
            let mut run = String::new();
            let mut run_color = row.first().copied().flatten();
            for &color in row {
                if color != run_color {
                    spans.push(cells_span(&run, run_color));
                    run.clear();
                    run_color = color;
                }
                run.push(if color.is_some() { '█' } else { ' ' });
            }
            spans.push(cells_span(&run, run_color));
            Line::from(spans)
        })
        .collect()
}

/// A run of grid cells in one colour, or empty.
fn cells_span(text: &str, color: Option<TermColor>) -> Span<'static> {
    match color {
        Some(color) => Span::styled(text.to_owned(), fg(color)),
        None => Span::raw(text.to_owned()),
    }
}
