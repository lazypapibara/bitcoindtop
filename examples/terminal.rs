//! Shows what bitcoindtop finds out about the terminal, and a theme in it, to check colours
//! and themes by hand.
//!
//! ```text
//! terminal [--color DEPTH] [--no-palette-query] [--theme THEME] [--graph-symbol SET]
//! ```
//!
//! Prints the colour depth and why, whether it runs inside tmux, what the palette query got back, a
//! row of the 16 ANSI colours as the terminal shows them, then the theme: its roles, accents and
//! gradients on its background, and a panel of the graphic components in the chosen symbol
//! set. Run it in each terminal, with and without tmux, and over SSH.

use std::io::{self, Write};
use std::process::ExitCode;
use std::time::Instant;

use bitcoindtop::cli::{self, Command};
use bitcoindtop::ui::term::color::{Rgb, TermColor};
use bitcoindtop::ui::term::palette::Palette;
use bitcoindtop::ui::term::{self, Depth, tty};
use bitcoindtop::ui::theme::{self, Gradient, Theme};
use bitcoindtop::ui::widgets::{self, Direction, Symbols};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};

/// Detects, queries and prints.
fn main() -> ExitCode {
    let usage = "usage: terminal [--color DEPTH] [--no-palette-query] [--theme THEME] [--graph-symbol SET]\n";
    let options = match cli::parse(std::env::args_os().skip(1)) {
        Ok(Command::Run(options)) => options,
        _ => return print(usage, ExitCode::from(2)),
    };
    let env = |name: &str| std::env::var_os(name);
    let (depth, reason) = term::detect(options.term.color, env);
    let tmux = term::in_tmux(&env);
    let mut text = format!(
        "TERM {:?}, COLORTERM {:?}, in tmux: {tmux}\ncolour depth: {depth} (from {reason})\n",
        std::env::var("TERM").unwrap_or_default(),
        std::env::var("COLORTERM").unwrap_or_default()
    );
    let palette = if options.term.palette_query {
        let start = Instant::now();
        match tty::query_palette(tmux, tty::DEFAULT_TIMEOUT) {
            Ok(query) => {
                text.push_str(&format!(
                    "palette query: {} of 18 colours in {:.0?}{}\n",
                    query.palette.reported(),
                    start.elapsed(),
                    if query.complete { "" } else { ", ended by the timeout" }
                ));
                query.palette
            }
            Err(error) => {
                text.push_str(&format!("palette query failed: {error}\n"));
                Palette::default()
            }
        }
    } else {
        text.push_str("palette query: off\n");
        Palette::default()
    };
    let describe = |c: Option<Rgb>| c.map_or("unknown".to_owned(), |c| format!("#{:02x}{:02x}{:02x}", c.0, c.1, c.2));
    text.push_str(&format!(
        "foreground {}, background {}{}\n",
        describe(palette.foreground),
        describe(palette.background),
        palette.background.map_or("", |bg| if term::color::is_light(bg) { " (light)" } else { " (dark)" })
    ));
    let paint = Paint { depth };
    text.push_str("ANSI 0–15:  ");
    for i in 0..16_u8 {
        text.push_str(&paint.fg(TermColor::Ansi(i), "██"));
    }
    text.push_str("\n\n");

    let source = match theme::load::resolve(options.theme.as_deref(), &env) {
        Ok(source) => source,
        Err(error) => {
            text.push_str(&format!("{error}; using the terminal's own colours\n"));
            theme::Source::Terminal
        }
    };
    let theme = Theme::new(&source, depth, &palette);
    text.push_str(&show_theme(&theme, paint));
    text.push('\n');
    text.push_str(&show_components(&theme, options.graph_symbol, depth));
    print(&text, ExitCode::SUCCESS)
}

/// The theme's roles, accents and gradients, each line on its background.
fn show_theme(theme: &Theme, paint: Paint) -> String {
    let named = |items: &[(&str, TermColor)]| -> String {
        items.iter().map(|(name, color)| paint.fg(*color, name) + " ").collect()
    };
    let selected = paint.bg(theme.selection, &paint.fg(theme.selection_text, " selected row "));
    let lines = [
        format!("theme {}", theme.name),
        named(&[
            ("text", theme.text),
            ("faint", theme.faint),
            ("key", theme.key),
            ("good", theme.good),
            ("warning", theme.warning),
            ("error", theme.error),
        ]) + &selected,
        named(&[
            ("host", theme.accent.host),
            ("bitcoin", theme.accent.bitcoin),
            ("chain", theme.accent.chain),
            ("network", theme.accent.network),
            ("mempool", theme.accent.mempool),
            ("events", theme.accent.events),
        ]),
        named(&[
            ("IPv4", theme.networks.ipv4),
            ("IPv6", theme.networks.ipv6),
            ("onion", theme.networks.onion),
            ("I2P", theme.networks.i2p),
            ("CJDNS", theme.networks.cjdns),
            ("↓", theme.download),
            ("↑", theme.upload),
            ("miner", theme.miner),
        ]),
        format!("usage     {}", meter(&theme.usage, 0.7, theme.faint, paint)),
        format!("download  {}", ramp(&theme.download_graph, paint)),
        format!("upload    {}", ramp(&theme.upload_graph, paint)),
        format!("fee rate  {}", fees(theme, paint)),
    ];
    let mut text = String::new();
    for line in lines {
        text.push_str(&paint.bg(theme.background, &paint.fg(theme.text, &format!(" {line} "))));
        text.push('\n');
    }
    text
}

/// A meter of 40 cells filled to `fill`, the rest faint.
fn meter(gradient: &Gradient, fill: f64, faint: TermColor, paint: Paint) -> String {
    (0..40_u8)
        .map(|i| {
            let position = f64::from(i) / 39.0;
            if position <= fill { paint.fg(gradient.at(percent(i, 39)), "■") } else { paint.fg(faint, "■") }
        })
        .collect()
}

/// A gradient across 50 cells.
fn ramp(gradient: &Gradient, paint: Paint) -> String {
    (0..50_u8).map(|i| paint.fg(gradient.at(percent(i, 49)), "█")).collect()
}

/// The fee scale from 1 to 200 sat/vB, logarithmic, with marks at 1, 10 and 100.
fn fees(theme: &Theme, paint: Paint) -> String {
    let mut cells: String =
        (0..50_u8).map(|i| paint.fg(theme.fee_rate(200_f64.powf(f64::from(i) / 49.0)), "█")).collect();
    cells.push_str("  1 … 10 … 100 … 200 sat/vB");
    cells
}

/// `i` of `last` as a percentage.
fn percent(i: u8, last: u8) -> u8 {
    u8::try_from(usize::from(i) * 100 / usize::from(last.max(1))).unwrap_or(100)
}

/// Escape sequences for the detected depth; none at all with no colour.
#[derive(Clone, Copy)]
struct Paint {
    /// The colour depth.
    depth: Depth,
}

impl Paint {
    /// `text` in `color`.
    fn fg(self, color: TermColor, text: &str) -> String {
        self.wrap(color, text, false)
    }

    /// `text` on `color`.
    fn bg(self, color: TermColor, text: &str) -> String {
        self.wrap(color, text, true)
    }

    /// `text` with `color` as foreground or background, put back to the default after.
    fn wrap(self, color: TermColor, text: &str, background: bool) -> String {
        if self.depth == Depth::None {
            return text.to_owned();
        }
        let (base, bright, extended, reset) = if background { (40, 100, 48, 49) } else { (30, 90, 38, 39) };
        let code = match color {
            TermColor::Default => return text.to_owned(),
            TermColor::Ansi(i) if i < 8 => format!("{}", base + u16::from(i)),
            TermColor::Ansi(i) => format!("{}", bright + u16::from(i) - 8),
            TermColor::Indexed(i) => format!("{extended};5;{i}"),
            TermColor::Rgb(rgb) => format!("{extended};2;{};{};{}", rgb.0, rgb.1, rgb.2),
        };
        // A colour of the same kind inside this one ends by resetting to the default: this one is set
        // again there, so the rest of the text keeps it.
        let inner = text.replace(&format!("\x1b[{reset}m"), &format!("\x1b[{code}m"));
        format!("\x1b[{code}m{inner}\x1b[{reset}m")
    }
}

/// A panel of every component, drawn by ratatui into a buffer and printed with escape sequences.
fn show_components(theme: &Theme, symbols: Symbols, depth: Depth) -> String {
    let styles = theme.styles();
    let width = 64_u16;
    let inner = usize::from(width) - 4;
    let wave = |phase: f64, n: usize| -> Vec<f64> {
        (0..n).map(|i| 0.5 + 0.45 * (f64::from(u32::try_from(i).unwrap_or(0)) / 6.0 + phase).sin()).collect()
    };
    let label = |text: &'static str| Span::styled(text, styles.label);
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut meter_line = vec![label("Memory  ")];
    meter_line.extend(widgets::meter(0.71, 30, &theme.usage, theme.faint, symbols));
    meter_line.push(Span::raw(" 71%"));
    lines.push(Line::from(meter_line));
    let mut spark = vec![label("CPU     ")];
    spark.extend(widgets::trail(&wave(0.0, 60), 30, &theme.usage, symbols));
    lines.push(Line::from(spark));
    let bands: Vec<(f64, TermColor)> = [(1.0, 9.0), (2.0, 6.0), (5.0, 4.0), (20.0, 2.0), (100.0, 1.0), (1000.0, 0.5)]
        .iter()
        .map(|&(rate, size)| (size, theme.fee_rate(rate)))
        .collect();
    let mut stacked = vec![label("Bands   ")];
    stacked.extend(widgets::stacked_bar(&bands, 30));
    lines.push(Line::from(stacked));
    lines.push(Line::from(vec![label("Largest "), widgets::bar(0.42, 30, theme.fee_rate(12.0), symbols)]));
    lines.push(Line::from(vec![Span::styled("↓ ", Style::new().fg(theme.download.into())), label("download")]));
    lines.extend(widgets::graph(&wave(0.0, inner * 2), inner, 3, &theme.download_graph, Direction::Up, symbols));
    lines.extend(widgets::graph(&wave(1.5, inner * 2), inner, 2, &theme.upload_graph, Direction::Down, symbols));
    lines.push(Line::from(vec![Span::styled("↑ ", Style::new().fg(theme.upload.into())), label("upload")]));

    let height = u16::try_from(lines.len()).unwrap_or(0) + 2;
    let area = Rect::new(0, 0, width, height);
    let mut buffer = Buffer::empty(area);
    buffer.set_style(area, styles.base);
    let set = symbols.to_string();
    let block = widgets::panel_with_hints("Components", theme.accent.mempool, &[("", set.as_str())], &styles, symbols);
    Paragraph::new(lines).block(block).render(area, &mut buffer);
    dump(&buffer, depth)
}

/// The buffer's cells as text with escape sequences; none at all with no colour.
fn dump(buffer: &Buffer, depth: Depth) -> String {
    let mut text = String::new();
    for y in 0..buffer.area.height {
        let mut current = None;
        for x in 0..buffer.area.width {
            let cell = &buffer[(x, y)];
            let style = (cell.fg, cell.bg, cell.modifier);
            if depth != Depth::None && current != Some(style) {
                text.push_str(&sgr(cell.fg, cell.bg, cell.modifier));
                current = Some(style);
            }
            text.push_str(cell.symbol());
        }
        if depth != Depth::None {
            text.push_str("\x1b[0m");
        }
        text.push('\n');
    }
    text
}

/// The escape sequence for a cell's colours and emphasis.
fn sgr(fg: Color, bg: Color, modifier: Modifier) -> String {
    let code = |color: Color, background: bool| -> String {
        let (base, bright, extended, reset) = if background { (40, 100, 48, 49) } else { (30, 90, 38, 39) };
        let named = |i: u16| if i < 8 { format!("{}", base + i) } else { format!("{}", bright + i - 8) };
        match color {
            Color::Reset => format!("{reset}"),
            Color::Black => named(0),
            Color::Red => named(1),
            Color::Green => named(2),
            Color::Yellow => named(3),
            Color::Blue => named(4),
            Color::Magenta => named(5),
            Color::Cyan => named(6),
            Color::Gray => named(7),
            Color::DarkGray => named(8),
            Color::LightRed => named(9),
            Color::LightGreen => named(10),
            Color::LightYellow => named(11),
            Color::LightBlue => named(12),
            Color::LightMagenta => named(13),
            Color::LightCyan => named(14),
            Color::White => named(15),
            Color::Indexed(i) => format!("{extended};5;{i}"),
            Color::Rgb(r, g, b) => format!("{extended};2;{r};{g};{b}"),
        }
    };
    let mut codes = vec!["0".to_owned(), code(fg, false), code(bg, true)];
    if modifier.contains(Modifier::BOLD) {
        codes.push("1".to_owned());
    }
    if modifier.contains(Modifier::DIM) {
        codes.push("2".to_owned());
    }
    format!("\x1b[{}m", codes.join(";"))
}

/// Writes `text` to stdout and returns `code`, or a failure if it can't be written.
fn print(text: &str, code: ExitCode) -> ExitCode {
    let mut out = io::stdout();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Ok(()) => code,
        Err(_) => ExitCode::FAILURE,
    }
}
