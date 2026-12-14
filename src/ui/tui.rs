//! The full-screen session on the real terminal, and the event loop.
//!
//! The session puts the terminal in raw mode on the alternate screen with the cursor hidden, and
//! puts it back however it ends: when dropped, through the panic hook if anything panics, and on
//! SIGTERM, SIGINT, SIGHUP or SIGQUIT sent to the process. The loop redraws only when the
//! screen would change: new data, a key, a resize (at once), or a second passing while the
//! screen shows an age in seconds. Between those it sleeps in `poll`; it never spins.

use std::io::{self, Stdout, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers};
use crossterm::{cursor, execute, terminal};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use super::app::{Action, App, Screen};
use super::screens;
use super::theme::Theme;
use super::widgets::Symbols;
use crate::collector::{Command, Update};
use crate::{log, time};

/// How long a signal waits for the terminal to be put back before it ends the process anyway.
const RESTORE_WAIT: Duration = Duration::from_millis(200);

/// How long after a palette query cut short by its timeout keys are taken for late replies.
const LATE_REPLIES: Duration = Duration::from_secs(1);

/// The signals that end bitcoindtop with the terminal put back.
const ENDING_SIGNALS: [i32; 4] = [
    signal_hook::consts::SIGTERM,
    signal_hook::consts::SIGINT,
    signal_hook::consts::SIGHUP,
    signal_hook::consts::SIGQUIT,
];

/// Starts a thread that, on a signal that ends the process, puts the terminal back and then lets
/// the signal do what it would have done. Raw mode turns Ctrl+C into a key, so these
/// come from outside: `kill`, a `timeout` wrapper, a service manager, a closed terminal. The
/// process can't simply exit, which would skip the other threads' cleanup and is forbidden for that
/// reason; the signal's default action ends it as it would have without bitcoindtop's help.
///
/// The restore runs on a thread of its own and is waited for 200 ms at most: a terminal
/// that has stopped reading, such as a hung SSH session, blocks the drawing thread in a write while
/// it holds stdout, and the restore would wait for it forever. The signal must end the process all
/// the same; raw mode is turned off first, before anything is written.
pub fn watch_signals() -> io::Result<()> {
    let mut signals = signal_hook::iterator::Signals::new(ENDING_SIGNALS)?;
    log::crash::spawn("signals", move || {
        if let Some(signal) = signals.forever().next() {
            crate::info!("signal {signal}: putting the terminal back and ending");
            let (done, restored) = std::sync::mpsc::channel();
            let restoring = log::crash::spawn("restore", move || {
                log::crash::restore();
                // Nobody listens any more if the signals thread stopped waiting: nothing to do then.
                if done.send(()).is_err() {
                    crate::debug!("the terminal was put back after the wait");
                }
            });
            if restoring.is_err() || restored.recv_timeout(RESTORE_WAIT).is_err() {
                crate::warn!("the terminal wasn't put back in time; ending anyway");
            }
            if let Err(error) = signal_hook::low_level::emulate_default_handler(signal) {
                crate::error!("couldn't end on signal {signal}: {error}");
            }
        }
    })?;
    Ok(())
}

/// Puts the terminal back: raw mode off, the main screen back, the cursor shown. Each step is tried
/// even if an earlier one failed, since a half-restored terminal is worse than an error.
fn restore_terminal() {
    let raw = terminal::disable_raw_mode();
    let screen = execute!(io::stdout(), terminal::LeaveAlternateScreen, cursor::Show);
    if let Err(error) = raw.and(screen) {
        crate::warn!("couldn't restore the terminal: {error}");
    }
}

/// The terminal in full-screen mode until dropped.
struct Session;

impl Session {
    /// Enters raw mode and the alternate screen, and registers the restore with the panic hook.
    fn enter() -> io::Result<Self> {
        log::crash::set_restore(restore_terminal);
        terminal::enable_raw_mode()?;
        // From here on, dropping the session restores whatever was changed.
        let session = Self;
        execute!(
            io::stdout(),
            terminal::EnterAlternateScreen,
            cursor::Hide,
            terminal::Clear(terminal::ClearType::All)
        )?;
        Ok(session)
    }
}

impl Drop for Session {
    /// Restores the terminal, unless the panic hook already did.
    fn drop(&mut self) {
        log::crash::restore();
    }
}

/// How long until the next whole second of the clock, when ages and clocks change.
fn until_next_second() -> Duration {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    Duration::from_secs(1).saturating_sub(Duration::from_nanos(u64::from(now.subsec_nanos())))
}

/// Whether a second that passed with no update or key (`ticked`) calls for a frame: the last frame
/// showed an age in seconds (`ticking`), a minute of the clock has passed, or the data
/// became late or caught up, which shows or hides the footer's age. `now` and `shown` are the
/// minute and the data's lateness at present and in the last frame. Without a tick, nothing.
fn redraw_due(ticked: bool, ticking: bool, now: (u64, bool), shown: (u64, bool)) -> bool {
    ticked && (ticking || now != shown)
}

/// Whether `key` quits: the only keys taken while late replies may still arrive, since no reply
/// holds them.
fn quits(key: &KeyEvent) -> bool {
    matches!(key.code, KeyCode::Char('q'))
        || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
}

/// How the dashboard talks to the background threads.
pub struct Channels<'a> {
    /// What they send.
    pub updates: &'a Receiver<Update>,
    /// The screen shown and the interval, for the collector.
    pub commands: &'a Sender<Command>,
    /// A new interval, for the host's reader.
    pub system_interval: &'a Sender<Duration>,
    /// Whether the host's reader reads the disks and processes: while the Node screen is open.
    pub host_details: &'a AtomicBool,
}

/// Runs the dashboard on the terminal until the user quits or a thread crashes, taking in what the
/// background threads send and telling them the screen shown and the interval, through `channels`.
/// With `late_replies`, the palette query ended at its timeout, so its replies may still be on their
/// way: for a second, keys other than quitting are dropped rather than taken for the user's.
pub fn run(
    app: &mut App,
    theme: &Theme,
    symbols: Symbols,
    channels: &Channels<'_>,
    late_replies: bool,
) -> io::Result<()> {
    let Channels { updates, commands, system_interval, host_details } = *channels;
    let _session = Session::enter()?;
    let replies_until = late_replies.then(|| Instant::now() + LATE_REPLIES);
    let mut dropped = 0_usize;
    // ratatui's own `clear` would ask the terminal where the cursor is, and wait up to two seconds
    // for a terminal that doesn't say: the session has already cleared the screen.
    let mut terminal: Terminal<CrosstermBackend<Stdout>> = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let mut dirty = true;
    // A second has passed with no key: a frame then only if the screen would change.
    let mut tick = false;
    // The minute and the data's lateness the last frame showed.
    let (mut shown_minute, mut shown_stale) = (0, false);
    loop {
        if log::crash::crashed().is_some() {
            return Ok(());
        }
        while let Ok(update) = updates.try_recv() {
            app.apply(update);
            dirty = true;
        }
        let now = time::now();
        app.refresh(now);
        app.clock = time::session().as_secs_f64();
        let (minute, stale) = (now / 60, app.stale());
        if redraw_due(tick, app.view.ticking.get(), (minute, stale), (shown_minute, shown_stale)) {
            dirty = true;
        }
        tick = false;
        if dirty {
            terminal.draw(|frame| screens::draw(frame, app, theme, symbols))?;
            io::stdout().flush()?;
            (shown_minute, shown_stale, dirty) = (minute, stale, false);
        }
        if !event::poll(until_next_second())? {
            tick = true;
            continue;
        }
        match event::read()? {
            Event::Key(key) if replies_until.is_some_and(|until| Instant::now() < until) && !quits(&key) => {
                dropped += 1;
                if dropped == 1 {
                    crate::debug!("keys dropped while late palette replies may arrive");
                }
            }
            Event::Key(key) => {
                let (shown, interval) = (app.screen, app.interval);
                match app.key(key) {
                    Action::Quit => return Ok(()),
                    Action::Redraw => dirty = true,
                    Action::None => {}
                }
                // A closed channel means the collector stopped; the dashboard carries on without it.
                let mut sent = Ok(());
                if app.screen != shown {
                    host_details.store(app.screen == Screen::Node, Ordering::Relaxed);
                    sent = commands.send(Command::Show(app.screen));
                }
                if app.interval != interval {
                    // Both readers take the new interval at once, so every graph keeps one pace.
                    sent = sent.and(commands.send(Command::Interval(app.interval)));
                    if system_interval.send(app.interval).is_err() {
                        crate::warn!("the host's reader has stopped");
                    }
                }
                if sent.is_err() {
                    crate::warn!("the collector has stopped");
                }
            }
            Event::Resize(..) => {
                terminal.autoresize()?;
                dirty = true;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The wait ends within a second.
    #[test]
    fn next_second() {
        let wait = until_next_second();
        assert!(wait <= Duration::from_secs(1));
    }

    /// A tick draws only when the screen would change; without a tick, nothing draws here.
    #[test]
    fn redraws() {
        let fresh = (100, false);
        // (ticked, ticking, now, shown, due)
        let cases = [
            (true, false, fresh, fresh, false),           // a second, nothing in seconds on screen
            (true, true, fresh, fresh, true),             // a second, an age in seconds on screen
            (true, false, (101, false), fresh, true),     // a new minute
            (true, false, (100, true), fresh, true),      // the data has just become late
            (true, true, (100, true), (100, true), true), // late: the footer counts seconds
            (true, false, fresh, (100, true), true),      // the data has caught up
            (false, true, (101, true), fresh, false),     // no second has passed
        ];
        for (ticked, ticking, now, shown, due) in cases {
            assert_eq!(redraw_due(ticked, ticking, now, shown), due, "{ticked} {ticking} {now:?} {shown:?}");
        }
    }

    /// While late replies may arrive, only q and Ctrl+C are taken: no reply holds them, while the
    /// digits of `4;1;rgb:…` would switch screens.
    #[test]
    fn quitting_keys() {
        assert!(quits(&KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)));
        assert!(quits(&KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
        for c in "4;1;rgb:ffff/0000/0000\\]?c".chars() {
            assert!(!quits(&KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)), "{c}");
        }
        assert!(!quits(&KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
    }
}
