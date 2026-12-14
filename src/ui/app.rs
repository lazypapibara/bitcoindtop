//! The application's state and its keys: which screen is shown, whether the help is open,
//! and what the footer bar reports. Keys are turned into changes here, with no terminal involved, so
//! every key is tested.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::collector::{INTERVAL_STEP, Overview, Update, clamp_interval};
use crate::log::recent::Recent;
use crate::model::events::{Events, PriceWatch, Severity, Source};
use crate::model::history::History;
use crate::model::peers::{self, Sort};
use crate::price::{self, Currency};
use crate::rpc::types::PeerInfo;
use crate::system::Sample;

/// The six screens, in the order of their keys.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Screen {
    /// 1: the dashboard.
    #[default]
    Overview,
    /// 2: the peers.
    Peers,
    /// 3: the mempool.
    Mempool,
    /// 4: recent blocks and the difficulty epoch.
    Blocks,
    /// 5: the node itself.
    Node,
    /// 6: what happened.
    Events,
}

impl Screen {
    /// Every screen, in key order.
    pub const ALL: [Self; 6] = [Self::Overview, Self::Peers, Self::Mempool, Self::Blocks, Self::Node, Self::Events];

    /// Its key, `1` to `6`.
    pub fn key(self) -> char {
        match self {
            Self::Overview => '1',
            Self::Peers => '2',
            Self::Mempool => '3',
            Self::Blocks => '4',
            Self::Node => '5',
            Self::Events => '6',
        }
    }

    /// The screen named `name`, in any case, such as `node` (`--screen`).
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|screen| screen.name().eq_ignore_ascii_case(name))
    }

    /// Its name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Peers => "Peers",
            Self::Mempool => "Mempool",
            Self::Blocks => "Blocks",
            Self::Node => "Node",
            Self::Events => "Events",
        }
    }

    /// Its name in the footer of narrower windows.
    pub fn short_name(self) -> &'static str {
        match self {
            Self::Overview => "Ovw",
            Self::Peers => "Peers",
            Self::Mempool => "Mem",
            Self::Blocks => "Blk",
            Self::Node => "Node",
            Self::Events => "Evt",
        }
    }

    /// The screen of key `key`.
    fn of_key(key: char) -> Option<Self> {
        Self::ALL.into_iter().find(|screen| screen.key() == key)
    }

    /// The next screen, or the previous with `back`, wrapping around.
    fn step(self, back: bool) -> Self {
        let i = Self::ALL.iter().position(|&s| s == self).unwrap_or(0);
        let n = Self::ALL.len();
        let next = if back { (i + n - 1) % n } else { (i + 1) % n };
        Self::ALL.get(next).copied().unwrap_or_default()
    }
}

/// What the footer bar reports about the node and bitcoindtop itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// The node's version, such as `31.0.0`, once known.
    pub version: Option<String>,
    /// Its chain, such as `mainnet`, once known.
    pub chain: Option<String>,
    /// Seconds since the data was last updated, once it has been.
    pub updated: Option<u64>,
    /// Warnings and errors since startup.
    pub alerts: usize,
}

impl Status {
    /// The status of a node of `version` (such as 310000) on `chain`, as `getblockchaininfo` names it.
    pub fn of_node(version: u64, chain: &str) -> Self {
        let chain = match chain {
            "main" => "mainnet".to_owned(),
            "test" => "testnet".to_owned(),
            other => crate::sanitize::for_screen(other).into_owned(),
        };
        Self { version: Some(crate::rpc::info::format_version(version)), chain: Some(chain), ..Self::default() }
    }
}

/// What a key asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Nothing changed.
    None,
    /// Something changed: draw again.
    Redraw,
    /// Leave bitcoindtop.
    Quit,
}

/// How many rows Page Up and Page Down move the selection.
const PAGE: usize = 10;

/// The Peers screen's state: its sort, the selected peer, whether its detail is open, and the
/// extended view with how far it is scrolled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PeersView {
    /// The table's order.
    pub sort: Sort,
    /// The selected peer's id, once one is chosen; it follows the peer when the order changes.
    pub selected: Option<u64>,
    /// The selected row, for when that peer has gone: the selection stays where it was.
    pub row: usize,
    /// Whether the selected peer's detail fills the screen.
    pub detail: bool,
    /// Whether the table shows every field (`x`).
    pub extended: bool,
    /// The extended view's first scrolled column.
    pub column: usize,
}

/// The longest search on the Events screen, in characters.
pub const SEARCH_CHARS: usize = 64;

/// Which events the Events screen lists, which is selected, and what is open over the list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EventsView {
    /// The least severity listed (`f`).
    pub severity: Severity,
    /// The one source listed, or both (`s`).
    pub source: Option<Source>,
    /// Text the events must contain, any case (`/`).
    pub search: String,
    /// Whether keys go into the search.
    pub typing: bool,
    /// The selected event: whether it is the UI's (the price) rather than the collector's, and its id.
    pub selected: Option<(bool, u64)>,
    /// The selected row, for when that event has gone.
    pub row: usize,
    /// Whether the selected event's detail fills the screen; never set while it stands beside the
    /// list.
    pub detail: bool,
    /// Whether the node's log is shown raw instead of the list (`r`).
    pub raw: bool,
}

/// What a kept width belongs to: a screen, one of its panels, and the panel's form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WidthKey {
    /// The screen, by name.
    pub screen: &'static str,
    /// The panel, by its place among the screen's panels.
    pub panel: u8,
    /// Whether the panel is in its full or wide form.
    pub full: bool,
}

/// What drawing a frame finds and leaves for the keys and the next frame: how far a table can
/// scroll, which layout a screen took, the widths panels have needed, whether the frame shows
/// something that changes every second. Drawing takes the app as it is, so these are set through
/// cells.
#[derive(Debug, Default)]
pub struct ViewState {
    /// How far the extended peer view can scroll at the window's width, as it was last drawn: the
    /// first column that still shows every column after it.
    pub peers_scroll: Cell<usize>,
    /// Whether the Peers screen, as it was last drawn, had the selected peer's detail beside the
    /// table, where `Enter` has nothing to open.
    pub peers_beside: Cell<bool>,
    /// The widest each panel has needed since the window last changed size, so a value that
    /// grows and shrinks by a character doesn't move the borders at every reading.
    pub widths: RefCell<Vec<(WidthKey, u16)>>,
    /// The window's size when [`ViewState::widths`] was last emptied.
    pub widths_size: Cell<(u16, u16)>,
    /// Whether the Events screen, as it was last drawn, had the detail beside the list, where
    /// `Enter` and `Esc` have nothing to open or close.
    pub events_beside: Cell<bool>,
    /// Whether the Node screen, as it was last drawn, showed every panel, so `Enter` has nothing
    /// to open.
    pub node_all: Cell<bool>,
    /// Whether the frame last drawn showed something that changes every second, such as an age
    /// in seconds, so the next second needs a frame too; otherwise frames come with the data, a
    /// key, a new minute or the data going stale.
    pub ticking: Cell<bool>,
    /// The overview's star as last laid out, painted again while what it was laid out for stays
    /// the same.
    pub(super) star: RefCell<Option<super::overview::star::Layout>>,
}

/// The state the screens are drawn from.
#[derive(Debug, Default)]
pub struct App {
    /// The screen shown.
    pub screen: Screen,
    /// Whether the help is open over it.
    pub help: bool,
    /// What the footer reports.
    pub status: Status,
    /// One line about the terminal and the choices made for it, for the help: theme, colours and
    /// graph symbols.
    pub about: String,
    /// The last reading of the node.
    pub overview: Option<Box<Overview>>,
    /// The last reading of the host.
    pub system: Option<Box<Sample>>,
    /// The node's histories and each peer's traffic, built from the readings as they arrive.
    pub histories: super::histories::Histories,
    /// CPU usage, one sample per reading of the host.
    pub cpu: History,
    /// Bytes per second read from the data directory's disk, one sample per reading of the host.
    pub disk_read: History,
    /// Bytes per second written to it.
    pub disk_write: History,
    /// The price.
    pub price: price::State,
    /// The currency the price is shown in.
    pub currency: Currency,
    /// Events found here rather than by the collector: the price source failing and coming back.
    /// The Events screen shows them with the collector's.
    pub events: Events,
    /// The price fetches so far, to find those events.
    pub price_watch: PriceWatch,
    /// Whether bitcoindtop's own log is open over the screen.
    pub log_open: bool,
    /// The log's records, copied when it is open and has changed.
    pub log: Vec<Recent>,
    /// The log's generation when it was copied.
    pub log_generation: u64,
    /// Seconds since 1970 at the last refresh, for ages on screen.
    pub now: u64,
    /// Seconds on the session clock at the last refresh, where the graphs end when readings stop.
    pub clock: f64,
    /// How often the node is read; `+` and `-` change it.
    pub interval: Duration,
    /// The Peers screen's state.
    pub peers: PeersView,
    /// The Events screen's state.
    pub events_view: EventsView,
    /// `--hide-addresses`: peer addresses are never drawn.
    pub hide_addresses: bool,
    /// Whether the Node screen's other panels, those that didn't fit, fill the screen (`Enter`).
    pub node_more: bool,
    /// What the last frame drawn found, for the keys and the next frame.
    pub view: ViewState,
}

impl App {
    /// Takes in what a background thread read.
    pub fn apply(&mut self, update: Update) {
        match update {
            Update::Overview(overview) => {
                self.histories.take(&overview);
                self.overview = Some(overview);
            }
            Update::System(sample) => {
                if let Some((total, _)) = &sample.cpu {
                    self.cpu.push(sample.at, *total);
                }
                if let Some((read, written)) = sample.disk_io {
                    self.disk_read.push(sample.at, read);
                    self.disk_write.push(sample.at, written);
                }
                self.system = Some(sample);
            }
            Update::Price(result) => {
                let now = crate::time::now();
                if let Some(kind) = self.price_watch.fetch(result.is_ok(), now) {
                    self.events.push(now, kind);
                }
                self.price.record(result, Instant::now());
            }
        }
    }

    /// Brings the footer's freshness and alerts up to `now`, seconds since 1970.
    pub fn refresh(&mut self, now: u64) {
        self.now = now;
        if let Some(overview) = &self.overview {
            self.status.updated = overview.updated.map(|at| now.saturating_sub(at));
        }
        // Every warning and error since startup, the node's failures included.
        self.status.alerts = usize::try_from(crate::log::recent::alerts()).unwrap_or(usize::MAX);
        let generation = crate::log::recent::generation();
        if self.log_open && generation != self.log_generation {
            self.log = crate::log::recent::recent();
            self.log_generation = generation;
        }
    }

    /// Whether the data is late: no read for three intervals, or six seconds at least. The footer
    /// shows its age only then.
    pub fn stale(&self) -> bool {
        let late = (self.interval.as_secs_f64() * 3.0).max(6.0);
        self.status.updated.is_some_and(|age| age as f64 > late)
    }

    /// The peers in the table's order.
    pub fn sorted_peers(&self) -> Vec<&PeerInfo> {
        self.overview.as_ref().map_or_else(Vec::new, |o| peers::sorted(o.peer_list.peers(), self.peers.sort))
    }

    /// The selected row of `sorted`: the selected peer's, or the remembered row when that peer has
    /// gone; `None` when there are no peers.
    pub fn selected_row(&self, sorted: &[&PeerInfo]) -> Option<usize> {
        let last = sorted.len().checked_sub(1)?;
        let by_id = self.peers.selected.and_then(|id| sorted.iter().position(|p| p.id == id));
        Some(by_id.unwrap_or(self.peers.row.min(last)))
    }

    /// The Peers screen's keys: moving the selection, sorting, opening and closing the detail, and
    /// the extended view, switched with `x` and scrolled with ← and →.
    fn peers_key(&mut self, code: KeyCode) -> Option<Action> {
        let (ids, row) = {
            let sorted = self.sorted_peers();
            (sorted.iter().map(|p| p.id).collect::<Vec<u64>>(), self.selected_row(&sorted))
        };
        let last = ids.len().saturating_sub(1);
        let target = match code {
            KeyCode::Up | KeyCode::Char('k') => row.map(|r| r.saturating_sub(1)),
            KeyCode::Down | KeyCode::Char('j') => row.map(|r| (r + 1).min(last)),
            KeyCode::PageUp => row.map(|r| r.saturating_sub(PAGE)),
            KeyCode::PageDown => row.map(|r| (r + PAGE).min(last)),
            KeyCode::Home => row.map(|_| 0),
            KeyCode::End => row.map(|_| last),
            KeyCode::Char('s') => {
                let id = row.and_then(|r| ids.get(r)).copied();
                self.peers.sort = self.peers.sort.next();
                self.peers.selected = id;
                return Some(Action::Redraw);
            }
            KeyCode::Enter if row.is_some() && !self.view.peers_beside.get() => {
                // Held by id, so the detail stays on this peer when a new ping moves its row.
                self.peers.selected = row.and_then(|r| ids.get(r)).copied();
                self.peers.detail = true;
                return Some(Action::Redraw);
            }
            KeyCode::Esc | KeyCode::Left | KeyCode::Backspace if self.peers.detail => {
                self.peers.detail = false;
                return Some(Action::Redraw);
            }
            KeyCode::Char('x') if !self.peers.detail => {
                self.peers.extended = !self.peers.extended;
                return Some(Action::Redraw);
            }
            KeyCode::Esc if self.peers.extended && !self.peers.detail => {
                self.peers.extended = false;
                return Some(Action::Redraw);
            }
            KeyCode::Left | KeyCode::Char('h') if self.peers.extended && !self.peers.detail => {
                let column = self.peers.column.min(self.view.peers_scroll.get());
                self.peers.column = column.saturating_sub(1);
                return Some(if column == 0 { Action::None } else { Action::Redraw });
            }
            KeyCode::Right | KeyCode::Char('l') if self.peers.extended && !self.peers.detail => {
                let column = self.peers.column.min(self.view.peers_scroll.get());
                self.peers.column = (column + 1).min(self.view.peers_scroll.get());
                return Some(if self.peers.column == column { Action::None } else { Action::Redraw });
            }
            _ => return None,
        };
        let target = target?;
        self.peers.row = target;
        self.peers.selected = ids.get(target).copied();
        Some(if row == Some(target) { Action::None } else { Action::Redraw })
    }

    /// The Events screen's keys: the search while it is typed, then the filters, the raw log, the
    /// selection and the detail.
    fn events_key(&mut self, code: KeyCode) -> Option<Action> {
        let view = &mut self.events_view;
        if view.typing {
            match code {
                KeyCode::Char(c) if view.search.chars().count() < SEARCH_CHARS && !c.is_control() => {
                    view.search.push(c)
                }
                KeyCode::Backspace => {
                    view.search.pop();
                }
                KeyCode::Enter => view.typing = false,
                KeyCode::Esc => {
                    view.typing = false;
                    view.search.clear();
                }
                _ => return Some(Action::None),
            }
            return Some(Action::Redraw);
        }
        match code {
            KeyCode::Char('/') => {
                view.typing = true;
                view.detail = false;
                view.raw = false;
                return Some(Action::Redraw);
            }
            KeyCode::Char('f') => {
                view.severity = match view.severity {
                    Severity::Info => Severity::Warning,
                    Severity::Warning => Severity::Error,
                    Severity::Error => Severity::Info,
                };
                return Some(Action::Redraw);
            }
            KeyCode::Char('s') => {
                view.source = match view.source {
                    None => Some(Source::Rpc),
                    Some(Source::Rpc) => Some(Source::Log),
                    Some(Source::Log) => None,
                };
                return Some(Action::Redraw);
            }
            KeyCode::Char('r') => {
                view.raw = !view.raw;
                view.detail = false;
                return Some(Action::Redraw);
            }
            KeyCode::Esc if view.detail && !self.view.events_beside.get() => {
                view.detail = false;
                return Some(Action::Redraw);
            }
            KeyCode::Esc if view.raw => {
                view.raw = false;
                return Some(Action::Redraw);
            }
            KeyCode::Esc if !view.search.is_empty() => {
                view.search.clear();
                return Some(Action::Redraw);
            }
            _ => {}
        }
        if self.events_view.raw {
            return None;
        }
        let (keys, row) = {
            let rows = super::events::rows(self);
            let keys: Vec<(bool, u64)> = rows.iter().map(|r| r.key).collect();
            let row = super::events::selected_row(&self.events_view, &keys);
            (keys, row)
        };
        let last = keys.len().saturating_sub(1);
        let target = match code {
            KeyCode::Up | KeyCode::Char('k') => row.map(|r| r.saturating_sub(1)),
            KeyCode::Down | KeyCode::Char('j') => row.map(|r| (r + 1).min(last)),
            KeyCode::PageUp => row.map(|r| r.saturating_sub(PAGE)),
            KeyCode::PageDown => row.map(|r| (r + PAGE).min(last)),
            KeyCode::Home => row.map(|_| 0),
            KeyCode::End => row.map(|_| last),
            KeyCode::Enter if row.is_some() && !self.view.events_beside.get() => {
                self.events_view.detail = true;
                return Some(Action::Redraw);
            }
            KeyCode::Left | KeyCode::Backspace if self.events_view.detail && !self.view.events_beside.get() => {
                self.events_view.detail = false;
                return Some(Action::Redraw);
            }
            _ => return None,
        };
        let target = target?;
        self.events_view.row = target;
        self.events_view.selected = keys.get(target).copied();
        Some(if row == Some(target) { Action::None } else { Action::Redraw })
    }

    /// Applies `key`.
    pub fn key(&mut self, key: KeyEvent) -> Action {
        // Releases and repeats of a key come only from terminals that report them; act on presses.
        if key.kind == KeyEventKind::Release {
            return Action::None;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        // While a search is typed, every other key goes into it; Ctrl+C still quits.
        if self.screen == Screen::Events && self.events_view.typing && !self.help && !self.log_open && !ctrl {
            return self.events_key(key.code).unwrap_or(Action::None);
        }
        match key.code {
            KeyCode::Char('c') if ctrl => Action::Quit,
            KeyCode::Char('q') => Action::Quit,
            KeyCode::Char('?') => {
                self.help = !self.help;
                self.log_open = false;
                Action::Redraw
            }
            KeyCode::Esc if self.help || self.log_open => {
                self.help = false;
                self.log_open = false;
                Action::Redraw
            }
            code if self.screen == Screen::Peers
                && !self.help
                && !self.log_open
                && let Some(action) = self.peers_key(code) =>
            {
                action
            }
            code if self.screen == Screen::Events
                && !self.help
                && !self.log_open
                && let Some(action) = self.events_key(code) =>
            {
                action
            }
            KeyCode::Enter
                if self.screen == Screen::Node && !self.help && !self.log_open && !self.view.node_all.get() =>
            {
                self.node_more = !self.node_more;
                Action::Redraw
            }
            KeyCode::Esc | KeyCode::Left | KeyCode::Backspace
                if self.screen == Screen::Node && !self.help && !self.log_open && self.node_more =>
            {
                self.node_more = false;
                Action::Redraw
            }
            KeyCode::Char('+' | '=') => self.change_interval(true),
            KeyCode::Char('-') => self.change_interval(false),
            KeyCode::Char('L') => {
                self.log_open = !self.log_open;
                self.help = false;
                // Copied at the next refresh.
                self.log_generation = u64::MAX;
                Action::Redraw
            }
            KeyCode::Tab => self.show(self.screen.step(false)),
            KeyCode::BackTab => self.show(self.screen.step(true)),
            KeyCode::Char(c) => Screen::of_key(c).map_or(Action::None, |screen| self.show(screen)),
            _ => Action::None,
        }
    }

    /// Lengthens or shortens the interval by [`INTERVAL_STEP`], within its bounds.
    fn change_interval(&mut self, longer: bool) -> Action {
        let interval = if longer {
            self.interval.saturating_add(INTERVAL_STEP)
        } else {
            self.interval.saturating_sub(INTERVAL_STEP)
        };
        let interval = clamp_interval(interval);
        if interval == self.interval {
            return Action::None;
        }
        self.interval = interval;
        Action::Redraw
    }

    /// Shows `screen`, closing the help and the log.
    fn show(&mut self, screen: Screen) -> Action {
        self.screen = screen;
        self.help = false;
        self.log_open = false;
        Action::Redraw
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key press.
    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    /// `1`–`6` choose a screen; Tab and Shift+Tab step through them, wrapping.
    #[test]
    fn switching_screens() {
        let mut app = App::default();
        assert_eq!(app.key(press(KeyCode::Char('3'))), Action::Redraw);
        assert_eq!(app.screen, Screen::Mempool);
        app.key(press(KeyCode::Char('6')));
        app.key(press(KeyCode::Tab));
        assert_eq!(app.screen, Screen::Overview);
        app.key(press(KeyCode::BackTab));
        assert_eq!(app.screen, Screen::Events);
        assert_eq!(app.key(press(KeyCode::Char('7'))), Action::None);
        assert_eq!(app.screen, Screen::Events);
    }

    /// `?` opens and closes the help, as does Esc; switching screens closes it.
    #[test]
    fn help() {
        let mut app = App::default();
        app.key(press(KeyCode::Char('?')));
        assert!(app.help);
        app.key(press(KeyCode::Char('?')));
        assert!(!app.help);
        app.key(press(KeyCode::Char('?')));
        app.key(press(KeyCode::Esc));
        assert!(!app.help);
        assert_eq!(app.key(press(KeyCode::Esc)), Action::None);
        app.key(press(KeyCode::Char('?')));
        app.key(press(KeyCode::Char('2')));
        assert!(!app.help);
        assert_eq!(app.screen, Screen::Peers);
    }

    /// The Events screen's keys: typing a search takes every key but Ctrl+C, Enter keeps it and Esc
    /// clears it; `f` and `s` step through the filters; `r` and the detail close with Esc, in turn.
    #[test]
    fn events_keys() {
        let mut app = App { screen: Screen::Events, ..App::default() };
        app.key(press(KeyCode::Char('/')));
        for c in ['q', '2', 'r', 'x'] {
            assert_eq!(app.key(press(KeyCode::Char(c))), Action::Redraw);
        }
        assert_eq!((app.screen, app.events_view.search.as_str()), (Screen::Events, "q2rx"));
        app.key(press(KeyCode::Backspace));
        app.key(press(KeyCode::Enter));
        assert!(!app.events_view.typing && app.events_view.search == "q2r");
        app.key(press(KeyCode::Esc));
        assert!(app.events_view.search.is_empty());
        app.key(press(KeyCode::Char('/')));
        for _ in 0..SEARCH_CHARS + 5 {
            app.key(press(KeyCode::Char('a')));
        }
        assert_eq!(app.events_view.search.chars().count(), SEARCH_CHARS);
        assert_eq!(app.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)), Action::Quit);
        app.key(press(KeyCode::Esc));
        assert!(!app.events_view.typing && app.events_view.search.is_empty());
        let severities: Vec<Severity> = (0..3)
            .map(|_| {
                app.key(press(KeyCode::Char('f')));
                app.events_view.severity
            })
            .collect();
        assert_eq!(severities, [Severity::Warning, Severity::Error, Severity::Info]);
        let sources: Vec<Option<Source>> = (0..3)
            .map(|_| {
                app.key(press(KeyCode::Char('s')));
                app.events_view.source
            })
            .collect();
        assert_eq!(sources, [Some(Source::Rpc), Some(Source::Log), None]);
        app.key(press(KeyCode::Char('r')));
        assert!(app.events_view.raw);
        app.key(press(KeyCode::Esc));
        assert!(!app.events_view.raw);
        // With no events there is nothing to open; the screen keys still work.
        assert_eq!(app.key(press(KeyCode::Enter)), Action::None);
        app.key(press(KeyCode::Char('2')));
        assert_eq!(app.screen, Screen::Peers);
    }

    /// `L` opens and closes the log; Esc and switching screens close it.
    #[test]
    fn log() {
        let mut app = App::default();
        app.key(press(KeyCode::Char('L')));
        assert!(app.log_open);
        app.key(press(KeyCode::Esc));
        assert!(!app.log_open);
        app.key(press(KeyCode::Char('L')));
        app.key(press(KeyCode::Char('4')));
        assert!(!app.log_open);
        app.key(press(KeyCode::Char('L')));
        app.refresh(0);
        assert_eq!(app.log.len(), crate::log::recent::recent().len());
    }

    /// `+` and `-` change the interval by half a second, within its bounds.
    #[test]
    fn interval() {
        let mut app = App { interval: Duration::from_millis(2000), ..App::default() };
        assert_eq!(app.key(press(KeyCode::Char('+'))), Action::Redraw);
        assert_eq!(app.interval, Duration::from_millis(2500));
        app.key(press(KeyCode::Char('-')));
        app.key(press(KeyCode::Char('-')));
        assert_eq!(app.interval, Duration::from_millis(1500));
        for _ in 0..10 {
            app.key(press(KeyCode::Char('-')));
        }
        assert_eq!(app.interval, crate::collector::MIN_INTERVAL);
        assert_eq!(app.key(press(KeyCode::Char('-'))), Action::None);
        for _ in 0..40 {
            app.key(press(KeyCode::Char('=')));
        }
        assert_eq!(app.interval, crate::collector::MAX_INTERVAL);
    }

    /// An app on the Peers screen with the simulated node's peers.
    fn with_peers() -> App {
        use crate::rpc::Rpc;
        let peers = crate::rpc::sim::SimulatedNode::at(7200 + 60).request(&crate::rpc::types::GetPeerInfo).unwrap().0;
        let mut overview = Overview::default();
        std::sync::Arc::make_mut(&mut overview.peer_list).update(peers, 0.0, 0);
        App { screen: Screen::Peers, overview: Some(Box::new(overview)), ..App::default() }
    }

    /// The detail opened with Enter alone, before any other key, keeps its peer when a new ping
    /// moves that peer to the bottom of the table.
    #[test]
    fn enter_holds_the_peer() {
        let mut app = with_peers();
        let shown = |app: &App| {
            let sorted = app.sorted_peers();
            app.selected_row(&sorted).and_then(|r| sorted.get(r).map(|p| p.id))
        };
        app.key(press(KeyCode::Enter));
        assert!(app.peers.detail);
        let opened = shown(&app).unwrap();
        let mut overview = app.overview.take().unwrap();
        let mut peers = overview.peer_list.peers().to_vec();
        for peer in peers.iter_mut().filter(|p| p.id == opened) {
            peer.pingtime = Some(f64::MAX);
        }
        std::sync::Arc::make_mut(&mut overview.peer_list).update(peers, 4.0, 4);
        app.overview = Some(overview);
        assert_eq!(app.sorted_peers().last().map(|p| p.id), Some(opened));
        assert_eq!(shown(&app), Some(opened));
    }

    /// The selection moves within the table and follows its peer when the sort changes; Enter
    /// opens the detail and Esc closes it before anything else; other screens ignore these keys.
    #[test]
    fn peers_keys() {
        let mut app = with_peers();
        let ids = |app: &App| app.sorted_peers().iter().map(|p| p.id).collect::<Vec<u64>>();
        let selected = |app: &App| app.selected_row(&app.sorted_peers()).and_then(|r| ids(app).get(r).copied());
        // Fastest ping first.
        assert_eq!(selected(&app), ids(&app).first().copied());
        assert_eq!(app.key(press(KeyCode::Up)), Action::None);
        app.key(press(KeyCode::Down));
        app.key(press(KeyCode::Char('j')));
        assert_eq!(app.peers.row, 2);
        let chosen = selected(&app);
        app.key(press(KeyCode::Char('s')));
        assert_eq!(app.peers.sort, Sort::Age);
        assert_eq!(selected(&app), chosen);
        app.key(press(KeyCode::End));
        assert_eq!(selected(&app), ids(&app).last().copied());
        assert_eq!(app.key(press(KeyCode::PageDown)), Action::None);
        app.key(press(KeyCode::PageUp));
        app.key(press(KeyCode::Home));
        assert_eq!(app.peers.row, 0);
        app.key(press(KeyCode::Enter));
        assert!(app.peers.detail);
        app.key(press(KeyCode::Char('?')));
        app.key(press(KeyCode::Esc));
        assert!(!app.help && app.peers.detail);
        app.key(press(KeyCode::Esc));
        assert!(!app.peers.detail);
        // A peer that leaves gives its row to the next one.
        app.key(press(KeyCode::Down));
        let gone = selected(&app).unwrap();
        let mut overview = app.overview.take().unwrap();
        let rest: Vec<_> = overview.peer_list.peers().iter().filter(|p| p.id != gone).cloned().collect();
        std::sync::Arc::make_mut(&mut overview.peer_list).update(rest, 4.0, 4);
        app.overview = Some(overview);
        assert_eq!(selected(&app), ids(&app).get(1).copied());
        // `x` switches to the extended view, which scrolls only as far as it was last drawn to allow.
        app.key(press(KeyCode::Char('x')));
        assert!(app.peers.extended);
        assert_eq!(app.key(press(KeyCode::Right)), Action::None);
        app.view.peers_scroll.set(2);
        app.key(press(KeyCode::Right));
        app.key(press(KeyCode::Char('l')));
        assert_eq!(app.key(press(KeyCode::Right)), Action::None);
        assert_eq!(app.peers.column, 2);
        app.view.peers_scroll.set(1);
        app.key(press(KeyCode::Left));
        assert_eq!(app.peers.column, 0);
        app.key(press(KeyCode::Char('x')));
        assert!(!app.peers.extended);
        // Elsewhere, `s` and the arrows do nothing.
        app.key(press(KeyCode::Char('4')));
        assert_eq!(app.key(press(KeyCode::Char('s'))), Action::None);
        assert_eq!(app.key(press(KeyCode::Down)), Action::None);
        // With no peers, nothing is selected and Enter opens nothing.
        let mut empty = App { screen: Screen::Peers, ..App::default() };
        assert_eq!(empty.key(press(KeyCode::Enter)), Action::None);
        assert!(!empty.peers.detail);
    }

    /// `q` and Ctrl+C quit; a plain `c` doesn't; releases are ignored.
    #[test]
    fn quitting() {
        let mut app = App::default();
        assert_eq!(app.key(press(KeyCode::Char('q'))), Action::Quit);
        assert_eq!(app.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)), Action::Quit);
        assert_eq!(app.key(press(KeyCode::Char('c'))), Action::None);
        let mut release = press(KeyCode::Char('q'));
        release.kind = KeyEventKind::Release;
        assert_eq!(app.key(release), Action::None);
    }

    /// The node's version and chain as the footer shows them.
    #[test]
    fn node_status() {
        let status = Status::of_node(310_000, "main");
        assert_eq!((status.version.as_deref(), status.chain.as_deref()), (Some("31.0.0"), Some("mainnet")));
        assert_eq!(Status::of_node(300_200, "signet").chain.as_deref(), Some("signet"));
        assert_eq!(Status::of_node(310_000, "x\x1b[2J").chain.as_deref(), Some("x\u{fffd}[2J"));
    }

    /// Keys and names line up.
    #[test]
    fn screens() {
        for (i, screen) in Screen::ALL.iter().enumerate() {
            assert_eq!(screen.key().to_digit(10), u32::try_from(i + 1).ok());
            assert!(screen.short_name().len() <= screen.name().len());
        }
    }
}
