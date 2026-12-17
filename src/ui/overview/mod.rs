//! The overview: the peers as a star around the node, with panels beside it where there is room.
//!
//! The panels keep one order at every size: System, Bitcoin Core, Mempool (the initial block
//! download's progress while it lasts), Networks, Network, Traffic and Recent events. They go around
//! the star in one of these shapes:
//!
//! - one to three columns 32 wide, the star at least 56 wide beside them: one on the left; one on
//!   each side; or the right one twice as wide;
//! - a column on the left and a band below the star, as tall as Traffic beside it, where two
//!   panels fit in it side by side;
//! - bands 9 rows tall above and below the star, half of them, rounded down, above, each with as
//!   many panels side by side as 30 columns apiece allow;
//! - otherwise the star alone, below a line with the mempool (or the download's progress), the
//!   traffic and the CPU.
//!
//! The shape with room for the most panels is taken, so a larger window never shows fewer of them.
//! With panels on both sides of the star, or in a column and a band, the left column is filled
//! first, down to Traffic at its bottom, and the others go to the right, or below, up to Recent
//! events. The spare rows go to the panels with a list or a graph.
//!
//! Panels that don't fit leave in this order: Networks, Mempool, Traffic, Network, System, Bitcoin
//! Core. An error of the last quarter of an hour shows as a banner above everything.

mod layout;
mod panels;
pub(super) mod star;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::widgets::Paragraph;

use super::app::App;
use super::common::{Ctx, rows};
use super::term::color::TermColor;
use super::theme::Theme;
use super::widgets::Symbols;

/// The fewest rows above which the banner shows.
const BANNER_LEAST: u16 = 8;

/// A panel of the overview.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Panel {
    /// The host.
    System,
    /// The chain, peers and mempool as the node sees them.
    Core,
    /// The mempool, or the initial block download's progress while it lasts.
    Mempool,
    /// Each network's reachability and peers, and the proxies.
    Networks,
    /// The traffic, outbound types, v2, the peers' networks and the top client.
    Network,
    /// The traffic's history.
    Traffic,
    /// The recent events.
    Events,
}

/// The panels in the order they are placed.
const ORDER: [Panel; 7] =
    [Panel::System, Panel::Core, Panel::Mempool, Panel::Networks, Panel::Network, Panel::Traffic, Panel::Events];
/// The order the panels leave in when not all fit.
const DROP: [Panel; 7] =
    [Panel::Networks, Panel::Mempool, Panel::Traffic, Panel::Network, Panel::System, Panel::Core, Panel::Events];

impl Panel {
    /// The fewest rows it is drawn in, borders included.
    fn least(self) -> u16 {
        match self {
            Self::System | Self::Core | Self::Networks | Self::Network => 8,
            Self::Mempool => 7,
            // A row of graph each way, between its two captions.
            Self::Traffic => 6,
            Self::Events => 4,
        }
    }

    /// Its title and accent, for the panels drawn from their lines.
    fn title(self, ctx: &Ctx<'_>) -> (&'static str, TermColor) {
        let accent = &ctx.theme.accent;
        match self {
            Self::System => ("System", accent.host),
            Self::Core => ("Bitcoin Core", accent.chain),
            Self::Mempool => ("Mempool", accent.mempool),
            Self::Networks => ("Networks", accent.network),
            Self::Network | Self::Traffic => ("Network", accent.network),
            Self::Events => ("Recent events", accent.events),
        }
    }
}

/// Draws the overview into `area`.
pub fn draw(frame: &mut Frame<'_>, area: Rect, app: &App, theme: &Theme, symbols: Symbols, now: u64) {
    let ctx = Ctx { app, theme, styles: theme.styles(), symbols, now };
    let syncing = app.overview.as_ref().and_then(|o| o.chain.as_ref()).is_some_and(|c| c.initialblockdownload);
    // An error of the last quarter of an hour, in a line above the panels.
    let area = match super::events::banner(&ctx, usize::from(area.width)) {
        Some(banner) if area.height > BANNER_LEAST => {
            let parts = rows(area, &[1, area.height - 1]);
            let (Some(&top), Some(&rest)) = (parts.first(), parts.get(1)) else { return };
            frame.render_widget(Paragraph::new(banner), top);
            rest
        }
        _ => area,
    };
    let areas = layout::areas(area, syncing);
    for &(panel, rect) in &areas.panels {
        panels::draw_panel(frame, rect, &ctx, panel, syncing);
    }
    if let Some(status) = areas.status {
        frame.render_widget(Paragraph::new(panels::status_line(&ctx)), status);
    }
    star::draw(frame, areas.star, &ctx);
}
