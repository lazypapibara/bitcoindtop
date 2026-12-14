//! Drawing a frame: the screen for the window's size, the footer bar and the
//! help.
//!
//! Each screen draws itself in its own module; this one adds what every screen shares: the "too
//! small" screen, the summary strip, the footer bar at every width, the help and the log.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Wrap};

use super::app::{App, Screen};
use super::layout::{self, Mode, Width};
use super::theme::{Styles, Theme};
use super::widgets::{self, Symbols};
use crate::format;

/// Draws `app` into `frame` with `theme`.
pub fn draw(frame: &mut Frame<'_>, app: &App, theme: &Theme, symbols: Symbols) {
    let area = frame.area();
    app.view.ticking.set(false);
    if app.view.widths_size.replace((area.width, area.height)) != (area.width, area.height) {
        app.view.widths.borrow_mut().clear();
    }
    let styles = theme.styles();
    frame.render_widget(Block::new().style(styles.base), area);
    match layout::mode(area.width, area.height) {
        Mode::TooSmall => too_small(frame, area, &styles),
        Mode::Strip => strip(frame, area, app, &styles),
        Mode::Dashboard => {
            let (body, footer) = layout::body_and_footer(area);
            if app.help {
                help(frame, body, app, theme, symbols);
            } else if app.log_open {
                log_screen(frame, body, app, theme, symbols);
            } else if app.screen == Screen::Overview {
                super::overview::draw(frame, body, app, theme, symbols, app.now);
            } else if app.screen == Screen::Peers {
                super::peers::draw(frame, body, app, theme, symbols, app.now);
            } else if app.screen == Screen::Mempool {
                super::mempool::draw(frame, body, app, theme, symbols, app.now);
            } else if app.screen == Screen::Blocks {
                super::blocks::draw(frame, body, app, theme, symbols, app.now);
            } else if app.screen == Screen::Events {
                super::events::draw(frame, body, app, theme, symbols, app.now);
            } else {
                super::node::draw(frame, body, app, theme, symbols, app.now);
            }
            frame.render_widget(Paragraph::new(footer_line(app, footer.width, &styles)), footer);
        }
    }
}

/// `lines` centred vertically in `area`, and horizontally when `centre_columns`.
fn centred(frame: &mut Frame<'_>, area: Rect, lines: Vec<Line<'static>>, centre_columns: bool) {
    let counted = layout::counted_lines(&lines, |line| line.width() == 0);
    let top = layout::centre(counted, usize::from(area.height));
    let mut padded = vec![Line::raw(""); top];
    padded.extend(lines.into_iter().map(|line| if centre_columns { line.centered() } else { line }));
    frame.render_widget(Paragraph::new(padded), area);
}

/// Under 40 columns: the current size and what is needed.
fn too_small(frame: &mut Frame<'_>, area: Rect, styles: &Styles) {
    let lines = vec![
        Line::styled("Terminal too small", styles.strong),
        Line::raw(""),
        Line::from(vec![
            Span::styled("current ", styles.label),
            Span::raw(format!("{} × {}", area.width, area.height)),
        ]),
        Line::from(vec![Span::styled("needed  ", styles.label), Span::raw(format!("{} columns", layout::MIN_WIDTH))]),
        Line::raw(""),
        Line::from(vec![Span::raw("Resize, or press "), Span::styled("q", styles.key), Span::raw(" to quit")]),
    ];
    centred(frame, area, lines, true);
}

/// Under 12 rows: the node's state in one line, and nothing else.
fn strip(frame: &mut Frame<'_>, area: Rect, app: &App, styles: &Styles) {
    // The time since the last block counts seconds.
    app.view.ticking.set(true);
    centred(frame, area, vec![status_line(app, usize::from(area.width), styles)], false);
}

/// How the node is doing, for the strip's dot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Health {
    /// Read, in sync, a block within the hour and no warnings.
    Good,
    /// Read, but downloading the chain, without a block for an hour, or with warnings.
    Attention,
    /// Not read yet, or its reads failing.
    Down,
}

/// How the node in `app` is doing: [`Health`].
fn health(app: &App) -> Health {
    /// A tip older than this asks for attention.
    const STALE_TIP: u64 = 3600;
    let Some(overview) = app.overview.as_deref().filter(|o| !o.failing) else { return Health::Down };
    let Some(chain) = overview.chain.as_ref() else { return Health::Down };
    let warned = !chain.warnings.is_empty() || overview.network.as_ref().is_some_and(|n| !n.warnings.is_empty());
    if chain.initialblockdownload || app.now.saturating_sub(chain.time) > STALE_TIP || warned {
        Health::Attention
    } else {
        Health::Good
    }
}

/// The strip's line for a window `width` columns wide: a dot for the node's health, then Core's
/// version, CPU, memory and disk use, peers, the time since the last block, how full the mempool
/// is and the price. What doesn't fit is left out from the end.
fn status_line(app: &App, width: usize, styles: &Styles) -> Line<'static> {
    let percent = |part: u64, whole: u64| {
        if whole == 0 { "–".to_owned() } else { format!("{:.0}%", part as f64 * 100.0 / whole as f64) }
    };
    let overview = app.overview.as_deref();
    let chain = overview.and_then(|o| o.chain.as_ref());
    let sample = app.system.as_deref();
    let mut parts: Vec<Vec<Span<'static>>> = Vec::new();
    if let Some(version) = &app.status.version {
        parts.push(vec![Span::styled("Core ", styles.label), Span::raw(version.clone())]);
    }
    let item = |name: &str, value: String| vec![Span::styled(format!("{name} "), styles.label), Span::raw(value)];
    if let Some((total, _)) = sample.and_then(|s| s.cpu.as_ref()) {
        parts.push(item("cpu", format!("{:.0}%", total * 100.0)));
    }
    if let Some(m) = sample.and_then(|s| s.memory.as_ref()) {
        parts.push(item("mem", percent(m.total.saturating_sub(m.available), m.total)));
    }
    if let Some((free, total)) = sample.and_then(|s| s.disk) {
        parts.push(item("disk", percent(total.saturating_sub(free), total)));
    }
    if let Some(n) = overview.and_then(|o| o.network.as_ref()) {
        parts.push(item("peers", n.connections.to_string()));
    }
    if let Some(c) = chain {
        parts.push(item("block", format::duration(app.now.saturating_sub(c.time) as f64)));
    }
    if let Some(m) = overview.and_then(|o| o.mempool.as_ref()) {
        parts.push(item("mempool", percent(m.usage, m.maxmempool)));
    }
    // The price last, without `--no-price`.
    if let Some((price, _)) = app.price.latest(app.currency, std::time::Instant::now()) {
        parts.push(vec![Span::raw(format::fiat(price, app.currency, 0))]);
    }
    let (symbol, style) = match health(app) {
        Health::Good => ("●", styles.good),
        Health::Attention => ("●", styles.warning),
        Health::Down => ("●", styles.error),
    };
    let mut spans = vec![Span::styled(symbol, style)];
    let mut used = 1;
    for part in parts {
        let gap = if spans.len() == 1 { " " } else { " · " };
        let size = gap.chars().count() + part.iter().map(Span::width).sum::<usize>();
        if used + size > width {
            break;
        }
        used += size;
        spans.push(Span::styled(gap, styles.faint));
        spans.extend(part);
    }
    Line::from(spans)
}

/// The node's version and chain, as known.
fn node_spans(app: &App, styles: &Styles, long: bool) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    if let Some(version) = &app.status.version {
        if long {
            spans.push(Span::styled("Core ", styles.label));
        }
        spans.push(Span::raw(version.clone()));
    }
    if let Some(chain) = &app.status.chain {
        if !spans.is_empty() {
            spans.push(Span::styled(" · ", styles.faint));
        }
        spans.push(Span::raw(chain.clone()));
    }
    spans
}

/// The keys the help lists: only those that do something so far.
const KEYS: [(&str, &str); 14] = [
    ("1–6 / Tab", "switch screen"),
    ("↑ ↓ PgUp PgDn", "move the selection (Peers, Events)"),
    ("Home End", "first / last row"),
    ("Enter", "open the detail; the other panels (Node)"),
    ("Esc", "back; close the help or the log"),
    ("s", "change the sort (Peers); the sources (Events)"),
    ("x", "extended peer view"),
    ("← →", "scroll the extended view"),
    ("f", "least severity listed (Events)"),
    ("/", "search (Events)"),
    ("r", "the node's log, raw (Events)"),
    ("L", "bitcoindtop's own log"),
    ("?", "this help"),
    ("q  Ctrl+C", "quit"),
];

/// bitcoindtop's own log (`L`): the last warnings and errors, newest first.
fn log_screen(frame: &mut Frame<'_>, area: Rect, app: &App, theme: &Theme, symbols: Symbols) {
    let styles = theme.styles();
    let block = widgets::panel_with_hints(
        "bitcoindtop log",
        theme.accent.events,
        &[("L", "or Esc to close")],
        &styles,
        symbols,
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut lines: Vec<Line<'static>> = Vec::new();
    if app.log.is_empty() {
        lines.push(Line::styled("No warnings or errors since bitcoindtop started.", styles.label));
    }
    for record in app.log.iter().rev() {
        let (glyph, style) = match record.level {
            crate::log::Level::Error => ("✖", styles.error),
            _ => ("▲", styles.warning),
        };
        let mut spans = vec![
            Span::styled(crate::time::clock(record.time), styles.label),
            Span::raw(" "),
            Span::styled(glyph, style),
            Span::raw(" "),
            Span::raw(crate::sanitize::for_screen(&record.message).into_owned()),
        ];
        if record.count > 1 {
            spans.push(Span::styled(format!(" ×{}", record.count), styles.label));
        }
        lines.push(Line::from(spans));
    }
    let rows = usize::from(inner.height);
    if let Some(path) = crate::log::path() {
        lines.truncate(rows.saturating_sub(2));
        lines.push(Line::raw(""));
        let path = path.to_string_lossy();
        lines.push(Line::from(vec![
            Span::styled("Full log: ", styles.label),
            Span::raw(crate::sanitize::for_screen(&path).into_owned()),
        ]));
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

/// The help over the body (`?`).
fn help(frame: &mut Frame<'_>, area: Rect, app: &App, theme: &Theme, symbols: Symbols) {
    let styles = theme.styles();
    let block = widgets::panel_with_hints("Keys", theme.accent.chain, &[("?", "or Esc to close")], &styles, symbols);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let row =
        |keys: &str, what: String| Line::from(vec![Span::styled(format!("{keys:<16}"), styles.key), Span::raw(what)]);
    let mut lines: Vec<Line<'static>> = Vec::new();
    for (keys, what) in KEYS {
        // The interval's keys go before the help's own.
        if keys == "?" {
            let seconds = app.interval.as_secs_f64();
            lines.push(row("+ -", format!("read the node more or less often: every {seconds:.1} s")));
        }
        lines.push(row(keys, what.to_owned()));
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled(app.about.clone(), styles.label));
    // The version, copyright and licence at the bottom, on as many rows as they wrap to.
    let credits = credits();
    let width = usize::from(inner.width).max(1);
    let credit_rows = u16::try_from(credits.chars().count().div_ceil(width)).unwrap_or(u16::MAX).min(inner.height);
    let keys = Rect { height: inner.height - credit_rows, ..inner };
    let bottom = Rect { y: inner.y + keys.height, height: credit_rows, ..inner };
    // Narrow windows wrap the longer lines rather than cut them.
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), keys);
    frame.render_widget(Paragraph::new(Line::styled(credits, styles.faint)).wrap(Wrap { trim: false }), bottom);
}

/// The help's last line: the version and commit as `--version` gives them, the copyright and the
/// licence.
fn credits() -> String {
    format!("{} · © 2026 lazypapibara · MIT License", crate::cli::version().trim_end())
}

/// The footer bar for a window `width` columns wide: the screens and their keys on the left; the
/// node, how fresh the data is, the alerts and the help key on the right. What doesn't fit is left
/// out from the start of the right side; the screens and the help key always stay.
pub fn footer_line(app: &App, width: u16, styles: &Styles) -> Line<'static> {
    let class = layout::classes(width, layout::MIN_HEIGHT).0;
    let wide = class >= Width::Regular && width >= 120;
    // The right side's longer form needs the width of a wide window.
    let long = class == Width::Wide;
    let mut left = vec![Span::raw(" ")];
    for screen in Screen::ALL {
        let key = screen.key();
        let name = if wide { screen.name() } else { screen.short_name() };
        let gap = if wide { " " } else { "" };
        if class == Width::Compact {
            if screen == app.screen {
                left.push(Span::styled(format!(" {key}{name} "), styles.selected));
            } else {
                left.push(Span::styled(format!(" {key} "), styles.key));
            }
            continue;
        }
        if screen == app.screen {
            left.push(Span::styled(format!(" {key}{gap}{name} "), styles.selected));
        } else {
            left.push(Span::styled(format!(" {key}"), styles.key));
            left.push(Span::styled(format!("{gap}{name} "), styles.label));
        }
        left.push(Span::raw(if wide { "  " } else { " " }));
    }

    // The right side's parts, in the order shown, each with when it goes as the footer narrows:
    // the lowest first.
    let mut parts: Vec<(u8, Vec<Span<'static>>)> = Vec::new();
    // The BTC price, the first to go; nothing with `--no-price`.
    if class != Width::Compact {
        match app.price.latest(app.currency, std::time::Instant::now()) {
            Some((price, age)) => {
                let mut price = vec![Span::raw(format::fiat(price, app.currency, 0))];
                if long {
                    price.push(Span::styled(format!(" {} ago", format::age(age.as_secs_f64())), styles.label));
                }
                parts.push((2, price));
            }
            None if long && app.price.error().is_some() => {
                parts.push((2, vec![Span::styled("price unavailable", styles.label)]));
            }
            None => {}
        }
    }
    if class != Width::Compact {
        // Narrower footers name the version alone.
        let node = if long {
            node_spans(app, styles, true)
        } else {
            app.status.version.iter().map(|version| Span::raw(version.clone())).collect()
        };
        if !node.is_empty() {
            parts.push((3, node));
        }
        // The data's age only when it is late; it counts seconds then.
        if let Some(seconds) = app.status.updated.filter(|_| app.stale()) {
            app.view.ticking.set(true);
            let age = format::duration(f64::from(u32::try_from(seconds).unwrap_or(u32::MAX)));
            parts.push((
                4,
                if long {
                    vec![Span::styled(format!("updated {age} ago"), styles.warning)]
                } else {
                    vec![Span::styled(age, styles.warning)]
                },
            ));
        }
        // The interval between the keys that change it: `- 2000ms +`.
        if !app.interval.is_zero() {
            let ms = app.interval.as_millis();
            let value = if long { format!(" {ms}ms ") } else { format!("{:.1}s", app.interval.as_secs_f64()) };
            parts.push((5, vec![Span::styled("-", styles.key), Span::raw(value), Span::styled("+", styles.key)]));
        }
    }
    if app.status.alerts > 0 {
        let gap = if long { " " } else { "" };
        parts.push((6, vec![Span::styled(format!("▲{gap}{}", app.status.alerts), styles.warning)]));
    }
    // The key of bitcoindtop's own log, where the alerts are.
    if long {
        parts.push((0, vec![Span::styled("L", styles.key), Span::styled(" log", styles.label)]));
    }
    let mut help = vec![Span::styled("?", styles.key)];
    if long {
        help.push(Span::styled(" help", styles.label));
    }
    parts.push((u8::MAX, help));
    if long {
        parts.push((1, vec![Span::styled("q", styles.key), Span::styled(" quit", styles.label)]));
    }

    let used = |spans: &[Span<'_>]| spans.iter().map(Span::width).sum::<usize>();
    let available = usize::from(width);
    // Parts are left out, the lowest first, until the rest fits; the help's key always stays.
    let mut order: Vec<u8> = parts.iter().map(|&(rank, _)| rank).filter(|&rank| rank < u8::MAX).collect();
    order.sort_unstable();
    let mut gone = 0;
    loop {
        let cut = order.get(..gone).unwrap_or_default();
        let shown: Vec<Vec<Span<'static>>> =
            parts.iter().filter(|(rank, _)| !cut.contains(rank)).map(|(_, spans)| spans.clone()).collect();
        let right = join(&shown, styles);
        let total = used(&left) + used(&right) + 1;
        if total <= available || gone >= order.len() {
            let mut spans = left;
            spans.push(Span::raw(" ".repeat(available.saturating_sub(total))));
            spans.extend(right);
            spans.push(Span::raw(" "));
            return Line::from(spans);
        }
        gone += 1;
    }
}

/// The parts of the footer's right side, separated by faint dots.
fn join(parts: &[Vec<Span<'static>>], styles: &Styles) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(" · ", styles.faint));
        }
        spans.extend(part.iter().cloned());
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::app::Status;
    use crate::ui::term::Depth;
    use crate::ui::term::palette::Palette;
    use crate::ui::theme::Source;

    /// An app with a known node and two alerts.
    fn app() -> App {
        App {
            status: Status {
                version: Some("31.0.0".into()),
                chain: Some("mainnet".into()),
                updated: Some(1),
                alerts: 2,
            },
            interval: std::time::Duration::from_millis(2000),
            ..App::default()
        }
    }

    /// The footer's text.
    fn text(line: &Line<'_>) -> String {
        line.spans.iter().map(|span| span.content.as_ref()).collect()
    }

    /// The footer at each width class.
    #[test]
    fn footer_by_width() {
        let styles = Theme::new(&Source::Terminal, Depth::C256, &Palette::default()).styles();
        let wide = text(&footer_line(&app(), 160, &styles));
        assert!(wide.starts_with("  1 Overview    2 Peers    3 Mempool "), "{wide}");
        assert!(wide.ends_with("Core 31.0.0 · mainnet · - 2000ms + · ▲ 2 · L log · ? help · q quit "), "{wide}");
        let narrow = text(&footer_line(&app(), 80, &styles));
        assert!(narrow.starts_with("  1Ovw   2Peers   3Mem   4Blk "), "{narrow}");
        assert!(narrow.ends_with("  31.0.0 · -2.0s+ · ▲2 · ? "), "{narrow}");
        // Late data shows its age, and the footer counts the seconds.
        let late = App { status: Status { updated: Some(75), ..app().status }, ..app() };
        assert!(text(&footer_line(&late, 160, &styles)).contains("mainnet · updated 1m 15s ago · - 2000ms +"));
        assert!(late.view.ticking.get());
        assert!(text(&footer_line(&late, 80, &styles)).contains("31.0.0 · 1m 15s · -2.0s+"));
        let compact = text(&footer_line(&app(), 40, &styles));
        assert_eq!(compact, "  1Ovw  2  3  4  5  6            ▲2 · ? ");
    }

    /// At every width the footer fills the row exactly, keeps every screen and the help key.
    #[test]
    fn footer_always_fits() {
        let styles = Theme::new(&Source::Terminal, Depth::C256, &Palette::default()).styles();
        for screen in Screen::ALL {
            let app = App { screen, ..app() };
            for width in layout::MIN_WIDTH..=300 {
                let line = footer_line(&app, width, &styles);
                assert_eq!(line.width(), usize::from(width), "{width}: {}", text(&line));
                let text = text(&line);
                assert!(text.contains('?') && text.contains('6'), "{width}: {text}");
            }
        }
    }
}
