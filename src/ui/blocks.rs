//! The Blocks screen: the difficulty epoch, the block intervals and the halving, and the
//! recent blocks' table.
//!
//! The layout follows the window's size:
//!
//! - **wide** (160 columns and more, 18 rows and more): the difficulty epoch beside the block
//!   intervals and the halving, then the table with every column;
//! - **narrower**: the epoch in a few lines, the halving among them, then the table. Its columns go
//!   in order of removal: reward, UTXO change, inputs and outputs, SegWit share, hash;
//!   then the three fee-rate percentiles share one column, and in the narrowest windows the fullness,
//!   the size, the interval, the maximum fee rate, the fees and the percentiles go too. Once every
//!   column and the miners' names show, the hash takes the columns left, up to all of it.
//!
//! The table shows as many blocks as fit, newest first, from the 144 the collector holds.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::app::App;
use super::common::{Ctx, dot, kv, l, none, put, rows, si, v};
use super::layout::{self, Width};
use super::theme::Theme;
use super::widgets::{self, Direction, Symbols};
use crate::model::blocks::{RECENT, Summary};
use crate::model::chain::{self, EPOCH_BLOCKS};
use crate::{format, sanitize, time};

/// The height of the top row in the wide layout.
const TOP_WIDE: u16 = 10;
/// The height of the epoch panel in narrower layouts.
const EPOCH: u16 = 6;
/// The fewest rows the table gets: a heading and two blocks.
const TABLE: u16 = 5;
/// The narrowest the miner's column gets.
const MINER: usize = 10;
/// The miner's column wide enough for the pools' names, as in "Binance Pool" or "Carbon Negative".
const MINER_FULL: usize = 16;

/// Draws the Blocks screen into `area`.
pub fn draw(frame: &mut Frame<'_>, area: Rect, app: &App, theme: &Theme, symbols: Symbols, now: u64) {
    let ctx = Ctx { app, theme, styles: theme.styles(), symbols, now };
    let wide = layout::classes(area.width, area.height).0 == Width::Wide && area.height >= TOP_WIDE + TABLE + 3;
    let top = if wide { TOP_WIDE } else { EPOCH };
    if area.height < top + TABLE {
        table(frame, area, &ctx);
        return;
    }
    let parts = rows(area, &[top, area.height - top]);
    let [upper, lower] = parts[..] else { return };
    if wide {
        let halves = Layout::horizontal([Constraint::Ratio(1, 2); 2]).split(upper);
        if let [left, right] = halves[..] {
            epoch_wide(frame, left, &ctx);
            intervals(frame, right, &ctx);
        }
    } else {
        epoch(frame, upper, &ctx);
    }
    table(frame, lower, &ctx);
}

// --- Helpers ----------------------------------------------------------------------------------------

/// The recent blocks, newest first.
fn recent<'a>(ctx: &Ctx<'a>) -> &'a [Summary] {
    ctx.app.overview.as_ref().map_or(&[], |o| o.blocks.blocks())
}

/// The tip's height.
fn tip(ctx: &Ctx<'_>) -> Option<u64> {
    ctx.app.overview.as_ref()?.chain.as_ref().map(|c| c.blocks)
}

/// A hash rate with its unit: `~1.06 ZH/s`.
fn hashrate(hashes_per_second: f64) -> String {
    for (scale, unit) in [(1e21, "ZH/s"), (1e18, "EH/s"), (1e15, "PH/s"), (1e12, "TH/s"), (1e9, "GH/s")] {
        if hashes_per_second >= scale {
            return format!("~{:.2} {unit}", hashes_per_second / scale);
        }
    }
    format!("~{} H/s", si(hashes_per_second))
}

/// A change as a signed percentage: `+2.4%`.
fn percent(change: f64) -> String {
    format!("{:+.1}%", change * 100.0)
}

/// The first `n` characters of `text`.
fn first(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

/// The last `n` characters of `text`.
fn last(text: &str, n: usize) -> String {
    let count = text.chars().count();
    text.chars().skip(count.saturating_sub(n)).collect()
}

/// The time between blocks at the epoch's pace: ten minutes over one plus the expected change.
fn pace(change: f64) -> f64 {
    chain::BLOCK_SECONDS as f64 / (1.0 + change).max(0.25)
}

/// The share of the reward the fees made over `blocks`, as a percentage.
fn fee_share(blocks: &[Summary]) -> Option<f64> {
    let fees: u64 = blocks.iter().map(|b| b.stats.totalfee).fold(0, u64::saturating_add);
    let subsidy: u64 = blocks.iter().map(|b| b.stats.subsidy).fold(0, u64::saturating_add);
    let reward = fees.saturating_add(subsidy);
    (reward > 0).then(|| fees as f64 / reward as f64 * 100.0)
}

/// The progress through the epoch as a meter `width` long, with its percentage.
fn progress(ctx: &Ctx<'_>, done: u64, width: usize) -> Vec<Span<'static>> {
    let fraction = done as f64 / EPOCH_BLOCKS as f64;
    let mut spans = widgets::meter(fraction, width, &ctx.theme.usage, ctx.theme.faint, ctx.symbols);
    spans.push(v(format!("  {:.0}%", fraction * 100.0)));
    spans
}

/// The panel's line while the node hasn't answered yet.
fn waiting(ctx: &Ctx<'_>) -> Vec<Line<'static>> {
    vec![Line::styled("Waiting for the node…", ctx.styles.faint)]
}

// --- Panels -----------------------------------------------------------------------------------------

/// The difficulty epoch in a few lines, with the halving (4a); shorter lines under 80 columns.
fn epoch(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
    let block = widgets::panel("Difficulty epoch", ctx.theme.accent.chain, &ctx.styles, ctx.symbols);
    let inner = usize::from(block.inner(area).width);
    let overview = ctx.app.overview.as_deref();
    let (Some(e), Some(height)) = (overview.and_then(|o| o.epoch), tip(ctx)) else {
        put(frame, area, block, waiting(ctx));
        return;
    };
    let short = inner < 76;
    let label = if short {
        format!("{} of 2,016 ", format::count(e.blocks_done))
    } else {
        format!("Block {} of 2,016  ", format::count(e.blocks_done))
    };
    let meter = inner.saturating_sub(label.chars().count() + 6);
    let mut top = vec![v(label)];
    top.extend(progress(ctx, e.blocks_done, meter));
    let mut lines = vec![Line::from(top)];
    let change = e.change.map_or_else(|| none(ctx), |c| v(percent(c)));
    let mut retarget =
        vec![l(ctx, "Change "), change, dot(ctx), l(ctx, "retarget in "), v(format::count(e.blocks_left))];
    if !short {
        retarget.extend([l(ctx, " blocks, "), v(format!("~{}", time::date(e.retarget_at)))]);
    }
    lines.push(Line::from(retarget));
    let mut network = Vec::new();
    if let Some(m) = overview.and_then(|o| o.mining.as_ref()) {
        network.extend([l(ctx, "Hashrate "), v(hashrate(m.networkhashps))]);
        if !short {
            network.extend([dot(ctx), l(ctx, "difficulty "), v(si(m.difficulty))]);
        }
    }
    if let (Some(c), false) = (e.change, short) {
        network.extend([dot(ctx), l(ctx, "avg interval "), v(format::duration(pace(c)))]);
    }
    lines.push(Line::from(network));
    if let Some(h) = chain::next_halving(height, ctx.now) {
        let mut halving = vec![l(ctx, "Halving in "), v(format::count(h.blocks_left)), l(ctx, " blocks")];
        if !short {
            halving.extend([v(format!(", ~{}", first(&time::date(h.expected_at), 7))), dot(ctx)]);
            halving.extend([l(ctx, "subsidy "), v(format!("{} BTC", chain::subsidy(height) as f64 / 1e8))]);
        }
        lines.push(Line::from(halving));
    }
    put(frame, area, block, lines);
}

/// The difficulty epoch at 160 columns (4b).
fn epoch_wide(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
    let block = widgets::panel("Difficulty epoch", ctx.theme.accent.chain, &ctx.styles, ctx.symbols);
    let inner = usize::from(block.inner(area).width);
    let overview = ctx.app.overview.as_deref();
    let Some(e) = overview.and_then(|o| o.epoch) else {
        put(frame, area, block, waiting(ctx));
        return;
    };
    let label = 19;
    let mut lines = vec![
        Line::from(vec![
            l(ctx, "Epoch "),
            v(format::count(e.start / EPOCH_BLOCKS)),
            dot(ctx),
            l(ctx, "block "),
            v(format::count(e.blocks_done)),
            l(ctx, " of 2,016"),
        ]),
        Line::from(progress(ctx, e.blocks_done, inner.saturating_sub(16))),
        Line::raw(""),
    ];
    let change = match e.change {
        Some(c) => {
            vec![v(percent(c)), l(ctx, format!("  (blocks arrive every {} on average)", format::duration(pace(c))))]
        }
        None => vec![none(ctx)],
    };
    lines.push(kv(ctx, "Estimated change", label, change));
    let clock = first(&time::clock(e.retarget_at), 5);
    lines.push(kv(
        ctx,
        "Retarget",
        label,
        vec![
            l(ctx, "in "),
            v(format::count(e.blocks_left)),
            l(ctx, " blocks, "),
            v(format!("~{} {clock}", time::date(e.retarget_at))),
        ],
    ));
    if let Some(m) = overview.and_then(|o| o.mining.as_ref()) {
        let mut difficulty = vec![v(si(m.difficulty))];
        if let Some(c) = e.change {
            difficulty.extend([l(ctx, "  →  "), v(format!("~{}", si(m.difficulty * (1.0 + c))))]);
        }
        lines.push(kv(ctx, "Difficulty", label, difficulty));
        lines.push(kv(
            ctx,
            "Hashrate",
            label,
            vec![v(hashrate(m.networkhashps)), l(ctx, ", estimated from the last 120 blocks")],
        ));
    }
    put(frame, area, block, lines);
}

/// The intervals between the recent blocks as a graph, then the halving and the fees' share (4b).
fn intervals(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
    let block = widgets::panel("Block intervals and halving", ctx.theme.accent.chain, &ctx.styles, ctx.symbols);
    let inner = usize::from(block.inner(area).width);
    let blocks = recent(ctx);
    let label = 15;
    // Oldest first, so the newest is on the right; a block timed before its parent counts as zero.
    let gaps: Vec<f64> = blocks
        .windows(2)
        .rev()
        .filter_map(|pair| match pair {
            [child, parent] => Some(child.stats.time.saturating_sub(parent.stats.time) as f64),
            _ => None,
        })
        .collect();
    let shown = gaps.get(gaps.len().saturating_sub(inner * 2)..).unwrap_or_default();
    let top = shown.iter().copied().fold(0.0, f64::max);
    let mut lines = vec![Line::from(l(
        ctx,
        format!("Interval of the last {} blocks (taller = longer)", format::count(shown.len() as u64)),
    ))];
    let scaled: Vec<f64> = shown.iter().map(|gap| if top > 0.0 { gap / top } else { 0.0 }).collect();
    lines.extend(widgets::graph(&scaled, inner, 2, &ctx.theme.usage, Direction::Up, ctx.symbols));
    lines.push(Line::raw(""));
    if let Some(height) = tip(ctx)
        && let Some(h) = chain::next_halving(height, ctx.now)
    {
        lines.push(kv(
            ctx,
            "Halving",
            label,
            vec![
                l(ctx, "in "),
                v(format::count(h.blocks_left)),
                l(ctx, " blocks, "),
                v(format!("~{}", first(&time::date(h.expected_at), 7))),
            ],
        ));
        let now = chain::subsidy(height) as f64 / 1e8;
        let next = chain::subsidy(h.height) as f64 / 1e8;
        lines.push(kv(ctx, "Subsidy", label, vec![v(format!("{now} BTC")), l(ctx, " → "), v(format!("{next} BTC"))]));
    }
    if let Some(share) = fee_share(blocks) {
        lines.push(kv(
            ctx,
            "Fees share",
            label,
            vec![v(format!("{share:.2}%")), l(ctx, format!(" of the reward over the last {} blocks", blocks.len()))],
        ));
    }
    put(frame, area, block, lines);
}

/// A block's cell: the block, its parent if held, and the time now.
type Cell = fn(&Summary, Option<&Summary>, u64) -> String;

/// A column of the table.
#[derive(Clone, Copy)]
struct Column {
    /// The heading.
    heading: &'static str,
    /// The width, the gap before it included.
    width: usize,
    /// When it goes as the window narrows: 0 never, then 1 first; the three percentiles at 6, when
    /// their merged column, [`MERGED`], takes their place, kept to the last.
    level: u8,
    /// Each block's cell.
    cell: Cell,
    /// Whether it is the hash's, which takes the columns left over and shows more of the hash.
    hash: bool,
}

/// A column other than the hash's.
const fn column(heading: &'static str, width: usize, level: u8, cell: Cell) -> Column {
    Column { heading, width, level, cell, hash: false }
}

/// The level of the merged percentiles' column.
const MERGED: u8 = u8::MAX;

/// The fee-rate percentile `i` (0 is p10, 2 p50, 4 p90) of `b`.
fn percentile(b: &Summary, i: usize) -> u64 {
    b.stats.feerate_percentiles.get(i).copied().unwrap_or(0)
}

/// Every column, in order, the miner apart.
const COLUMNS: &[Column] = {
    use column as c;
    &[
        c("Height", 8, 0, |b, _, _| format::count(b.stats.height)),
        Column {
            heading: "Hash",
            width: HASH,
            level: 5,
            cell: |b, _, _| format!("…{}", last(&sanitize::for_screen(&b.stats.blockhash), 6)),
            hash: true,
        },
        c("Age", 7, 0, |b, _, now| format::age(now.saturating_sub(b.stats.time) as f64)),
        c("Int", 5, 9, |b, p, _| {
            p.map_or_else(|| "–".to_owned(), |p| format::age(b.stats.time.saturating_sub(p.stats.time) as f64))
        }),
        c("Txs", 7, 0, |b, _, _| format::count(b.stats.txs)),
        c("MB", 6, 8, |b, _, _| format!("{:.2}", b.stats.total_size as f64 / 1e6)),
        c("Wt%", 5, 7, |b, _, _| format!("{:.0}", (b.stats.total_weight as f64 / 4e4).min(999.0))),
        c("SW%", 5, 4, |b, _, _| {
            format!("{:.0}", (b.stats.swtxs as f64 * 100.0 / b.stats.txs.saturating_sub(1).max(1) as f64).min(100.0))
        }),
        c("Ins", 8, 3, |b, _, _| format::count(b.stats.ins)),
        c("Outs", 8, 3, |b, _, _| format::count(b.stats.outs)),
        c("UTXO±", 8, 2, |b, _, _| {
            let n = b.stats.utxo_increase;
            format!("{}{}", if n >= 0 { "+" } else { "-" }, format::count(n.unsigned_abs()))
        }),
        c("p10", 6, 6, |b, _, _| percentile(b, 0).to_string()),
        c("p50", 6, 6, |b, _, _| percentile(b, 2).to_string()),
        c("p90", 6, 6, |b, _, _| percentile(b, 4).to_string()),
        c("p10/50/90", 11, MERGED, |b, _, _| format!("{}/{}/{}", percentile(b, 0), percentile(b, 2), percentile(b, 4))),
        c("Max", 6, 10, |b, _, _| b.stats.maxfeerate.to_string()),
        c("Fees", 8, 11, |b, _, _| format!("{:.4}", b.stats.totalfee as f64 / 1e8)),
        c("Reward", 8, 1, |b, _, _| format!("{:.4}", b.stats.subsidy.saturating_add(b.stats.totalfee) as f64 / 1e8)),
    ]
};

/// Whether a column of `level` shows once the levels up to `dropped` have gone. The merged
/// percentiles show once the three single ones (6) have gone, and go last.
fn keep(level: u8, dropped: u8) -> bool {
    match level {
        0 => true,
        MERGED => (6..LAST).contains(&dropped),
        _ => level > dropped,
    }
}

/// One past the last level that goes: the merged percentiles go then.
const LAST: u8 = 12;

/// The columns that fit in `width` beside the miner's: the optional ones go in the order of their
/// level.
fn fitting(width: usize) -> Vec<Column> {
    let fits = |dropped: u8| {
        let used: usize = COLUMNS.iter().filter(|c| keep(c.level, dropped)).map(|c| c.width).sum();
        used + 1 + MINER <= width
    };
    let dropped = (0..=LAST).find(|&dropped| fits(dropped)).unwrap_or(LAST);
    COLUMNS.iter().filter(|c| keep(c.level, dropped)).copied().collect()
}

/// The hash column's width, its gap included, where the columns are tight: its last six digits.
const HASH: usize = 10;
/// The widest the hash column gets, its gap included: the whole hash.
const HASH_FULL: usize = 1 + 64;

/// A block's hash in `width` columns, its gap included: whole where it fits, else its end after
/// an ellipsis.
fn hash_cell(hash: &str, width: usize) -> String {
    let hash = sanitize::for_screen(hash);
    let room = width.saturating_sub(1);
    if hash.chars().count() <= room { hash.into_owned() } else { format!("…{}", last(&hash, room.saturating_sub(1))) }
}

/// The recent blocks, newest first, with the columns that fit.
fn table(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
    table_with(frame, area, ctx, &[("", "sat/vB · BTC")]);
}

/// [`table`] with these hints in its border: the overview's names the Blocks screen.
pub(super) fn table_with(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>, hints: &[(&str, &str)]) {
    let block = widgets::panel_with_hints("Recent blocks", ctx.theme.accent.chain, hints, &ctx.styles, ctx.symbols);
    let inner = block.inner(area);
    let blocks = recent(ctx);
    if blocks.is_empty() {
        put(frame, area, block, waiting(ctx));
        return;
    }
    let width = usize::from(inner.width);
    let mut columns = fitting(width);
    // Once the miners' names show whole, the hash takes the columns left, up to all of it.
    let spare = width.saturating_sub(columns.iter().map(|c| c.width).sum::<usize>() + 1 + MINER_FULL);
    let hash = columns.iter_mut().find(|c| c.hash).map(|c| {
        c.width = (c.width + spare).min(HASH_FULL);
        c.width
    });
    let used: usize = columns.iter().map(|c| c.width).sum();
    let miner = width.saturating_sub(used + 1);
    let mut heading: String = columns.iter().map(|c| format!("{:>w$}", c.heading, w = c.width)).collect();
    heading.push_str(&format!(" {:<miner$}", "Miner"));
    let mut lines = vec![Line::styled(heading, ctx.styles.label)];
    let rows = usize::from(inner.height).saturating_sub(1);
    for (i, b) in blocks.iter().take(rows).enumerate() {
        let parent = blocks.get(i + 1);
        let mut text: String = columns
            .iter()
            .map(|c| {
                let cell = if c.hash && hash > Some(HASH) {
                    hash_cell(&b.stats.blockhash, c.width)
                } else {
                    (c.cell)(b, parent, ctx.now)
                };
                format!("{cell:>w$}", w = c.width)
            })
            .collect();
        text.push(' ');
        let name = if b.miner.is_empty() { "–".to_owned() } else { sanitize::for_screen(&b.miner).into_owned() };
        let name = first(&name, miner);
        lines.push(Line::from(vec![v(text), Span::styled(name, Style::new().fg(ctx.theme.miner.into()))]));
    }
    if blocks.len() < rows && blocks.len() < RECENT {
        lines.push(Line::styled("Reading older blocks…", ctx.styles.faint));
    }
    frame.render_widget(block, area);
    frame.render_widget(Paragraph::new(lines), inner);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The headings of the columns that fit in `width`.
    fn names(width: usize) -> Vec<&'static str> {
        fitting(width).iter().map(|c| c.heading).collect()
    }

    /// Columns go in the removal order: reward first, the hash last of the optional ones, then the
    /// percentiles merge; the narrowest keep the essentials, always with room for the miner.
    #[test]
    fn removal_order() {
        let wide = names(156);
        assert!(wide.contains(&"Reward") && wide.contains(&"p10") && !wide.contains(&"p10/50/90"), "{wide:?}");
        let narrow = names(76);
        assert!(!narrow.contains(&"Hash") && !narrow.contains(&"p10") && narrow.contains(&"p10/50/90"), "{narrow:?}");
        assert!(narrow.contains(&"Max") && narrow.contains(&"Fees"), "{narrow:?}");
        let compact = names(36);
        assert!(["Height", "Age", "Txs"].iter().all(|h| compact.contains(h)), "{compact:?}");
        for width in [36, 55, 76, 96, 116, 156, 236] {
            let used: usize = fitting(width).iter().map(|c| c.width).sum();
            assert!(used + 1 + MINER <= width, "{width}: {used}");
        }
    }

    /// A hash whole where it fits, else its end after an ellipsis.
    #[test]
    fn hashes() {
        let hash = "00000000000000000002a7c4c1e48d76c5a37902165a270156b7a8d72728a054";
        assert_eq!(hash_cell(hash, HASH_FULL), hash);
        assert_eq!(hash_cell(hash, 10), "…2728a054");
        assert_eq!(hash_cell(hash, 2), "…");
    }

    /// Hash rates and changes, written short.
    #[test]
    fn numbers() {
        assert_eq!(hashrate(1.06e21), "~1.06 ZH/s");
        assert_eq!(hashrate(6.5e20), "~650.00 EH/s");
        assert_eq!(percent(0.024), "+2.4%");
        assert_eq!(percent(-0.031), "-3.1%");
        assert!((pace(0.0) - 600.0).abs() < 1e-9);
        assert_eq!(last("abcdef0123", 6), "ef0123");
    }
}
