//! What the screens' panels share: the drawing context, layout splits, and the small helpers that
//! format values and lines the same way on every screen.

use std::borrow::Borrow;
use std::cell::RefCell;
use std::rc::Rc;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};

use super::app::{App, WidthKey};
use super::layout;
use super::term::color::TermColor;
use super::theme::{Styles, Theme};
use super::widgets::Symbols;
use crate::model::history::History;

/// Everything a panel needs to draw itself.
pub(super) struct Ctx<'a> {
    /// The state.
    pub(super) app: &'a App,
    /// The theme.
    pub(super) theme: &'a Theme,
    /// Its text styles.
    pub(super) styles: Styles,
    /// The graph symbols.
    pub(super) symbols: Symbols,
    /// Seconds since 1970 now.
    pub(super) now: u64,
}

/// Splits `area` into rows of these heights.
pub(super) fn rows(area: Rect, heights: &[u16]) -> Vec<Rect> {
    Layout::vertical(heights.iter().map(|&h| Constraint::Length(h))).split(area).to_vec()
}

/// The last `count` points of `history` at the interval, or at `every` intervals for readings made
/// that often (the peers, every two): the graph's scale follows the interval, and the history is
/// placed on it by the time of each reading.
pub(super) fn points(ctx: &Ctx<'_>, history: &History, every: u32, count: usize) -> Vec<f64> {
    history.series(ctx.app.interval.as_secs_f64() * f64::from(every), count, ctx.app.clock)
}

/// Splits `area` into `n` columns of equal width, the spare columns going to the last ones.
pub(super) fn columns(area: Rect, n: u32) -> Vec<Rect> {
    Layout::horizontal((0..n).map(|_| Constraint::Ratio(1, n))).split(area).to_vec()
}

/// The columns a panel's border and padding take across: one of each on either side.
pub(super) const FRAME: u16 = 4;

/// The columns `line` takes without the blanks at its end.
pub(super) fn content_width(line: &Line<'_>) -> usize {
    let trailing: usize = line
        .spans
        .iter()
        .rev()
        .map(|span| span.content.chars().rev().take_while(|&c| c == ' ').count())
        .zip(line.spans.iter().rev())
        .scan(true, |all_blank, (blanks, span)| {
            if !*all_blank {
                return None;
            }
            *all_blank = blanks == span.content.chars().count();
            Some(blanks)
        })
        .sum();
    line.width().saturating_sub(trailing)
}

/// The fewest cells a meter, bar or graph keeps when a panel is measured: fewer say little.
const GRAPHIC_LEAST: usize = 8;

/// The tokens of `lines`, in order: each word that holds a letter or a digit, and each run of
/// other symbols, such as a meter, a bar or a graph, as its length.
fn tokens(lines: &[Line<'_>]) -> Vec<Result<String, usize>> {
    let mut tokens = Vec::new();
    for line in lines {
        let text: String = line.spans.iter().map(|span| span.content.as_ref()).collect();
        tokens.extend(text.split_whitespace().map(|token| {
            if token.chars().any(char::is_alphanumeric) { Ok(token.to_owned()) } else { Err(token.chars().count()) }
        }));
    }
    tokens
}

/// The narrowest width from `least` to `most` at which the lines `build` makes for it show all of
/// their content: every word they show at `most`, every meter, bar and graph with at least
/// [`GRAPHIC_LEAST`] cells or all it has at `most`, and no line wider than the width. Panels cut,
/// shorten or leave out what doesn't fit, or are clipped by their border, and all of these grow
/// back as the width does, so the narrowest is found by halving.
pub(super) fn natural_width<L: Borrow<Vec<Line<'static>>>>(
    least: usize,
    most: usize,
    build: impl Fn(usize) -> L,
) -> usize {
    let all = tokens(build(most).borrow());
    let shows_all = |width: usize| shows_all(&build, &all, width);
    let (mut low, mut high) = (least.min(most), most);
    while low < high {
        let middle = low + (high - low) / 2;
        if shows_all(middle) { high = middle } else { low = middle + 1 }
    }
    high
}

/// Whether the lines `build` makes for `width` show all of `all`, the tokens of the widest lines:
/// every word, every meter, bar and graph with at least [`GRAPHIC_LEAST`] cells or all it has, and
/// no line wider than `width`.
fn shows_all<L: Borrow<Vec<Line<'static>>>>(
    build: &impl Fn(usize) -> L,
    all: &[Result<String, usize>],
    width: usize,
) -> bool {
    let built = build(width);
    let lines: &Vec<Line<'static>> = built.borrow();
    let shown = tokens(lines);
    lines.iter().all(|line| content_width(line) <= width)
        && shown.len() == all.len()
        && shown.iter().zip(all).all(|pair| match pair {
            (Ok(word), Ok(whole)) => word == whole,
            (Err(cells), Err(whole)) => *cells >= (*whole).min(GRAPHIC_LEAST),
            _ => false,
        })
}

/// The most columns the panel `key` has needed since the window last changed size, if measured.
pub(super) fn kept_width(ctx: &Ctx<'_>, key: WidthKey) -> Option<u16> {
    ctx.app.view.widths.borrow().iter().find(|(name, _)| *name == key).map(|&(_, width)| width)
}

/// The columns, `frame` included, at which the panel `key`'s lines show all they hold, at most
/// `most`, or the most it has needed since the window last changed size, whichever is wider.
/// While the width kept still shows everything, as it does at almost every frame, only that width
/// is built; otherwise the narrowest is searched for again.
pub(super) fn steady_natural<L: Borrow<Vec<Line<'static>>>>(
    ctx: &Ctx<'_>,
    key: WidthKey,
    frame: u16,
    most: u16,
    build: impl Fn(usize) -> L,
) -> u16 {
    let inner_most = usize::from(most.saturating_sub(frame));
    let inner = match kept_width(ctx, key).map(|width| usize::from(width.saturating_sub(frame))) {
        Some(inner) if inner <= inner_most && shows_all(&build, &tokens(build(inner_most).borrow()), inner) => inner,
        _ => natural_width(1, inner_most, &build),
    };
    steady(ctx, key, u16::try_from(inner).unwrap_or(u16::MAX).saturating_add(frame)).min(most)
}

/// One panel's lines by width, each built once: measuring a panel builds it at a few widths, and
/// drawing it often wants one of those again.
pub(super) struct Builds<F> {
    /// Builds the lines for a width.
    build: F,
    /// What has been built, by width.
    made: RefCell<Vec<(usize, Rc<Vec<Line<'static>>>)>>,
}

impl<F: Fn(usize) -> Vec<Line<'static>>> Builds<F> {
    /// None built yet.
    pub(super) fn new(build: F) -> Self {
        Self { build, made: RefCell::new(Vec::new()) }
    }

    /// The lines for `width`, built the first time.
    pub(super) fn at(&self, width: usize) -> Rc<Vec<Line<'static>>> {
        if let Some((_, lines)) = self.made.borrow().iter().find(|(made, _)| *made == width) {
            return Rc::clone(lines);
        }
        let lines = Rc::new((self.build)(width));
        self.made.borrow_mut().push((width, Rc::clone(&lines)));
        lines
    }

    /// The lines for `width`, to keep: those built before if there are, without a copy.
    pub(super) fn into_lines(self, width: usize) -> Vec<Line<'static>> {
        match self.made.into_inner().into_iter().find(|(made, _)| *made == width) {
            Some((_, lines)) => Rc::unwrap_or_clone(lines),
            None => (self.build)(width),
        }
    }
}

/// `width`, or the most the panel `key` has needed since the window last changed size, whichever
/// is wider: a panel grows when a value needs more columns, and keeps them, so its border
/// doesn't move back and forth as values change by a character.
pub(super) fn steady(ctx: &Ctx<'_>, key: WidthKey, width: u16) -> u16 {
    let mut widths = ctx.app.view.widths.borrow_mut();
    match widths.iter_mut().find(|(name, _)| *name == key) {
        Some((_, most)) => {
            *most = (*most).max(width);
            *most
        }
        None => {
            widths.push((key, width));
            width
        }
    }
}

/// The text style for `color`.
pub(super) fn fg(color: TermColor) -> Style {
    Style::new().fg(color.into())
}

/// `lines` in `block`, centred vertically, cut to the rows there are.
pub(super) fn put(frame: &mut Frame<'_>, area: Rect, block: Block<'_>, lines: Vec<Line<'static>>) {
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let rows = usize::from(inner.height);
    let counted = layout::counted_lines(&lines, |line| line.width() == 0).min(rows);
    let mut shown = vec![Line::raw(""); layout::centre(counted, rows)];
    shown.extend(lines.into_iter().take(counted));
    frame.render_widget(Paragraph::new(shown), inner);
}

/// A label padded to `width`, dimmed, then `spans`.
pub(super) fn kv(ctx: &Ctx<'_>, label: &str, width: usize, spans: Vec<Span<'static>>) -> Line<'static> {
    let mut all = vec![Span::styled(format!("{label:<width$}"), ctx.styles.label)];
    all.extend(spans);
    Line::from(all)
}

/// A value.
pub(super) fn v(text: impl Into<String>) -> Span<'static> {
    Span::raw(text.into())
}

/// A dimmed unit or label.
pub(super) fn l(ctx: &Ctx<'_>, text: impl Into<String>) -> Span<'static> {
    Span::styled(text.into(), ctx.styles.label)
}

/// The faint separator.
pub(super) fn dot(ctx: &Ctx<'_>) -> Span<'static> {
    Span::styled(" · ", ctx.styles.faint)
}

/// A missing value.
pub(super) fn none(ctx: &Ctx<'_>) -> Span<'static> {
    Span::styled("–", ctx.styles.faint)
}

/// `text` padded or cut to exactly `width` columns; nothing at all in none.
pub(super) fn fit(text: &str, width: usize) -> String {
    let count = text.chars().count();
    if width == 0 {
        String::new()
    } else if count > width {
        let mut cut: String = text.chars().take(width.saturating_sub(1)).collect();
        cut.push('…');
        cut
    } else {
        format!("{text}{}", " ".repeat(width - count))
    }
}

/// A network's name as the screens write it: `IPv4`, `IPv6`, `onion`, `I2P`, `CJDNS`.
pub(super) fn network_name(name: &str) -> String {
    match name {
        "ipv4" => "IPv4".to_owned(),
        "ipv6" => "IPv6".to_owned(),
        "i2p" => "I2P".to_owned(),
        "cjdns" => "CJDNS".to_owned(),
        "not_publicly_routable" => "local".to_owned(),
        other => crate::sanitize::for_screen(other).into_owned(),
    }
}

/// A network's colour.
pub(super) fn network_color(ctx: &Ctx<'_>, name: &str) -> TermColor {
    match name {
        "onion" => ctx.theme.networks.onion,
        "i2p" => ctx.theme.networks.i2p,
        "ipv6" => ctx.theme.networks.ipv6,
        "cjdns" => ctx.theme.networks.cjdns,
        _ => ctx.theme.networks.ipv4,
    }
}

/// A difficulty or hash rate with an SI prefix: `148.2 T`.
pub(super) fn si(value: f64) -> String {
    for (scale, unit) in [(1e18, "E"), (1e15, "P"), (1e12, "T"), (1e9, "G"), (1e6, "M"), (1e3, "k")] {
        if value >= scale {
            return format!("{:.1} {unit}", value / scale);
        }
    }
    format!("{value:.0}")
}

/// Gigabytes with one decimal, as the narrow memory rows show them: `3.1`.
pub(super) fn gib(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / 1024.0 / 1024.0 / 1024.0)
}

/// A fee rate: one decimal under 10 sat/vB, none from there.
pub(super) fn rate(sat_per_vbyte: f64) -> String {
    if sat_per_vbyte < 10.0 { format!("{sat_per_vbyte:.1}") } else { format!("{sat_per_vbyte:.0}") }
}

/// A projected block's fee rate as mempool.space writes it: two decimals under 10 sat/vB, where
/// blocks differ by hundredths, none from there.
pub(super) fn block_rate(sat_per_vbyte: f64) -> String {
    if sat_per_vbyte < 10.0 { format!("{sat_per_vbyte:.2}") } else { format!("{sat_per_vbyte:.0}") }
}

/// When the projected block at `index` would be mined, at ten minutes a block (`~10 min`, `~1 h`,
/// `~1 h 10 min`), or for the last of a series, which holds the rest of the mempool, how many
/// blocks it is (`14 blocks`).
pub(super) fn when_mined(index: usize, blocks: u64) -> String {
    if blocks > 1 {
        return format!("{blocks} blocks");
    }
    let minutes = (index + 1) * 10;
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("~{m} min"),
        (h, 0) => format!("~{h} h"),
        (h, m) => format!("~{h} h {m} min"),
    }
}

/// A fraction 0–1 as `0.0`–`1.0` for a meter, or 0 when unknown.
pub(super) fn share(part: u64, whole: u64) -> f64 {
    if whole == 0 { 0.0 } else { part as f64 / whole as f64 }
}

/// A logarithmic scale for rates in bytes a second, from a fixed floor to a top that grows tenfold
/// at a time only when a rate shown goes past it. A burst then neither flattens the rest of a
/// graph to nothing nor moves the scale: the same rate keeps its height.
#[derive(Clone, Copy, Debug)]
pub(super) struct RateScale {
    /// The rate at the baseline.
    floor: f64,
    /// The rate at the top, before a higher one raises it.
    top: f64,
}

/// The node's traffic: 1 kB/s to 10 MB/s.
pub(super) const NODE_TRAFFIC: RateScale = RateScale { floor: 1e3, top: 1e7 };

/// One peer's traffic, which is mostly below 1 kB/s: 100 B/s to 10 MB/s.
pub(super) const PEER_TRAFFIC: RateScale = RateScale { floor: 1e2, top: 1e7 };

/// The disk's reads and writes, which a drive does by the hundred MB/s: 1 kB/s to 1 GB/s.
pub(super) const DISK: RateScale = RateScale { floor: 1e3, top: 1e9 };

impl RateScale {
    /// `values` as fractions of a graph `rows` rows tall whose highest rate is `peak`. A rate above
    /// zero shows at least one dot, so a quiet link isn't drawn as a dead one; a gap stays a gap.
    pub(super) fn fractions(self, values: &[f64], peak: f64, rows: usize) -> Vec<f64> {
        let mut top = self.top;
        // Ends at the latest when `top` reaches infinity, which an infinite peak doesn't pass.
        while peak > top && top.is_finite() {
            top *= 10.0;
        }
        let span = (top / self.floor).log10();
        let least = 1.0 / f64::from(u32::try_from(rows.max(1).saturating_mul(4)).unwrap_or(u32::MAX));
        values
            .iter()
            .map(|&value| match value {
                value if value.is_nan() => value,
                value if value > 0.0 => ((value / self.floor).log10() / span).max(least),
                _ => 0.0,
            })
            .collect()
    }
}

/// `values` scaled to the range they cover, for the history of something that rarely nears zero,
/// where a graph from zero would be a flat block: the floor sits a fifth of the range below the
/// lowest value, so the lowest point still shows. When they are all the same, each is `flat`.
pub(super) fn ranged(values: &[f64], flat: f64) -> Vec<f64> {
    let low = values.iter().copied().fold(f64::INFINITY, f64::min);
    let high = values.iter().copied().fold(0.0, f64::max);
    let floor = (low - (high - low) / 5.0).max(0.0);
    if high > floor {
        values.iter().map(|value| (value - floor) / (high - floor)).collect()
    } else {
        vec![flat; values.len()]
    }
}

/// The legend of the fee-rate colours: `■ <2  ■ 2+  ■ 5+ … sat/vB`.
pub(super) fn fee_legend(ctx: &Ctx<'_>) -> Line<'static> {
    let mut legend = Vec::new();
    for (i, (bound, name)) in [(1.0, "<2"), (2.0, "2+"), (5.0, "5+"), (20.0, "20+"), (100.0, "100+"), (1000.0, "1000+")]
        .into_iter()
        .enumerate()
    {
        if i > 0 {
            legend.push(v("  "));
        }
        legend.extend([Span::styled("■ ", fg(ctx.theme.fee_rate(bound))), l(ctx, name)]);
    }
    legend.push(l(ctx, "  sat/vB"));
    Line::from(legend)
}

/// The fee estimates for 2, 3, 6 and 144 blocks as two lines.
pub(super) fn estimate_lines(ctx: &Ctx<'_>, label: &str, width: usize) -> Vec<Line<'static>> {
    let estimates = ctx.app.overview.as_ref().map_or([None; 4], |o| o.estimates);
    let value = |i: usize| estimates.get(i).copied().flatten().map_or(none(ctx), |e| v(rate(e)));
    vec![
        kv(
            ctx,
            label,
            width,
            vec![
                l(ctx, "2 blk "),
                value(0),
                dot(ctx),
                l(ctx, "3 blk "),
                value(1),
                l(ctx, if label == "Fees" { " sat/vB" } else { "" }),
            ],
        ),
        kv(ctx, "", width, vec![l(ctx, "6 blk "), value(2), dot(ctx), l(ctx, "1 day "), value(3), l(ctx, " sat/vB")]),
    ]
}

/// `values` spread over `count` points by linear interpolation when there are fewer, unchanged
/// otherwise; a single value fills them all.
pub(super) fn stretch(values: &[f64], count: usize) -> Vec<f64> {
    match values {
        [] => Vec::new(),
        [only] => vec![*only; count],
        _ if values.len() >= count => values.to_vec(),
        _ => {
            let last = (values.len() - 1) as f64;
            let steps = count.saturating_sub(1).max(1) as f64;
            (0..count)
                .map(|i| {
                    let position = i as f64 * last / steps;
                    let below = position.floor();
                    let fraction = position - below;
                    let at =
                        |p: f64| values.get(usize::try_from(whole(p)).unwrap_or(usize::MAX)).copied().unwrap_or(0.0);
                    at(below) * (1.0 - fraction) + at(position.ceil()) * fraction
                })
                .collect()
        }
    }
}

/// A count kept as a float, such as a history sample, back as a whole number.
pub(super) fn whole(value: f64) -> u64 {
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a positive, finite count of transactions, far below 2^53"
    )]
    let count = value.round() as u64;
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text fits exactly: padded, cut with an ellipsis, or nothing in no room.
    #[test]
    fn fitting() {
        assert_eq!(fit("ab", 4), "ab  ");
        assert_eq!(fit("abcdef", 4), "abc…");
        assert_eq!(fit("abc", 0), "");
        assert_eq!(fit("", 0), "");
    }

    /// Rates on a log scale: a burst leaves the quiet rates their height, a gap stays a gap, a
    /// trickle keeps a dot, and only a rate past the top raises it, tenfold.
    #[test]
    fn rate_scale() {
        let fractions =
            |values: &[f64], rows| NODE_TRAFFIC.fractions(values, values.iter().copied().fold(0.0, f64::max), rows);
        let quiet = fractions(&[30e3, 70e3], 14);
        let burst = fractions(&[30e3, 70e3, 2e6], 14);
        assert_eq!(quiet, burst.get(..2).unwrap());
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        assert!(close(burst[1], (70.0_f64).log10() / 4.0), "{burst:?}");
        assert!(close(fractions(&[1e7], 14)[0], 1.0));
        assert_eq!(fractions(&[0.0], 14), [0.0]);
        assert!(fractions(&[f64::NAN], 14)[0].is_nan());
        assert!(close(fractions(&[10.0], 14)[0], 1.0 / 56.0));
        assert!(close(fractions(&[10.0], 1)[0], 0.25));
        // 100 MB/s raises the top to 100 MB/s: a fifth of the way per tenfold.
        assert!(close(fractions(&[10e3, 1e8], 14)[0], 0.2));
        // An infinite rate ends the search for a top instead of hanging it.
        assert!(fractions(&[f64::INFINITY], 14)[0].is_finite());
    }

    /// Projected blocks: hundredths under 10 sat/vB, when they would be mined, and the rest.
    #[test]
    fn projected_cells() {
        assert_eq!(
            (block_rate(1.014), block_rate(9.996), block_rate(12.4)),
            ("1.01".into(), "10.00".into(), "12".into())
        );
        assert_eq!(
            (when_mined(0, 1), when_mined(5, 1), when_mined(6, 1)),
            ("~10 min".into(), "~1 h".into(), "~1 h 10 min".into())
        );
        assert_eq!(when_mined(7, 14), "14 blocks");
    }

    /// A panel's width: searched for once, then only the kept width built while the content fits
    /// it; content that needs more widens it, and content that needs less keeps it.
    #[test]
    fn steady_widths() {
        use std::cell::Cell;
        let app = App::default();
        let theme =
            Theme::new(&super::super::theme::Source::Terminal, super::super::term::Depth::C256, &Default::default());
        let ctx = Ctx { app: &app, theme: &theme, styles: theme.styles(), symbols: Symbols::Braille, now: 0 };
        let (text, builds) = (Cell::new("Height 900,018"), Cell::new(0));
        let build = |width: usize| {
            builds.set(builds.get() + 1);
            vec![Line::raw(fit(text.get(), width))]
        };
        const PANEL: WidthKey = WidthKey { screen: super::super::app::Screen::Mempool, panel: 0, full: true };
        // Searched for: 14 columns of text and 4 of frame.
        assert_eq!(steady_natural(&ctx, PANEL, 4, 100, build), 18);
        assert!(builds.get() > 2);
        // The same content: the widest and the kept width only.
        builds.set(0);
        assert_eq!(steady_natural(&ctx, PANEL, 4, 100, build), 18);
        assert_eq!(builds.get(), 2);
        // Longer content no longer fits the kept width: searched for again, and wider.
        text.set("Height 900,018 · in sync");
        assert_eq!(steady_natural(&ctx, PANEL, 4, 100, build), 28);
        // Shorter content keeps the width.
        text.set("Height 1");
        assert_eq!(steady_natural(&ctx, PANEL, 4, 100, build), 28);
        // Never wider than the row.
        text.set("Height 900,018 · in sync · verified 100.00% · 10 out · 6 in");
        assert_eq!(steady_natural(&ctx, PANEL, 4, 40, build), 40);
    }

    /// Each width is built once, and the lines taken at the end are those built, or built then.
    #[test]
    fn builds_once() {
        use std::cell::Cell;
        let count = Cell::new(0);
        let builds = Builds::new(|width: usize| {
            count.set(count.get() + 1);
            vec![Line::raw("x".repeat(width))]
        });
        assert_eq!(builds.at(3).len(), 1);
        assert_eq!(builds.at(3).first().map(Line::width), Some(3));
        assert_eq!(builds.at(5).first().map(Line::width), Some(5));
        assert_eq!(count.get(), 2);
        assert_eq!(builds.into_lines(5).first().map(Line::width), Some(5));
        assert_eq!(count.get(), 2);
        let builds = Builds::new(|width: usize| vec![Line::raw("y".repeat(width))]);
        assert_eq!(builds.into_lines(4).first().map(Line::width), Some(4));
    }

    /// Blanks at a line's end don't count, wherever they are among its spans.
    #[test]
    fn widths() {
        assert_eq!(content_width(&Line::from(vec![v("ab"), v("  ")])), 2);
        assert_eq!(content_width(&Line::from(vec![v("ab "), v("c  "), v(" ")])), 4);
        assert_eq!(content_width(&Line::from(vec![v("  ")])), 0);
        assert_eq!(content_width(&Line::raw("")), 0);
    }

    /// The narrowest width that shows every word, and none past the width.
    #[test]
    fn natural() {
        // A line that leaves out a column under 30, above a rule half as wide as the panel.
        let build = |width: usize| {
            let text = if width >= 30 { "Version 31.0 Limited" } else { "Version 31.0" };
            vec![Line::raw(fit(text, width.max(1))), Line::raw("─".repeat(width / 2))]
        };
        assert_eq!(natural_width(10, 200, build), 30);
        assert_eq!(natural_width(40, 200, build), 40);
        // Up to 20 columns the column never shows: the line needs 12, the rule 16 for its 8 cells.
        assert_eq!(natural_width(10, 20, build), 16);
        // A meter that takes any width keeps eight cells beside its text.
        let meter = |width: usize| vec![Line::from(vec![v("■".repeat(width.saturating_sub(5))), v(" 12%")])];
        assert_eq!(natural_width(1, 100, meter), 13);
        // One that is shorter at its widest keeps all of it.
        let short = |width: usize| vec![Line::from(vec![v("■".repeat(width.saturating_sub(5).min(3))), v(" 12%")])];
        assert_eq!(natural_width(1, 100, short), 8);
    }

    /// Fewer values than points are spread over them, the ends kept; more are left as they are.
    #[test]
    fn stretching() {
        assert!(stretch(&[], 8).is_empty());
        assert_eq!(stretch(&[3.0], 4), [3.0; 4]);
        assert_eq!(stretch(&[0.0, 1.0], 5), [0.0, 0.25, 0.5, 0.75, 1.0]);
        let many = [1.0, 2.0, 3.0, 4.0];
        assert_eq!(stretch(&many, 3), many);
        let spread = stretch(&[0.0, 10.0, 0.0], 9);
        assert_eq!((spread[0], spread[4], spread[8]), (0.0, 10.0, 0.0));
    }
}
