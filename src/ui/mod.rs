//! The terminal user interface: the terminal itself (colour depth, palette, colour conversion), the
//! themes, the graphic components, the layout, the screens and the event loop.

pub mod app;
pub mod blocks;
mod common;
pub mod events;
pub mod layout;
pub mod mempool;
pub mod node;
pub mod overview;
pub mod peers;
pub mod screens;
pub mod term;
pub mod theme;
pub mod tui;
pub mod widgets;

use std::io;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, mpsc};

use app::{App, Screen, Status};
use term::palette::Palette;
use theme::{Source, Theme};
use widgets::Symbols;

/// What the dashboard is drawn with: the terminal options, the theme and the graph symbols.
#[derive(Clone, Debug)]
pub struct Setup {
    /// Colour depth and palette query.
    pub term: term::Options,
    /// The theme's colours.
    pub theme: Source,
    /// The graph symbols.
    pub symbols: Symbols,
    /// How often the node is read, until `+` and `-` change it.
    pub interval: std::time::Duration,
    /// The screen shown first (`--screen`).
    pub screen: Screen,
}

/// Where the dashboard's data comes from.
pub struct Sources<R> {
    /// The node, real or simulated.
    pub rpc: R,
    /// The node's data directory, when it is on this host, for the free disk space.
    pub datadir: Option<PathBuf>,
    /// Where the price comes from.
    pub price: crate::price::Route,
    /// The currency it is shown in.
    pub currency: crate::price::Currency,
    /// `--hide-addresses`: peer addresses are never drawn.
    pub hide_addresses: bool,
    /// Where the node writes its log, when it is on this host, so the log can be read.
    pub node_log: Option<PathBuf>,
}

/// Looks at the terminal, builds the theme for it, starts the background threads and runs the
/// dashboard until the user quits.
pub fn run<R: crate::rpc::Rpc + Send + 'static>(setup: &Setup, status: Status, sources: Sources<R>) -> io::Result<()> {
    // From here on a signal puts the terminal back before the process ends.
    tui::watch_signals()?;
    let env = |name: &str| std::env::var_os(name);
    let (depth, reason) = term::detect(setup.term.color, env);
    // Without colour, the palette is of no use: no query, and no wait for it.
    let query = if setup.term.palette_query && depth != term::Depth::None {
        term::tty::query_palette(term::in_tmux(&env), term::tty::DEFAULT_TIMEOUT).unwrap_or_else(|error| {
            crate::warn!("palette query failed: {error}");
            term::tty::Query { palette: Palette::default(), complete: true }
        })
    } else {
        term::tty::Query { palette: Palette::default(), complete: true }
    };
    let palette = query.palette;
    let theme = Theme::new(&setup.theme, depth, &palette);
    let name = crate::sanitize::for_screen(&theme.name).into_owned();
    crate::info!(
        "terminal: colours {depth} (from {reason}), palette {} of 18, theme {name}, {} symbols",
        palette.reported(),
        setup.symbols
    );
    let about = format!("Theme {name} · colours {depth} (from {reason}) · {} graphs", setup.symbols);
    let interval = crate::collector::clamp_interval(setup.interval);
    let mut app = App {
        status,
        about,
        currency: sources.currency,
        interval,
        hide_addresses: sources.hide_addresses,
        screen: setup.screen,
        ..App::default()
    };
    // The threads stop on their own once the dashboard drops its ends of the channels.
    let (updates, received) = mpsc::sync_channel(crate::collector::UPDATES_QUEUED);
    let (commands, taken) = mpsc::channel();
    crate::collector::spawn(sources.rpc, interval, sources.hide_addresses, sources.node_log, updates.clone(), taken)?;
    if app.screen != Screen::default() && commands.send(crate::collector::Command::Show(app.screen)).is_err() {
        crate::warn!("the collector has stopped");
    }
    let (system_interval, intervals) = mpsc::channel();
    let host_details = Arc::new(AtomicBool::new(app.screen == Screen::Node));
    crate::collector::spawn_system(sources.datadir, interval, intervals, Arc::clone(&host_details), updates.clone())?;
    let (stop_price, price_stop) = mpsc::channel();
    let price = crate::collector::spawn_price(sources.price, updates, price_stop)?;
    let channels = tui::Channels {
        updates: &received,
        commands: &commands,
        system_interval: &system_interval,
        host_details: &host_details,
    };
    let result = tui::run(&mut app, &theme, setup.symbols, &channels, !query.complete);
    // Wakes the price thread from its wait, so it ends and wipes its credentials before the process
    // does; one in the middle of a fetch isn't waited for longer than a moment.
    drop(stop_price);
    if let Some(price) = price {
        let deadline = std::time::Instant::now() + PRICE_STOP_WAIT;
        while !price.is_finished() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    result
}

/// How long the dashboard waits, on closing, for the price thread to end.
const PRICE_STOP_WAIT: std::time::Duration = std::time::Duration::from_millis(250);
