//! The graphic components every screen shares, in three symbol sets.
//!
//! - [`panel`]: a rounded border in the panel's accent, the title set into it as `─┐Title┌`;
//! - [`meter`]: a row of `■` coloured along its length, the empty part faint;
//! - [`bar`]: a horizontal bar with eighth-cell precision, for histograms drawn as rows;
//! - [`stacked_bar`]: one bar split into coloured parts, such as the mempool by fee band;
//! - [`sparkline`]: one cell per value, each in its own colour, also used as a small histogram;
//! - [`graph`]: a history graph several rows tall, coloured from the baseline outwards as btop
//!   does, growing up or hanging down so download and upload can be mirrored.
//!
//! Every colour comes from the caller, which takes it from the theme; nothing here names one.
//! Values are fractions from 0 to 1; anything else, NaN included, is clamped.
//!
//! The symbol sets, as in btop: **braille** (the default) packs 2×4 dots in a cell, so a graph shows
//! two values per cell at four levels per row; **block** uses quadrants, two values at two levels per
//! row; **tty** uses only ASCII plus the full block `█` and the light shade `░`, for fonts without the
//! others, such as the Linux console's. Every set shows two values per cell, so a graph covers the
//! same time span whatever the set.

use std::fmt;

use ratatui::style::Style;
use ratatui::symbols::border;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Padding};

use super::term::color::TermColor;
use super::theme::{Gradient, Styles};

/// The characters graphs and bars are drawn with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Symbols {
    /// Braille dots: the finest, the default.
    #[default]
    Braille,
    /// Quadrant and eighth blocks.
    Block,
    /// ASCII plus `█` and `░`.
    Tty,
}

impl Symbols {
    /// The set named as on the command line.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "braille" => Some(Self::Braille),
            "block" => Some(Self::Block),
            "tty" => Some(Self::Tty),
            _ => None,
        }
    }
}

impl fmt::Display for Symbols {
    /// The command-line name.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Braille => "braille",
            Self::Block => "block",
            Self::Tty => "tty",
        })
    }
}

/// `fraction` of `steps`, rounded: how many cells, dots or eighths a value fills.
fn steps(fraction: f64, steps: usize) -> usize {
    if fraction.is_nan() {
        return 0;
    }
    let max = u32::try_from(steps).unwrap_or(u32::MAX);
    let scaled = (fraction.clamp(0.0, 1.0) * f64::from(max)).round();
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to 0–1 and scaled, so it is a whole number from 0 to `steps`"
    )]
    let count = scaled as usize;
    count.min(steps)
}

/// The percentage `i` is of `last`, for a position along a gradient.
fn percent(i: usize, last: usize) -> u8 {
    if last == 0 {
        return 0;
    }
    u8::try_from(i.min(last) * 100 / last).unwrap_or(100)
}

/// The text style for `color`.
fn fg(color: TermColor) -> Style {
    Style::new().fg(color.into())
}

/// A panel: rounded border in `accent` (plain corners in the tty set), the title set into the top
/// border as `─┐Title┌` in bold, one column of padding on each side.
pub fn panel<'a>(title: &'a str, accent: TermColor, styles: &Styles, symbols: Symbols) -> Block<'a> {
    let edge = fg(accent);
    let set = if symbols == Symbols::Tty { border::PLAIN } else { border::ROUNDED };
    Block::bordered()
        .border_set(set)
        .border_style(edge)
        .title(Line::from(vec![Span::styled("─┐", edge), Span::styled(title, styles.strong), Span::styled("┌", edge)]))
        .padding(Padding::horizontal(1))
}

/// A panel with hints on the right of its top border: pairs of key and what it does, such as
/// `┐3 Mempool┌─`. A hint with no key is a plain label.
pub fn panel_with_hints<'a>(
    title: &'a str,
    accent: TermColor,
    hints: &[(&'a str, &'a str)],
    styles: &Styles,
    symbols: Symbols,
) -> Block<'a> {
    if hints.is_empty() {
        return panel(title, accent, styles, symbols);
    }
    let edge = fg(accent);
    let mut spans = vec![Span::styled("┐", edge)];
    for (i, (key, what)) in hints.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(" · ", styles.faint));
        }
        if !key.is_empty() {
            spans.push(Span::styled(*key, styles.key));
            spans.push(Span::raw(" "));
        }
        spans.push(Span::styled(*what, styles.label));
    }
    spans.push(Span::styled("┌─", edge));
    panel(title, accent, styles, symbols).title(Line::from(spans).right_aligned())
}

/// A meter `width` cells long, filled to `fraction`: each filled cell coloured by its position
/// along `gradient`, the rest in `faint`. `■` in braille and block, `█` and `░` in tty.
pub fn meter(
    fraction: f64,
    width: usize,
    gradient: &Gradient,
    faint: TermColor,
    symbols: Symbols,
) -> Vec<Span<'static>> {
    let (full, empty) = if symbols == Symbols::Tty { ("█", "░") } else { ("■", "■") };
    let filled = steps(fraction, width);
    let last = width.saturating_sub(1);
    let mut spans: Vec<Span<'static>> =
        (0..filled).map(|i| Span::styled(full, fg(gradient.at(percent(i, last))))).collect();
    if filled < width {
        spans.push(Span::styled(empty.repeat(width - filled), fg(faint)));
    }
    spans
}

/// A horizontal bar `width` cells long filled to `fraction`, in `color`: eighth-cell precision in
/// braille and block, whole cells in tty. Padded with spaces to `width`.
pub fn bar(fraction: f64, width: usize, color: TermColor, symbols: Symbols) -> Span<'static> {
    /// The partial cells, from one eighth to seven.
    const EIGHTHS: [&str; 8] = ["", "▏", "▎", "▍", "▌", "▋", "▊", "▉"];
    let mut text = String::with_capacity(width * 3);
    let used = if symbols == Symbols::Tty {
        let cells = steps(fraction, width);
        text.push_str(&"█".repeat(cells));
        cells
    } else {
        let eighths = steps(fraction, width * 8);
        text.push_str(&"█".repeat(eighths / 8));
        let part = EIGHTHS.get(eighths % 8).copied().unwrap_or("");
        text.push_str(part);
        eighths / 8 + usize::from(!part.is_empty())
    };
    text.push_str(&" ".repeat(width.saturating_sub(used)));
    Span::styled(text, fg(color))
}

/// One bar `width` cells long split into `parts`, each a weight and its colour, in proportion to
/// their weights; the cells left over by rounding go to the parts that lost the most.
pub fn stacked_bar(parts: &[(f64, TermColor)], width: usize) -> Vec<Span<'static>> {
    let weight = |w: f64| if w.is_finite() && w > 0.0 { w } else { 0.0 };
    let total: f64 = parts.iter().map(|&(w, _)| weight(w)).sum();
    if total <= 0.0 || width == 0 {
        return Vec::new();
    }
    // Each part's share in 1/1000 of a cell, so the remainders can be compared exactly.
    let shares: Vec<usize> = parts.iter().map(|&(w, _)| steps(weight(w) / total, width * 1000)).collect();
    let mut cells: Vec<usize> = shares.iter().map(|share| share / 1000).collect();
    let mut left = width.saturating_sub(cells.iter().sum());
    let mut order: Vec<usize> = (0..parts.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(shares.get(i).map_or(0, |share| share % 1000)));
    for i in order {
        if left == 0 {
            break;
        }
        if let Some(count) = cells.get_mut(i)
            && shares.get(i).is_some_and(|&share| share > 0)
        {
            *count += 1;
            left -= 1;
        }
    }
    parts
        .iter()
        .zip(cells)
        .filter(|&(_, count)| count > 0)
        .map(|(&(_, color), count)| Span::styled("█".repeat(count), fg(color)))
        .collect()
}

/// One cell per value, each its height in eighths (four levels in tty) and its own colour: a
/// sparkline, or a small histogram when the colours stand for categories.
pub fn sparkline(values: &[(f64, TermColor)], symbols: Symbols) -> Vec<Span<'static>> {
    /// Heights in eighths, the lowest always visible.
    const EIGHTHS: [&str; 8] = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
    /// Heights in tty.
    const TTY: [&str; 4] = ["_", "-", "=", "█"];
    let levels: &[&str] = if symbols == Symbols::Tty { &TTY } else { &EIGHTHS };
    let top = levels.len().saturating_sub(1);
    values
        .iter()
        .map(|&(value, color)| Span::styled(levels.get(steps(value, top)).copied().unwrap_or(" "), fg(color)))
        .collect()
}

/// A history one row tall and `width` cells wide of the last `2 × width` `values`, 0 to 1, drawn
/// like a [`graph`] (braille by default), the newest on the right; each cell coloured by the higher
/// of its two values along `gradient`. Missing older values leave the left empty.
pub fn trail(values: &[f64], width: usize, gradient: &Gradient, symbols: Symbols) -> Vec<Span<'static>> {
    let wanted = width * 2;
    let shown = values.get(values.len().saturating_sub(wanted)..).unwrap_or_default();
    let missing = wanted - shown.len();
    // Any value above zero shows at least its lowest step, as the sparkline's lowest eighth does: a
    // row has few steps, and a quiet CPU would otherwise draw nothing.
    let lowest = match symbols {
        Symbols::Braille => 0.125,
        Symbols::Block => 0.25,
        Symbols::Tty => 0.5,
    };
    let value = |i: usize| {
        let value = if i < missing { 0.0 } else { shown.get(i - missing).copied().unwrap_or(0.0) };
        if value > 0.0 { value.max(lowest) } else { value }
    };
    (0..width)
        .map(|cell| {
            let (left, right) = (value(cell * 2), value(cell * 2 + 1));
            let top = if left.is_nan() { right } else { left.max(right) };
            let color = gradient.at(u8::try_from(steps(top, 100)).unwrap_or(100));
            Span::styled(graph_cell(left, right, 0, 1, Direction::Up, symbols).to_string(), fg(color))
        })
        .collect()
}

/// Which way a [`graph`] grows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// From the bottom row up: the usual graph.
    Up,
    /// From the top row down: the lower half of a mirrored pair, such as upload under download.
    Down,
}

/// A history graph `width` cells wide and `height` rows tall of the last `2 × width` `values`,
/// the newest on the right (: a wider graph shows a longer history). Missing older values leave
/// the left empty. Each row takes its colour from `gradient` by its distance from the baseline.
pub fn graph(
    values: &[f64],
    width: usize,
    height: usize,
    gradient: &Gradient,
    direction: Direction,
    symbols: Symbols,
) -> Vec<Line<'static>> {
    let wanted = width * 2;
    let shown = values.get(values.len().saturating_sub(wanted)..).unwrap_or_default();
    let missing = wanted - shown.len();
    let value = |i: usize| if i < missing { 0.0 } else { shown.get(i - missing).copied().unwrap_or(0.0) };
    let last = height.saturating_sub(1);
    (0..height)
        .map(|row| {
            // Rows counted from the baseline.
            let level = if direction == Direction::Up { last - row } else { row };
            let color = gradient.at(if height > 1 { percent(level, last) } else { 50 });
            let text: String = (0..width)
                .map(|cell| graph_cell(value(cell * 2), value(cell * 2 + 1), level, height, direction, symbols))
                .collect();
            Line::from(Span::styled(text, fg(color)))
        })
        .collect()
}

/// The character of one cell of a [`graph`]: the `left` and `right` values at row `level` from the
/// baseline, in a graph `height` rows tall. An empty braille cell is U+2800, which the sanitiser
/// escapes in text from outside: graph text is drawn as it is, never sanitised.
fn graph_cell(left: f64, right: f64, level: usize, height: usize, direction: Direction, symbols: Symbols) -> char {
    match symbols {
        Symbols::Braille => {
            // Dot bits from the baseline outwards: left column, right column.
            let (left_bits, right_bits) = match direction {
                Direction::Up => ([0x40, 0x04, 0x02, 0x01], [0x80, 0x20, 0x10, 0x08]),
                Direction::Down => ([0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]),
            };
            let mut bits = 0_u32;
            for (value, column) in [(left, left_bits), (right, right_bits)] {
                let dots = steps(value, height * 4).saturating_sub(level * 4).min(4);
                bits |= column.iter().take(dots).fold(0, |acc, bit| acc | bit);
            }
            char::from_u32(0x2800 + bits).unwrap_or(' ')
        }
        Symbols::Block => {
            let level_of = |value: f64| steps(value, height * 2).saturating_sub(level * 2).min(2);
            // Indexed by left level × 3 + right level.
            let set = match direction {
                Direction::Up => [' ', '▗', '▐', '▖', '▄', '▟', '▌', '▙', '█'],
                Direction::Down => [' ', '▝', '▐', '▘', '▀', '▜', '▌', '▛', '█'],
            };
            set.get(level_of(left) * 3 + level_of(right)).copied().unwrap_or(' ')
        }
        Symbols::Tty => {
            let value = if left.is_nan() { right } else { left.max(right) };
            if steps(value, height) > level { '█' } else { ' ' }
        }
    }
}

#[cfg(test)]
mod tests {
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;
    use ratatui::style::{Color, Modifier};
    use ratatui::widgets::{Paragraph, Widget};

    use super::*;
    use crate::ui::term::Depth;
    use crate::ui::term::palette::Palette;
    use crate::ui::theme::{Source, Theme};

    /// The terminal theme with no palette: ANSI colours, gradients in steps.
    fn theme() -> Theme {
        Theme::new(&Source::Terminal, Depth::Truecolor, &Palette::default())
    }

    /// The characters of `spans`.
    fn text(spans: &[Span<'_>]) -> String {
        spans.iter().map(|span| span.content.as_ref()).collect()
    }

    /// The characters of each line.
    fn rows(lines: &[Line<'_>]) -> Vec<String> {
        lines.iter().map(|line| text(&line.spans)).collect()
    }

    /// Fractions, rounding and anything outside 0–1.
    #[test]
    fn fractions() {
        assert_eq!(steps(0.5, 10), 5);
        assert_eq!(steps(0.04, 10), 0);
        assert_eq!(steps(0.06, 10), 1);
        assert_eq!(steps(2.0, 10), 10);
        assert_eq!(steps(-1.0, 10), 0);
        assert_eq!(steps(f64::NAN, 10), 0);
        assert_eq!(steps(f64::INFINITY, 10), 10);
        assert_eq!(percent(1, 4), 25);
        assert_eq!(percent(3, 0), 0);
    }

    /// Names round-trip; braille is the default.
    #[test]
    fn symbol_names() {
        for symbols in [Symbols::Braille, Symbols::Block, Symbols::Tty] {
            assert_eq!(Symbols::parse(&symbols.to_string()), Some(symbols));
        }
        assert_eq!(Symbols::default(), Symbols::Braille);
        assert_eq!(Symbols::parse("ascii"), None);
    }

    /// A braille graph, character by character, both ways.
    #[test]
    fn braille_graph() {
        let t = theme();
        // One cell: left a quarter (one dot), right full (four dots).
        assert_eq!(rows(&graph(&[0.25, 1.0], 1, 1, &t.usage, Direction::Up, Symbols::Braille)), ["⣸"]);
        assert_eq!(rows(&graph(&[0.25, 1.0], 1, 1, &t.usage, Direction::Down, Symbols::Braille)), ["⢹"]);
        // Two rows: 3/8 fills the bottom row's three lowest dots; 1 fills both rows.
        assert_eq!(rows(&graph(&[0.375, 1.0], 1, 2, &t.usage, Direction::Up, Symbols::Braille)), ["⢸", "⣾"]);
        assert_eq!(rows(&graph(&[0.0, 0.0], 1, 2, &t.usage, Direction::Up, Symbols::Braille)), ["⠀", "⠀"]);
    }

    /// A block graph, character by character, both ways.
    #[test]
    fn block_graph() {
        let t = theme();
        assert_eq!(rows(&graph(&[0.5, 1.0], 1, 1, &t.usage, Direction::Up, Symbols::Block)), ["▟"]);
        assert_eq!(rows(&graph(&[0.5, 1.0], 1, 1, &t.usage, Direction::Down, Symbols::Block)), ["▜"]);
        // Left cell: full and empty; right cell: a quarter and three quarters of two rows.
        let lines = rows(&graph(&[1.0, 0.0, 0.25, 0.75], 2, 2, &t.usage, Direction::Up, Symbols::Block));
        assert_eq!(lines, ["▌▗", "▌▟"]);
    }

    /// A tty graph uses only `█` and spaces.
    #[test]
    fn tty_graph() {
        let t = theme();
        let lines = rows(&graph(&[0.2, 0.4, 1.0, 0.0, 0.0, 0.6], 3, 2, &t.usage, Direction::Up, Symbols::Tty));
        // Each cell shows the larger of its two values, in whole rows.
        assert_eq!(lines, [" █ ", "███"]);
    }

    /// The newest values are on the right; a wider graph shows twice as many; missing older
    /// values leave the left empty.
    #[test]
    fn graph_history() {
        let t = theme();
        let values: Vec<f64> = (0..8).map(|i| f64::from(i) / 7.0).collect();
        let narrow = rows(&graph(&values, 2, 1, &t.usage, Direction::Up, Symbols::Block));
        let wide = rows(&graph(&values, 4, 1, &t.usage, Direction::Up, Symbols::Block));
        assert_eq!(narrow[0].chars().count(), 2);
        assert_eq!(wide[0].chars().last(), narrow[0].chars().last());
        let short = rows(&graph(&[1.0, 1.0], 3, 1, &t.usage, Direction::Up, Symbols::Block));
        assert_eq!(short, ["  █"]);
    }

    /// Rows take the gradient's colour from the baseline out.
    #[test]
    fn graph_colours() {
        let t = theme();
        let up = graph(&[1.0, 1.0], 1, 3, &t.usage, Direction::Up, Symbols::Braille);
        assert_eq!(up[2].spans[0].style.fg, Some(Color::Green));
        assert_eq!(up[0].spans[0].style.fg, Some(Color::Red));
        let down = graph(&[1.0, 1.0], 1, 3, &t.usage, Direction::Down, Symbols::Braille);
        assert_eq!(down[0].spans[0].style.fg, Some(Color::Green));
    }

    /// Meters: filled cells along the gradient, the rest faint; tty with `█` and `░`.
    #[test]
    fn meters() {
        let t = theme();
        let spans = meter(0.5, 6, &t.usage, t.faint, Symbols::Braille);
        assert_eq!(text(&spans), "■■■■■■");
        assert_eq!(spans[0].style.fg, Some(Color::Green));
        assert_eq!(spans[2].style.fg, Some(Color::Yellow));
        assert_eq!(spans.last().unwrap().style.fg, Some(Color::DarkGray));
        assert_eq!(text(&meter(0.5, 6, &t.usage, t.faint, Symbols::Tty)), "███░░░");
        assert_eq!(text(&meter(1.0, 3, &t.usage, t.faint, Symbols::Block)), "■■■");
        assert_eq!(text(&meter(0.0, 0, &t.usage, t.faint, Symbols::Block)), "");
    }

    /// Bars: eighths in braille and block, whole cells in tty, always `width` wide.
    #[test]
    fn bars() {
        assert_eq!(bar(0.5, 4, TermColor::Ansi(2), Symbols::Block).content, "██  ");
        assert_eq!(bar(0.3, 4, TermColor::Ansi(2), Symbols::Braille).content, "█▎  ");
        assert_eq!(bar(0.3, 4, TermColor::Ansi(2), Symbols::Tty).content, "█   ");
        assert_eq!(bar(1.0, 3, TermColor::Ansi(2), Symbols::Block).content, "███");
        assert_eq!(bar(0.0, 3, TermColor::Ansi(2), Symbols::Block).content, "   ");
    }

    /// Stacked bars fill the width exactly, in proportion, skipping empty parts.
    #[test]
    fn stacked() {
        let parts = [
            (1.0, TermColor::Ansi(6)),
            (1.0, TermColor::Ansi(2)),
            (1.0, TermColor::Ansi(1)),
            (0.0, TermColor::Ansi(5)),
        ];
        let spans = stacked_bar(&parts, 10);
        assert_eq!(text(&spans).chars().count(), 10);
        assert_eq!(spans.iter().map(|s| s.content.chars().count()).collect::<Vec<_>>(), [4, 3, 3]);
        assert_eq!(spans[1].style.fg, Some(Color::Green));
        assert!(stacked_bar(&[(f64::NAN, TermColor::Ansi(1))], 5).is_empty());
        assert!(stacked_bar(&parts, 0).is_empty());
    }

    /// Sparklines: eighths, or four ASCII levels in tty; each value its own colour.
    #[test]
    fn sparklines() {
        let colored = |v: f64| (v, TermColor::Ansi(5));
        let values = [colored(0.0), colored(0.5), colored(1.0)];
        assert_eq!(text(&sparkline(&values, Symbols::Braille)), "▁▅█");
        assert_eq!(text(&sparkline(&values, Symbols::Tty)), "_=█");
        let spans = sparkline(&[(1.0, TermColor::Ansi(5))], Symbols::Block);
        assert_eq!(spans[0].style.fg, Some(Color::Magenta));
    }

    /// A trail is a one-row graph: two values a cell in braille, the newest on the right, the
    /// left empty while the history is short, as wide as asked.
    #[test]
    fn trails() {
        let t = theme();
        assert_eq!(text(&trail(&[0.25, 1.0], 2, &t.usage, Symbols::Braille)), "\u{2800}⣸");
        assert_eq!(text(&trail(&[1.0; 10], 3, &t.usage, Symbols::Braille)), "⣿⣿⣿");
        assert_eq!(text(&trail(&[], 4, &t.usage, Symbols::Tty)), "    ");
        assert_eq!(trail(&[0.5; 3], 0, &t.usage, Symbols::Block).len(), 0);
        // The least value above zero still shows.
        assert_eq!(text(&trail(&[0.0, 0.01], 1, &t.usage, Symbols::Braille)), "⢀");
    }

    /// The tty set only uses ASCII, `█` and `░`, in every component.
    #[test]
    fn tty_characters() {
        let t = theme();
        let values: Vec<f64> = (0..40).map(|i| f64::from(i % 9) / 8.0).collect();
        let mut all = String::new();
        all.extend(rows(&graph(&values, 20, 3, &t.usage, Direction::Up, Symbols::Tty)));
        all.extend(rows(&graph(&values, 20, 3, &t.usage, Direction::Down, Symbols::Tty)));
        all.push_str(&text(&meter(0.4, 10, &t.usage, t.faint, Symbols::Tty)));
        all.push_str(&bar(0.37, 10, t.good, Symbols::Tty).content);
        all.push_str(&text(&trail(&values, 20, &t.usage, Symbols::Tty)));
        assert!(all.chars().all(|c| c.is_ascii() || c == '█' || c == '░'), "{all}");
    }

    /// A panel draws its rounded border in the accent with the title set into it; tty corners are
    /// plain.
    #[test]
    fn panels() {
        let t = theme();
        let styles = t.styles();
        let area = Rect::new(0, 0, 20, 3);
        let mut buffer = Buffer::empty(area);
        Paragraph::new("x")
            .block(panel("Mempool", t.accent.mempool, &styles, Symbols::Braille))
            .render(area, &mut buffer);
        let top: String = (0..20).map(|x| buffer[(x, 0)].symbol().to_owned()).collect();
        assert_eq!(top, "╭─┐Mempool┌────────╮");
        assert_eq!(buffer[(0, 1)].fg, Color::Cyan);
        assert_eq!(buffer[(3, 0)].modifier, Modifier::BOLD);
        assert_eq!(buffer[(2, 1)].symbol(), "x");

        let area = Rect::new(0, 0, 40, 3);
        let mut buffer = Buffer::empty(area);
        let block =
            panel_with_hints("Peers", t.accent.network, &[("2", "Peers"), ("", "24 in")], &styles, Symbols::Tty);
        block.render(area, &mut buffer);
        let top: String = (0..40).map(|x| buffer[(x, 0)].symbol().to_owned()).collect();
        assert!(top.starts_with("┌─┐Peers┌") && top.ends_with("┐2 Peers · 24 in┌─┐"), "{top}");
    }
}
