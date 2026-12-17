//! The Events screen: what happened, latest first; and the overview's recent events and banner.
//!
//! The events come from the collector, found by comparing the node's reads and in its log, and from
//! the UI itself (the price source), merged by time. The list's columns go in this order as the
//! window narrows: the detail beside it, the date, then the source. Without the date column, the
//! lines still start with the month and day whenever any of them is from another day than today,
//! so events of different days can be told apart.
//!
//! - `f` raises the least severity listed, `s` steps through the sources, `/` searches;
//! - the selected event's detail stands beside the list in wide windows, following the selection;
//!   in others `Enter` opens it full screen: the event and the node's log lines around it;
//! - `r` shows the node's log raw, its last lines, for when the patterns miss something.
//!
//! Text from the node (its warnings, its log, miners' names) goes through the sanitiser; addresses
//! in the log were masked when read, under `--hide-addresses`.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};

use super::app::{App, EventsView};
use super::common::{self, Ctx, fit, put, v};
use super::layout::{self, Width};
use super::theme::Theme;
use super::widgets::{self, Symbols};
use crate::collector::NodeLog;
use crate::model::events::{Event, Kind, Severity, Source};
use crate::model::peers;
use crate::{format, sanitize, time};

/// The width of the detail beside the list in the wide layout.
const DETAIL_WIDE: u16 = 56;
/// The fewest rows for the wide layout.
const WIDE_ROWS: u16 = 20;
/// The header panel's height.
const HEADER: u16 = 3;
/// How long an error stays in the overview's banner, seconds.
const BANNER_SECONDS: u64 = 15 * 60;
/// How close in time the log lines shown in the detail are to the event, seconds.
const AROUND_SECONDS: u64 = 60;
/// How many of those lines are shown.
const AROUND_LINES: usize = 6;
/// The inner width under which the overview's recent events take their short form.
const SHORT_BELOW: usize = 50;

/// An event as listed: whether it is the UI's (the price) rather than the collector's, and its id,
/// which together name it while others come; and the event.
#[derive(Clone, Copy, Debug)]
pub struct Row<'a> {
    /// The event's key: the UI's or the collector's, and its id.
    pub key: (bool, u64),
    /// The event.
    pub event: &'a Event,
}

/// Every event, the collector's and the UI's, in no order.
fn unsorted(app: &App) -> impl Iterator<Item = Row<'_>> {
    let collected = app.overview.as_ref().map(|o| o.events.iter());
    collected
        .into_iter()
        .flatten()
        .map(|event| Row { key: (false, event.id), event })
        .chain(app.events.iter().map(|event| Row { key: (true, event.id), event }))
}

/// Where a row comes in the list, the latest first: by time, then by key.
fn order(row: &Row<'_>) -> (u64, (bool, u64)) {
    (row.event.time, row.key)
}

/// Every event, latest first: the collector's and the UI's, merged.
fn all(app: &App) -> Vec<Row<'_>> {
    let mut rows: Vec<Row<'_>> = unsorted(app).collect();
    rows.sort_by_key(|row| std::cmp::Reverse(order(row)));
    rows
}

/// The latest `count` events, latest first, as [`all`] begins: picked out without sorting the
/// rest, since a panel of a few rows is drawn from up to a thousand events at every frame.
fn latest(app: &App, count: usize) -> Vec<Row<'_>> {
    let mut rows: Vec<Row<'_>> = unsorted(app).collect();
    if count == 0 {
        return Vec::new();
    }
    if rows.len() > count {
        rows.select_nth_unstable_by_key(count.saturating_sub(1), |row| std::cmp::Reverse(order(row)));
        rows.truncate(count);
    }
    rows.sort_unstable_by_key(|row| std::cmp::Reverse(order(row)));
    rows
}

/// The events the Events screen lists, latest first: those of the least severity and the source
/// chosen, containing the search in any case.
pub fn rows(app: &App) -> Vec<Row<'_>> {
    let view = &app.events_view;
    let search = view.search.to_lowercase();
    all(app)
        .into_iter()
        .filter(|row| row.event.kind.severity() >= view.severity)
        .filter(|row| view.source.is_none_or(|source| row.event.kind.source() == source))
        .filter(|row| search.is_empty() || row.event.kind.to_string().to_lowercase().contains(&search))
        .collect()
}

/// The selected row of a list with `keys`: the selected event's, or the remembered row when that
/// event has gone; `None` when the list is empty.
pub fn selected_row(view: &EventsView, keys: &[(bool, u64)]) -> Option<usize> {
    let last = keys.len().checked_sub(1)?;
    let by_key = view.selected.and_then(|key| keys.iter().position(|&k| k == key));
    Some(by_key.unwrap_or(view.row.min(last)))
}

/// The severity's mark and style.
fn mark(ctx: &Ctx<'_>, severity: Severity) -> Span<'static> {
    match severity {
        Severity::Info => Span::styled("·", ctx.styles.faint),
        Severity::Warning => Span::styled("▲", ctx.styles.warning),
        Severity::Error => Span::styled("✖", ctx.styles.error),
    }
}

/// The severity in a word.
fn severity_word(severity: Severity) -> &'static str {
    match severity {
        Severity::Info => "info",
        Severity::Warning => "warning",
        Severity::Error => "error",
    }
}

/// The source in a word.
fn source_word(source: Source) -> &'static str {
    match source {
        Source::Rpc => "rpc",
        Source::Log => "log",
    }
}

/// The event's text, safe to draw.
fn text(event: &Event) -> String {
    sanitize::for_screen(&event.kind.to_string()).into_owned()
}

/// The state of the node's log.
fn log_state(app: &App) -> &NodeLog {
    /// Before the first reading.
    static OFF: NodeLog = NodeLog::Off;
    app.overview.as_ref().map_or(&OFF, |o| &o.node_log)
}

/// Why the node's log isn't read, if it isn't; `None` while it is.
fn log_reason(app: &App) -> Option<String> {
    match log_state(app) {
        NodeLog::Off => Some("The node's log isn't read: the node isn't on this machine.".to_owned()),
        NodeLog::Looking => Some("Looking for the node's log…".to_owned()),
        NodeLog::Reading(_) => None,
        NodeLog::Unreadable(path, error) => Some(format!(
            "Can't read the node's log {}: {}",
            sanitize::for_screen(&path.to_string_lossy()),
            sanitize::for_screen(error)
        )),
    }
}

/// The log's state in a few words, for the header's border, in about `width` cells.
fn log_hint(app: &App, width: usize) -> String {
    match log_state(app) {
        NodeLog::Off => "log not read".to_owned(),
        NodeLog::Looking => "log: looking…".to_owned(),
        NodeLog::Unreadable(..) => "log unreadable".to_owned(),
        NodeLog::Reading(path) => {
            let path = sanitize::for_screen(&path.to_string_lossy()).into_owned();
            format!("log: {} · read-only", format::shorten_middle(&path, width.saturating_sub(18).max(10)))
        }
    }
}

/// Draws the Events screen into `area`.
pub fn draw(frame: &mut Frame<'_>, area: Rect, app: &App, theme: &Theme, symbols: Symbols, now: u64) {
    let ctx = Ctx { app, theme, styles: theme.styles(), symbols, now };
    let view = &app.events_view;
    let parts = common::rows(area, &[HEADER.min(area.height), area.height.saturating_sub(HEADER)]);
    let (Some(&top), Some(&body)) = (parts.first(), parts.get(1)) else { return };
    let class = layout::classes(area.width, area.height).0;
    let wide = class == Width::Wide && area.height >= WIDE_ROWS;
    header(frame, top, &ctx, wide);
    if view.raw {
        raw(frame, body, &ctx);
        return;
    }
    let listed = rows(app);
    let keys: Vec<(bool, u64)> = listed.iter().map(|r| r.key).collect();
    let selected = selected_row(view, &keys);
    app.view.events_beside.set(wide);
    let chosen = selected.and_then(|row| listed.get(row)).map(|r| r.event);
    if view.detail && !wide {
        detail(frame, body, &ctx, chosen);
        return;
    }
    if wide {
        let split = Layout::horizontal([Constraint::Fill(1), Constraint::Length(DETAIL_WIDE)]).split(body);
        if let [list_area, detail_area] = split[..] {
            list(frame, list_area, &ctx, &listed, selected, class);
            detail(frame, detail_area, &ctx, chosen);
        }
    } else {
        list(frame, body, &ctx, &listed, selected, class);
    }
}

/// The header: the filters, the search, the keys, and the log's state in the border; `Enter` only
/// when the detail isn't already `beside` the list.
fn header(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>, beside: bool) {
    let view = &ctx.app.events_view;
    let hint = log_hint(ctx.app, usize::from(area.width) / 2);
    let block = widgets::panel_with_hints("Events", ctx.theme.accent.events, &[("", &hint)], &ctx.styles, ctx.symbols);
    let key = |text: &'static str| Span::styled(text, ctx.styles.key);
    let label = |text: String| Span::styled(text, ctx.styles.label);
    let dot = || Span::styled(" · ", ctx.styles.faint);
    let mut spans = Vec::new();
    if view.typing {
        spans.extend([
            key("/ "),
            v(sanitize::for_screen(&view.search).into_owned()),
            Span::styled("▏", ctx.styles.key),
            dot(),
            key("Enter"),
            label(" search".to_owned()),
            dot(),
            key("Esc"),
            label(" clear".to_owned()),
        ]);
    } else {
        // Compact windows keep the values and the keys, without the words around them.
        let compact = layout::classes(area.width, area.height).0 == Width::Compact;
        let sources = match view.source {
            None => "rpc + log",
            Some(Source::Rpc) => "rpc only",
            Some(Source::Log) => "log only",
        };
        let severity = severity_word(view.severity);
        let (severity, sources) = if compact {
            (format!(" ≥ {severity}"), format!(" {sources}"))
        } else {
            (format!(" severity ≥ {severity}"), format!(" sources {sources}"))
        };
        spans.extend([key("f"), label(severity), dot(), key("s"), label(sources), dot(), key("/")]);
        if !view.search.is_empty() {
            spans.push(v(format!(" “{}”", sanitize::for_screen(&view.search))));
        } else if !compact {
            spans.push(label(" search".to_owned()));
        }
        spans.extend([dot(), key("r"), label(if compact { " raw" } else { " raw log" }.to_owned())]);
        if !beside && layout::classes(area.width, area.height).0 >= Width::Regular {
            spans.extend([dot(), key("Enter"), label(" detail".to_owned())]);
        }
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.render_widget(Paragraph::new(Line::from(spans)), inner);
}

/// Whether any of `events` is from another day than `now`, in UTC: then lines without the date
/// column start with the month and day, the same on every line so the columns stay aligned.
fn dated<'a>(mut events: impl Iterator<Item = &'a Event>, now: u64) -> bool {
    events.any(|event| !time::same_day(event.time, now))
}

/// One event as a line of the list, in the columns that fit `width` cells of a window of `class`;
/// `dated` adds the month and day where the window has no room for the full date.
fn line(ctx: &Ctx<'_>, event: &Event, class: Width, width: usize, dated: bool) -> Vec<Span<'static>> {
    let clock = time::clock(event.time);
    let day = if dated { format!("{} ", time::month_day(event.time)) } else { String::new() };
    let (lead, gap) = match class {
        Width::Wide => (format!("{} {clock}  ", time::date(event.time)), "  "),
        Width::Regular | Width::Narrow => (format!("{day}{clock} "), " "),
        Width::Compact => (format!("{day}{} ", clock.get(..5).unwrap_or(&clock)), " "),
    };
    let mut used = lead.chars().count() + 1 + gap.chars().count();
    let mut spans = vec![Span::styled(lead, ctx.styles.label), mark(ctx, event.kind.severity()), v(gap)];
    if class != Width::Compact {
        let source = format!("{}{gap}", source_word(event.kind.source()));
        used += source.chars().count();
        spans.push(Span::styled(source, ctx.styles.faint));
    }
    spans.push(v(fit(&text(event), width.saturating_sub(used))));
    spans
}

/// An event in a narrow panel: its age in three cells, then its text in short; warnings and errors
/// in their colours instead of a mark. A peer's event marks its connection with a green star and
/// its disconnection with a red one.
fn short_line(ctx: &Ctx<'_>, event: &Event, width: usize) -> Vec<Span<'static>> {
    let age = format!("{:>3} ", short_age(ctx.now.saturating_sub(event.time)));
    let room = width.saturating_sub(age.chars().count());
    let mut spans = vec![Span::styled(age, ctx.styles.label)];
    if let Kind::Peer(peer) = &event.kind {
        let id = format!("#{} ", peer.id);
        let rest = format!(
            " {} {}{}",
            peer.connection_type,
            peers::network_short(peer.network),
            if peer.v2 { " v2" } else { "" }
        );
        let star = if peer.connected { ctx.styles.good } else { ctx.styles.error };
        let rest_room = room.saturating_sub(id.chars().count() + 1);
        spans.extend([v(id), Span::styled("*", star), v(fit(&rest, rest_room))]);
        return spans;
    }
    let style = match event.kind.severity() {
        Severity::Warning => ctx.styles.warning,
        Severity::Error => ctx.styles.error,
        Severity::Info => Style::default(),
    };
    spans.push(Span::styled(fit(&short_text(event), room), style));
    spans
}

/// How long ago, in at most three characters: `45s`, `4m`, `2h`, `3d`.
fn short_age(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m", seconds / 60),
        3600..86_400 => format!("{}h", seconds / 3600),
        _ => format!("{}d", (seconds / 86_400).min(99)),
    }
}

/// An event's text in short where it has a short form: blocks and the mempool filling up.
fn short_text(event: &Event) -> String {
    let short = match &event.kind {
        Kind::Block { height, facts: None } => format!("Blk {height}"),
        Kind::Block { height, facts: Some(facts) } => format!("Blk {height} {}tx {}", facts.txs, facts.miner),
        Kind::Blocks { from, to } => format!("Blks {from}–{to}"),
        Kind::Mempool { full: true, min_fee } => format!("Mempool full ≥{min_fee:.2} sat/vB"),
        _ => return text(event),
    };
    sanitize::for_screen(short.trim_end()).into_owned()
}

/// The list, latest first, scrolled to keep the selection in view.
fn list(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>, listed: &[Row<'_>], selected: Option<usize>, class: Width) {
    let total = all(ctx.app).len();
    let count = format!("{} of {total}", listed.len());
    let block =
        widgets::panel_with_hints("Latest first", ctx.theme.accent.events, &[("", &count)], &ctx.styles, ctx.symbols);
    let inner = block.inner(area);
    if listed.is_empty() {
        let first = if total == 0 { "No events yet" } else { "No events match the filters" };
        let mut lines = vec![Line::styled(first, ctx.styles.faint)];
        if let Some(reason) = log_reason(ctx.app) {
            lines.push(Line::styled(reason, ctx.styles.faint));
        }
        put(frame, area, block, lines);
        return;
    }
    let height = usize::from(inner.height);
    let width = usize::from(inner.width).saturating_sub(2);
    let offset = (selected.unwrap_or(0) + 1).saturating_sub(height);
    // Decided on the whole list, not the rows in view, so the lines keep their form while scrolling.
    let dated = dated(listed.iter().map(|row| row.event), ctx.now);
    let mut lines = Vec::new();
    for (i, row) in listed.iter().enumerate().skip(offset).take(height) {
        let mine = selected == Some(i);
        let mut spans = vec![if mine { Span::styled("▶ ", ctx.styles.key) } else { v("  ") }];
        spans.extend(line(ctx, row.event, class, width, dated));
        if mine {
            // The selected row's cells all take the selection's colours: a dim time or a faint
            // source would be hard to read on the selection.
            spans.iter_mut().skip(1).for_each(|span| span.style = Style::default());
        }
        let line = Line::from(spans);
        lines.push(if mine { line.style(ctx.styles.selected) } else { line });
    }
    frame.render_widget(block, area);
    frame.render_widget(Paragraph::new(lines), inner);
}

/// The selected event: when, how serious, from where, what it says, and the node's log lines around
/// it.
fn detail(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>, event: Option<&Event>) {
    let hints: &[(&str, &str)] = if ctx.app.events_view.detail { &[("Esc", "back")] } else { &[] };
    let block = widgets::panel_with_hints("Selected event", ctx.theme.accent.events, hints, &ctx.styles, ctx.symbols);
    let Some(event) = event else {
        put(frame, area, block, vec![Line::styled("Select an event with ↑ ↓", ctx.styles.faint)]);
        return;
    };
    let inner = block.inner(area);
    let kind = &event.kind;
    let mut lines = vec![
        Line::from(vec![
            Span::styled(format!("{} {}  ", time::date(event.time), time::clock(event.time)), ctx.styles.label),
            mark(ctx, kind.severity()),
            v(format!(" {} · {}", severity_word(kind.severity()), source_word(kind.source()))),
        ]),
        Line::raw(""),
        Line::styled(text(event), ctx.styles.strong),
    ];
    let near = around(ctx.app, event.time);
    if !near.is_empty() {
        lines.push(Line::raw(""));
        let width = usize::from(inner.width);
        lines.extend(near.into_iter().map(|line| Line::styled(fit(&line, width), ctx.styles.faint)));
    }
    frame.render_widget(block, area);
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

/// The node's log lines within [`AROUND_SECONDS`] of `time`, at most [`AROUND_LINES`] of the
/// nearest, oldest first, as time and message.
fn around(app: &App, time: u64) -> Vec<String> {
    let Some(overview) = &app.overview else { return Vec::new() };
    // By the time each line was kept with; only the lines near enough are parsed again.
    let near: Vec<(u64, String)> = overview
        .log_lines
        .iter()
        .filter_map(|line| {
            let at = line.time.filter(|at| at.abs_diff(time) <= AROUND_SECONDS)?;
            let message = crate::nodelog::parse(line).message;
            Some((at, format!("{} {}", time::clock(at), sanitize::for_screen(message))))
        })
        .collect();
    let first = near.iter().position(|(at, _)| *at >= time).unwrap_or(near.len());
    let start = first.saturating_sub(AROUND_LINES / 2).min(near.len().saturating_sub(AROUND_LINES));
    near.into_iter().skip(start).take(AROUND_LINES).map(|(_, line)| line).collect()
}

/// The node's log raw: its last lines, newest at the bottom.
fn raw(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
    let kept: Vec<&str> =
        ctx.app.overview.as_ref().map(|o| o.log_lines.iter().map(|l| &**l).collect()).unwrap_or_default();
    let count = format!("last {} lines · read-only", kept.len());
    let block = widgets::panel_with_hints(
        "Node log",
        ctx.theme.accent.events,
        &[("", &count), ("r", "events")],
        &ctx.styles,
        ctx.symbols,
    );
    let inner = block.inner(area);
    if kept.is_empty() {
        let reason = log_reason(ctx.app).unwrap_or_else(|| "No lines read yet.".to_owned());
        put(frame, area, block, vec![Line::styled(reason, ctx.styles.faint)]);
        return;
    }
    let height = usize::from(inner.height);
    let width = usize::from(inner.width);
    let shown: Vec<Line<'static>> = kept
        .iter()
        .skip(kept.len().saturating_sub(height))
        .map(|line| Line::raw(fit(&sanitize::for_screen(line), width)))
        .collect();
    frame.render_widget(block, area);
    frame.render_widget(Paragraph::new(shown), inner);
}

/// The overview's recent events, latest first, unfiltered, with the key to the Events screen.
pub(super) fn recent(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
    let block = widgets::panel_with_hints(
        "Recent events",
        ctx.theme.accent.events,
        &[("6", "Events")],
        &ctx.styles,
        ctx.symbols,
    );
    let inner = block.inner(area);
    if unsorted(ctx.app).next().is_none() {
        put(frame, area, block, vec![Line::styled("No events yet", ctx.styles.faint)]);
        return;
    }
    let width = usize::from(inner.width);
    let shown = latest(ctx.app, usize::from(inner.height));
    let dated = dated(shown.iter().map(|row| row.event), ctx.now);
    let lines: Vec<Line<'static>> = shown
        .iter()
        .map(|row| {
            Line::from(if width < SHORT_BELOW {
                short_line(ctx, row.event, width)
            } else {
                line(ctx, row.event, Width::Compact, width, dated)
            })
        })
        .collect();
    frame.render_widget(block, area);
    frame.render_widget(Paragraph::new(lines), inner);
}

/// The overview's banner: the latest error of the last [`BANNER_SECONDS`], if any, in `width`
/// cells.
pub(super) fn banner(ctx: &Ctx<'_>, width: usize) -> Option<Line<'static>> {
    // The latest of them, found in one pass rather than by sorting every event.
    let row = unsorted(ctx.app)
        .filter(|row| {
            row.event.kind.severity() == Severity::Error && row.event.time.saturating_add(BANNER_SECONDS) >= ctx.now
        })
        .max_by_key(order)?;
    let lead = format!(" ✖ {} ", time::clock(row.event.time));
    let tail = " · 6 Events ";
    let room = width.saturating_sub(lead.chars().count() + tail.chars().count());
    Some(Line::from(vec![
        Span::styled(lead, ctx.styles.error),
        Span::styled(fit(&text(row.event), room), ctx.styles.error),
        Span::styled(" · ", ctx.styles.faint),
        Span::styled("6", ctx.styles.key),
        Span::styled(" Events ", ctx.styles.label),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::Overview;
    use crate::model::events::{Events, Kind};

    /// An app whose collector found `kinds`, one a minute.
    fn app_with(kinds: Vec<Kind>) -> App {
        let mut events = Events::default();
        for (i, kind) in (0_u64..).zip(kinds) {
            events.push(1_800_000_000 + 60 * i, kind);
        }
        let overview = Overview { events: std::sync::Arc::new(events), ..Overview::default() };
        App { overview: Some(Box::new(overview)), ..App::default() }
    }

    /// The short form: ages in three cells, blocks and the mempool in a few words, peers with a star.
    #[test]
    fn short_forms() {
        assert_eq!([0, 59, 60, 3599, 7200, 86_400 * 3].map(short_age), ["0s", "59s", "1m", "59m", "2h", "3d"]);
        let event = |kind| Event { id: 0, time: 0, kind };
        let block = Kind::Block {
            height: 900_018,
            facts: Some(crate::model::events::BlockFacts { miner: "Luxor".into(), txs: 4091, fees: 1 }),
        };
        assert_eq!(short_text(&event(block)), "Blk 900018 4091tx Luxor");
        assert_eq!(short_text(&event(Kind::Mempool { full: true, min_fee: 1.0 })), "Mempool full ≥1.00 sat/vB");
        assert_eq!(short_text(&event(Kind::Synced { height: 5 })), "Initial download finished at block 5");
        let app = app_with(Vec::new());
        let theme = Theme::new(
            &crate::ui::theme::Source::Terminal,
            crate::ui::term::Depth::C16,
            &crate::ui::term::palette::Palette::default(),
        );
        let ctx = Ctx { app: &app, theme: &theme, styles: theme.styles(), symbols: Symbols::Braille, now: 45 };
        let peer =
            peers::Connection { time: 0, id: 412, connected: false, connection_type: "in", network: "onion", v2: true };
        let spans = short_line(&ctx, &event(Kind::Peer(peer)), 40);
        let text: String = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text.trim_end(), "45s #412 * in tor v2");
        assert_eq!(spans.get(2).map(|s| s.style), Some(ctx.styles.error));
    }

    /// The list is latest first, merges the UI's events, and follows the filters and the search.
    #[test]
    fn filters_and_search() {
        let mut app = app_with(vec![
            Kind::Network { active: false },
            Kind::Log { severity: Severity::Error, text: "Disk space is too low!".into() },
            Kind::Synced { height: 5 },
        ]);
        app.events.push(1_800_000_090, Kind::Price { reachable: true, shown_from: None });
        let texts = |app: &App| rows(app).iter().map(|r| r.event.kind.to_string()).collect::<Vec<_>>();
        assert_eq!(
            texts(&app),
            [
                "Initial download finished at block 5",
                "Price source reachable again",
                "Disk space is too low!",
                "Network turned off: no peer connections"
            ]
        );
        app.events_view.severity = Severity::Warning;
        assert_eq!(texts(&app), ["Disk space is too low!", "Network turned off: no peer connections"]);
        app.events_view.source = Some(Source::Log);
        assert_eq!(texts(&app), ["Disk space is too low!"]);
        app.events_view = EventsView { search: "DOWNLOAD".into(), ..EventsView::default() };
        assert_eq!(texts(&app), ["Initial download finished at block 5"]);
    }

    /// The latest events picked without sorting them all are the start of the whole sorted list,
    /// for any count, with many events at the same time and the UI's among them.
    #[test]
    fn latest_is_the_start_of_all() {
        let kinds = (0..1000).map(|height| Kind::Synced { height }).collect();
        let mut app = app_with(kinds);
        for i in 0..40 {
            app.events.push(1_800_000_000 + 60 * (i % 5), Kind::Price { reachable: i % 2 == 0, shown_from: None });
        }
        let keys = |rows: &[Row<'_>]| rows.iter().map(|r| (r.event.time, r.key)).collect::<Vec<_>>();
        let every = all(&app);
        for count in [0, 1, 3, 10, 999, 1000, 1040, 2000] {
            let expected = every.get(..count).unwrap_or(&every);
            assert_eq!(keys(&latest(&app, count)), keys(expected), "{count}");
        }
        assert!(latest(&App::default(), 5).is_empty());
    }

    /// The log lines near an event come from the time each line was kept with: the nearest
    /// within a minute, oldest first, lines without a time left out.
    #[test]
    fn log_lines_around() {
        let mut app = app_with(Vec::new());
        let stamp = |at: u64| format!("{}T{}Z", time::date(at), time::clock(at));
        let start = 1_800_000_000;
        if let Some(overview) = app.overview.as_mut() {
            let lines = std::sync::Arc::make_mut(&mut overview.log_lines);
            lines.push_back("no time here".to_owned().into());
            for i in 0..20_u64 {
                lines.push_back(format!("{} [net] line {i}", stamp(start + 10 * i)).into());
            }
        }
        let near = around(&app, start + 100);
        assert_eq!(near.len(), AROUND_LINES);
        assert_eq!(near.first().map(String::as_str), Some(format!("{} line 7", time::clock(start + 70)).as_str()));
        assert_eq!(near.last().map(String::as_str), Some(format!("{} line 12", time::clock(start + 120)).as_str()));
        assert!(around(&app, start + 1000).is_empty());
    }

    /// The banner shows the latest error of the last quarter of an hour, and nothing after.
    #[test]
    fn banner_shows_recent_errors() {
        let app = app_with(vec![Kind::Log { severity: Severity::Error, text: "Disk space is too low!".into() }]);
        let palette = crate::ui::term::palette::Palette::default();
        let theme = Theme::new(&crate::ui::theme::Source::Terminal, crate::ui::term::Depth::C256, &palette);
        let ctx = |now| Ctx { app: &app, theme: &theme, styles: theme.styles(), symbols: Symbols::Braille, now };
        let shown = banner(&ctx(1_800_000_000 + 600), 80).map(|l| l.to_string());
        assert!(shown.is_some_and(|l| l.contains("Disk space is too low!") && l.contains("6 Events")));
        assert!(banner(&ctx(1_800_000_000 + BANNER_SECONDS + 1), 80).is_none());
        // The latest error, not a later event of another severity.
        let error = |text: &str| Kind::Log { severity: Severity::Error, text: text.into() };
        let warning = Kind::Log { severity: Severity::Warning, text: "later".into() };
        let app = app_with(vec![error("first"), error("second"), warning]);
        let ctx =
            Ctx { app: &app, theme: &theme, styles: theme.styles(), symbols: Symbols::Braille, now: 1_800_000_200 };
        let shown = banner(&ctx, 80).map(|l| l.to_string()).unwrap();
        assert!(shown.contains("second") && !shown.contains("first") && !shown.contains("later"), "{shown}");
    }

    /// Without the date column a line starts with the time alone while every event is from today,
    /// and with the month and day too once one is from another day; the wide line keeps the date.
    #[test]
    fn lines_carry_the_day_when_days_differ() {
        let app = app_with(vec![Kind::Synced { height: 5 }]);
        let palette = crate::ui::term::palette::Palette::default();
        let theme = Theme::new(&crate::ui::theme::Source::Terminal, crate::ui::term::Depth::C256, &palette);
        let listed = rows(&app);
        let shown = |now, class| {
            let ctx = Ctx { app: &app, theme: &theme, styles: theme.styles(), symbols: Symbols::Braille, now };
            let dated = dated(listed.iter().map(|row| row.event), now);
            Line::from(line(&ctx, listed[0].event, class, 80, dated)).to_string()
        };
        let today = 1_800_000_000 + 600;
        let tomorrow = 1_800_000_000 + 24 * 3600;
        assert!(shown(today, Width::Compact).starts_with("08:00 "));
        assert!(shown(today, Width::Regular).starts_with("08:00:00 "));
        assert!(shown(tomorrow, Width::Compact).starts_with("01-15 08:00 "));
        assert!(shown(tomorrow, Width::Narrow).starts_with("01-15 08:00:00 "));
        assert!(shown(today, Width::Wide).starts_with("2027-01-15 08:00:00 "));
        assert!(shown(tomorrow, Width::Wide).starts_with("2027-01-15 08:00:00 "));
    }

    /// Every cell of a selected informational event, from the selection marker through the last
    /// column of the list, keeps the selection background, every cell after the marker the
    /// selection's text colour, and short informational lines carry no background of their own.
    #[test]
    fn selected_event_is_highlighted_in_every_cell() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::style::Color;
        use ratatui::widgets::Block;

        use crate::ui::term::Depth;
        use crate::ui::term::palette::Palette;
        use crate::ui::theme::{Source as ThemeSource, bundled};

        let mut app = app_with(vec![
            Kind::Log { severity: Severity::Warning, text: "Low disk space".into() },
            Kind::Synced { height: 900_000 },
        ]);
        let key = {
            let listed = rows(&app);
            assert_eq!(listed[0].event.kind.severity(), Severity::Info);
            listed[0].key
        };
        app.events_view.selected = Some(key);

        let mocha = bundled::find("catppuccin-mocha").unwrap();
        let source = ThemeSource::Scheme { name: mocha.name.to_owned(), scheme: mocha.scheme };
        let theme = Theme::new(&source, Depth::Truecolor, &Palette::default());
        assert_ne!(theme.background, theme.selection);
        let selection_bg = Color::from(theme.selection);
        let selection_fg = Color::from(theme.selection_text);
        let marker_fg = theme.styles().key.fg.unwrap();
        let now = 1_800_000_120;

        for width in [60, 100] {
            let area = Rect::new(0, 0, width, 20);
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
            let right_border = (marker_x..area.width).find(|&x| buffer[(x, row_y)].symbol() == "│").unwrap();
            let last_col = right_border - 1;
            let row_text: String = (marker_x..last_col).map(|x| buffer[(x, row_y)].symbol()).collect();
            assert!(row_text.contains("Initial download finished"), "{width}: {row_text:?}");

            for x in marker_x..last_col {
                let cell = &buffer[(x, row_y)];
                assert_eq!(cell.bg, selection_bg, "width {width} col {x} ({:?})", cell.symbol());
                if x >= marker_x + 2 {
                    assert_eq!(cell.fg, selection_fg, "width {width} col {x} ({:?})", cell.symbol());
                }
            }
        }

        // Short informational lines also carry no background that could mask a highlight.
        let ctx = Ctx { app: &app, theme: &theme, styles: theme.styles(), symbols: Symbols::Braille, now };
        let spans = short_line(&ctx, rows(&app)[0].event, 40);
        assert!(spans.iter().all(|span| span.style.bg.is_none()), "{spans:?}");
    }
}
