//! Themes: every colour the screens use, by role, ready for the terminal.
//!
//! A theme starts from a **scheme**, the 16 ANSI colours plus foreground and background: a bundled
//! one ([`bundled`]), an `.itermcolors` file ([`itermcolors`]), or the terminal's own (the default,
//! "terminal"). The roles map onto the scheme this way:
//!
//! - meaning comes from the 8 normal ANSI colours only, since some schemes turn the bright ones into
//!   greys: ok green, warning yellow, error red, keys red, the selected row on blue;
//! - one accent per kind of data: host green, bitcoin yellow, chain blue, network magenta,
//!   mempool cyan, events red; networks have their own colours;
//! - gradients run through ANSI colours: usage green → yellow → red, fee rates cyan → green →
//!   yellow → red → magenta on a logarithmic scale, download blue → cyan → green, upload
//!   magenta → red → yellow, the mempool's history cyan → blue → magenta;
//! - faint (empty meter cells, separators) is ANSI 8, unless that is too close to the background or
//!   stands out more than the text, as in Solarized; then it is halfway between text and background.
//! - the overview's star of peers: a colour per connection type (full relay blue, block relay
//!   magenta, inbound yellow, manual the text's, the short-lived ones faint), the same at every
//!   age; where computed colours don't show, the terminal's own colour, bold to stand apart from
//!   the dim of a peer gone, and otherwise paler for a peer gone; its lines are vivid orange for
//!   the peer of the latest block and vivid cyan for peers that sent new transactions, picked for
//!   a dark or a light background, or ANSI red and bright cyan where the background isn't known or
//!   the terminal shows 16 colours.
//!
//! Every colour is converted once, here, to what the terminal shows:
//!
//! - the "terminal" theme gives named ANSI colours, so it follows whatever scheme the terminal has,
//!   and doesn't paint the background. Its gradients are interpolated from the terminal's real
//!   palette when the query got it, and step through the ANSI colours otherwise;
//! - another theme gives its exact colours, at truecolor or as the nearest of the 256, and paints its
//!   background. At 16 colours only the terminal's own colours can be shown, so it becomes the
//!   "terminal" theme;
//! - with no colour, every role is the terminal's default.
//!
//! Panels take every colour from here; a test checks that no other code under `src/ui` names one.

pub mod bundled;
pub mod itermcolors;
pub mod load;

use ratatui::style::{Modifier, Style};

use super::term::Depth;
use super::term::color::{self, Rgb, TermColor};
use super::term::palette::Palette;

/// A colour scheme: the 16 ANSI colours, foreground and background.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scheme {
    /// ANSI colours 0–15.
    pub ansi: [Rgb; 16],
    /// The default foreground.
    pub foreground: Rgb,
    /// The default background.
    pub background: Rgb,
}

/// Where a theme's colours come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// The terminal's own colours: the default theme, "terminal".
    Terminal,
    /// A bundled scheme or a file.
    Scheme {
        /// The theme's name: a bundled theme's, or the file's name without `.itermcolors`.
        name: String,
        /// Its colours.
        scheme: Scheme,
    },
}

impl Source {
    /// The theme's name, as given by its source; may hold anything a file name can.
    pub fn name(&self) -> &str {
        match self {
            Self::Terminal => "terminal",
            Self::Scheme { name, .. } => name,
        }
    }
}

/// A colour of the scheme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    /// ANSI colour 0–15.
    Ansi(u8),
    /// The default foreground.
    Foreground,
    /// The default background.
    Background,
}

/// ANSI black.
const BLACK: Slot = Slot::Ansi(0);
/// ANSI red.
const RED: Slot = Slot::Ansi(1);
/// ANSI green.
const GREEN: Slot = Slot::Ansi(2);
/// ANSI yellow.
const YELLOW: Slot = Slot::Ansi(3);
/// ANSI blue.
const BLUE: Slot = Slot::Ansi(4);
/// ANSI magenta.
const MAGENTA: Slot = Slot::Ansi(5);
/// ANSI cyan.
const CYAN: Slot = Slot::Ansi(6);
/// ANSI bright black, a grey in most schemes.
const BRIGHT_BLACK: Slot = Slot::Ansi(8);
/// ANSI bright cyan.
const BRIGHT_CYAN: Slot = Slot::Ansi(14);

/// How far ANSI 8 must be from the background to serve as faint: a step of about 40 in each channel,
/// as [`color::distance`] measures it.
const FAINT_MIN_DISTANCE: u32 = 9 * 40 * 40;

/// How far a disconnected peer's dot goes from the background towards its type's colour, in percent.
const GONE_SHADE: usize = 40;
/// The same for the peer of the latest block, towards the orange of its line.
const GONE_BLOCK_SHADE: usize = 80;

/// A vivid colour for a dark background, and one for a light background.
#[derive(Clone, Copy, Debug)]
struct Vivid {
    /// On a dark background.
    dark: Rgb,
    /// On a light background.
    light: Rgb,
}

/// Orange, for the line to the peer of the latest block: no ANSI colour is orange.
const VIVID_ORANGE: Vivid = Vivid { dark: Rgb(0xff, 0x92, 0x33), light: Rgb(0xe3, 0x5d, 0x00) };
/// A cyan brighter than most schemes', for the lines of peers that sent new transactions.
const VIVID_CYAN: Vivid = Vivid { dark: Rgb(0x2e, 0xe6, 0xff), light: Rgb(0x00, 0x88, 0xd1) };

/// The panel accents, one per kind of data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Accents {
    /// Host: CPU, memory, disk.
    pub host: TermColor,
    /// Bitcoin: price, subsidy, halving.
    pub bitcoin: TermColor,
    /// Chain, blocks, the node.
    pub chain: TermColor,
    /// Network and peers.
    pub network: TermColor,
    /// Mempool and fees.
    pub mempool: TermColor,
    /// Events and warnings.
    pub events: TermColor,
}

/// The colour of each network in the peer and network tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Networks {
    /// IPv4: plain text.
    pub ipv4: TermColor,
    /// IPv6.
    pub ipv6: TermColor,
    /// Tor.
    pub onion: TermColor,
    /// I2P.
    pub i2p: TermColor,
    /// CJDNS: plain text.
    pub cjdns: TermColor,
}

/// A colour on the star, with the emphasis that stands in for shades where the terminal's colours
/// aren't known well enough to compute them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shade {
    /// The colour.
    pub color: TermColor,
    /// Whether it is drawn dim.
    pub dim: bool,
    /// Whether it is drawn bold.
    pub bold: bool,
}

/// A connection type's colour on the star: one shade for a connected peer, whatever its age, and one
/// for a peer gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shades {
    /// A connected peer.
    pub connected: Shade,
    /// A disconnected peer.
    pub gone: Shade,
}

/// The overview's star of peers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StarColors {
    /// Outbound full-relay peers.
    pub full: Shades,
    /// Block-relay-only peers.
    pub block: Shades,
    /// Inbound peers.
    pub inbound: Shades,
    /// Manual connections.
    pub manual: Shades,
    /// Feelers, address fetches and other short-lived connections.
    pub other: Shades,
    /// The line to the peer that sent the latest block.
    pub line_block: TermColor,
    /// That peer once disconnected.
    pub block_gone: Shade,
    /// The lines to peers that sent new transactions since the last reading.
    pub line_tx: TermColor,
    /// The other lines.
    pub line_idle: TermColor,
}

/// A gradient, sampled at every percent from 0 to 100.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gradient {
    /// The colour at each percent.
    steps: [TermColor; 101],
}

impl Gradient {
    /// The colour at `percent`; anything over 100 is 100.
    pub fn at(&self, percent: u8) -> TermColor {
        self.steps.get(usize::from(percent.min(100))).copied().unwrap_or(TermColor::Default)
    }
}

/// Every colour the screens use, by role, converted for the terminal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Theme {
    /// The theme's name, as its source gives it.
    pub name: String,
    /// The background: the terminal's default for the "terminal" theme.
    pub background: TermColor,
    /// Plain text and values.
    pub text: TermColor,
    /// Inactive things: empty meter cells, missing values, separators.
    pub faint: TermColor,
    /// Keys the user can press, drawn bold.
    pub key: TermColor,
    /// A good state.
    pub good: TermColor,
    /// A warning.
    pub warning: TermColor,
    /// An error.
    pub error: TermColor,
    /// The background of the selected row.
    pub selection: TermColor,
    /// The text of the selected row.
    pub selection_text: TermColor,
    /// The panel accents.
    pub accent: Accents,
    /// The network colours.
    pub networks: Networks,
    /// The download arrow and label.
    pub download: TermColor,
    /// The upload arrow and label.
    pub upload: TermColor,
    /// Miner names.
    pub miner: TermColor,
    /// Meters and CPU, from idle to full.
    pub usage: Gradient,
    /// The download history graph.
    pub download_graph: Gradient,
    /// The upload history graph.
    pub upload_graph: Gradient,
    /// The mempool's history graph.
    pub mempool_graph: Gradient,
    /// Fee rates; see [`Theme::fee_rate`].
    pub fee: Gradient,
    /// The overview's star of peers.
    pub star: StarColors,
}

impl Theme {
    /// The theme of `source` at `depth`, with what the palette query learnt in `palette`.
    pub fn new(source: &Source, depth: Depth, palette: &Palette) -> Self {
        let (follow, known) = match source {
            Source::Scheme { scheme, .. } if depth != Depth::C16 => (false, Known::of(scheme)),
            // At 16 colours the terminal can only show its own colours, whatever the theme.
            Source::Scheme { .. } | Source::Terminal => (true, Known::from_palette(palette)),
        };
        let c = Colors { depth, follow, known };
        Self {
            name: source.name().to_owned(),
            background: c.slot(Slot::Background),
            text: c.slot(Slot::Foreground),
            faint: c.faint(),
            key: c.slot(RED),
            good: c.slot(GREEN),
            warning: c.slot(YELLOW),
            error: c.slot(RED),
            selection: c.slot(BLUE),
            selection_text: c.slot(BLACK),
            accent: Accents {
                host: c.slot(GREEN),
                bitcoin: c.slot(YELLOW),
                chain: c.slot(BLUE),
                network: c.slot(MAGENTA),
                mempool: c.slot(CYAN),
                events: c.slot(RED),
            },
            networks: Networks {
                ipv4: c.slot(Slot::Foreground),
                ipv6: c.slot(BLUE),
                onion: c.slot(MAGENTA),
                i2p: c.slot(CYAN),
                cjdns: c.slot(Slot::Foreground),
            },
            download: c.slot(CYAN),
            upload: c.slot(MAGENTA),
            miner: c.slot(BLUE),
            usage: c.gradient(&[GREEN, YELLOW, RED]),
            download_graph: c.gradient(&[BLUE, CYAN, GREEN]),
            upload_graph: c.gradient(&[MAGENTA, RED, YELLOW]),
            mempool_graph: c.gradient(&[CYAN, BLUE, MAGENTA]),
            fee: c.gradient(&[CYAN, GREEN, YELLOW, RED, MAGENTA]),
            star: StarColors {
                full: c.shades(BLUE),
                block: c.shades(MAGENTA),
                inbound: c.shades(YELLOW),
                manual: c.shades(Slot::Foreground),
                other: c.faint_shades(),
                line_block: c.vivid(VIVID_ORANGE, RED),
                block_gone: c.toward_background(c.vivid_rgb(VIVID_ORANGE), RED, GONE_BLOCK_SHADE),
                line_tx: c.vivid(VIVID_CYAN, BRIGHT_CYAN),
                line_idle: c.faint(),
            },
        }
    }

    /// The colour of a fee rate in sat/vB: logarithmic from 1 to 100 sat/vB, so 1–10 sat/vB,
    /// where most transactions are, takes half the scale.
    pub fn fee_rate(&self, sat_per_vbyte: f64) -> TermColor {
        if sat_per_vbyte.is_nan() || sat_per_vbyte <= 1.0 {
            return self.fee.at(0);
        }
        let position = (sat_per_vbyte.ln() / 100_f64.ln()).clamp(0.0, 1.0);
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped to 0–1 and scaled, so it is a whole number from 0 to 100"
        )]
        let percent = (position * 100.0).round() as u8;
        self.fee.at(percent)
    }
}

/// The text styles of the design, from a theme's colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Styles {
    /// Plain text on the theme's background: the base every screen is drawn on.
    pub base: Style,
    /// Labels, dimmed.
    pub label: Style,
    /// The most important value, bold.
    pub strong: Style,
    /// Inactive things: separators, empty cells, missing values.
    pub faint: Style,
    /// Keys the user can press: bold, in the key colour.
    pub key: Style,
    /// A good state.
    pub good: Style,
    /// A warning.
    pub warning: Style,
    /// An error.
    pub error: Style,
    /// The selected row: on the selection colour, bold.
    pub selected: Style,
}

impl Theme {
    /// The text styles for this theme.
    pub fn styles(&self) -> Styles {
        let fg = |color: TermColor| Style::new().fg(color.into());
        Styles {
            base: Style::new().fg(self.text.into()).bg(self.background.into()),
            label: fg(self.text).add_modifier(Modifier::DIM),
            strong: fg(self.text).add_modifier(Modifier::BOLD),
            faint: fg(self.faint),
            key: fg(self.key).add_modifier(Modifier::BOLD),
            good: fg(self.good),
            warning: fg(self.warning),
            error: fg(self.error),
            selected: Style::new()
                .fg(self.selection_text.into())
                .bg(self.selection.into())
                .add_modifier(Modifier::BOLD),
        }
    }
}

/// The scheme's colours as far as they are known.
#[derive(Clone, Copy, Debug)]
struct Known {
    /// ANSI 0–15.
    ansi: [Option<Rgb>; 16],
    /// The foreground.
    foreground: Option<Rgb>,
    /// The background.
    background: Option<Rgb>,
}

impl Known {
    /// Everything, from a scheme.
    fn of(scheme: &Scheme) -> Self {
        Self { ansi: scheme.ansi.map(Some), foreground: Some(scheme.foreground), background: Some(scheme.background) }
    }

    /// What the palette query got back.
    fn from_palette(palette: &Palette) -> Self {
        Self { ansi: palette.ansi, foreground: palette.foreground, background: palette.background }
    }

    /// The colour of `slot`, if known.
    fn get(&self, slot: Slot) -> Option<Rgb> {
        match slot {
            Slot::Ansi(i) => self.ansi.get(usize::from(i)).copied().flatten(),
            Slot::Foreground => self.foreground,
            Slot::Background => self.background,
        }
    }

    /// The 16 ANSI colours, xterm's standing in for unknown ones.
    fn ansi_or_xterm(&self) -> [Rgb; 16] {
        std::array::from_fn(|i| {
            self.ansi.get(i).copied().flatten().or_else(|| color::XTERM_16.get(i).copied()).unwrap_or(Rgb(0, 0, 0))
        })
    }
}

/// Turns slots and computed colours into what the terminal shows.
struct Colors {
    /// The terminal's colour depth.
    depth: Depth,
    /// Whether roles use the terminal's named colours rather than the scheme's exact ones.
    follow: bool,
    /// The scheme's colours, as far as they are known.
    known: Known,
}

impl Colors {
    /// A colour of the scheme.
    fn slot(&self, slot: Slot) -> TermColor {
        if self.depth == Depth::None {
            return TermColor::Default;
        }
        match (self.follow, slot, self.known.get(slot)) {
            (true, Slot::Ansi(i), _) => TermColor::Ansi(i),
            (true, Slot::Foreground | Slot::Background, _) | (false, _, None) => TermColor::Default,
            (false, _, Some(rgb)) => self.rgb(rgb),
        }
    }

    /// A computed colour, such as a step of a gradient.
    fn rgb(&self, rgb: Rgb) -> TermColor {
        color::convert(rgb, self.depth, &self.known.ansi_or_xterm())
    }

    /// The faint colour: ANSI 8, unless it is too close to the background or stands out more than
    /// the text does; then halfway between text and background.
    fn faint(&self) -> TermColor {
        self.faint_among(|_| true)
    }

    /// The faint colour for the star's short-lived connections: as [`Colors::faint`], but at 16
    /// colours only a grey that isn't the text's colour or a connection type's, so a short-lived
    /// connection never draws as another type.
    fn star_faint(&self) -> TermColor {
        let taken = [Slot::Foreground, BLUE, MAGENTA, YELLOW].map(|slot| self.known.get(slot));
        self.faint_among(|ansi| is_grey(ansi) && !taken.contains(&Some(ansi)))
    }

    /// The faint colour, at 16 colours chosen among the ANSI colours `fits` accepts.
    fn faint_among(&self, fits: impl Fn(Rgb) -> bool) -> TermColor {
        match self.faint_instead() {
            None => self.slot(BRIGHT_BLACK),
            Some(rgb) if self.depth == Depth::C16 => self.faint_16(rgb, fits),
            Some(rgb) => self.rgb(rgb),
        }
    }

    /// At 16 colours, the known ANSI colour nearest `rgb` among those `fits` accepts that serve as
    /// faint: far enough from the background, no farther than the text, and close to `rgb`. Where
    /// none does, the text's own colour, as the nearest of all could be the background or the grey
    /// just turned down.
    fn faint_16(&self, rgb: Rgb, fits: impl Fn(Rgb) -> bool) -> TermColor {
        let (Some(fg), Some(bg)) = (self.known.get(Slot::Foreground), self.known.get(Slot::Background)) else {
            return TermColor::Default;
        };
        let farthest = color::distance(fg, bg);
        (0_u8..)
            .zip(self.known.ansi)
            .filter_map(|(i, known)| known.map(|ansi| (i, ansi)))
            .filter(|&(_, ansi)| fits(ansi))
            .filter(|&(_, ansi)| (FAINT_MIN_DISTANCE..=farthest).contains(&color::distance(ansi, bg)))
            .filter(|&(_, ansi)| color::distance(rgb, ansi) <= FAINT_MIN_DISTANCE)
            .min_by_key(|&(_, ansi)| color::distance(rgb, ansi))
            .map_or(TermColor::Default, |(i, _)| TermColor::Ansi(i))
    }

    /// Halfway between text and background, where ANSI 8 is known to be too close to the
    /// background or to stand out more than the text; `None` where ANSI 8 serves as faint.
    fn faint_instead(&self) -> Option<Rgb> {
        let known = &self.known;
        let (grey, fg, bg) = (known.get(BRIGHT_BLACK)?, known.get(Slot::Foreground)?, known.get(Slot::Background)?);
        let to_bg = color::distance(grey, bg);
        (to_bg < FAINT_MIN_DISTANCE || to_bg > color::distance(fg, bg)).then(|| mix(fg, bg, 1, 2))
    }

    /// The star's colour for short-lived connections: faint, so ANSI 8 where it shows on the
    /// background and halfway between text and background where it doesn't.
    fn faint_shades(&self) -> Shades {
        let faint = self.star_faint();
        let mut shades = self.shades_of(self.faint_instead().or_else(|| self.known.get(BRIGHT_BLACK)), faint);
        // Where faint is the text's own colour, as manual connections are, plain rather than bold
        // tells the two apart.
        if faint == TermColor::Default && shades.connected.color == TermColor::Default {
            shades.connected.bold = false;
        }
        shades
    }

    /// Whether computed colours can be shown: the terminal has more than 16 colours.
    fn smooth(&self) -> bool {
        matches!(self.depth, Depth::Truecolor | Depth::C256)
    }

    /// `slot`'s colour on the star, where computed colours show and both it and the background
    /// are known: the colour itself for a connected peer, mixed from the background for a peer
    /// gone. Otherwise the terminal's own colour, bold for a connected peer to stand apart from a
    /// peer gone, which is dim.
    fn shades(&self, slot: Slot) -> Shades {
        self.shades_of(self.known.get(slot), self.slot(slot))
    }

    /// The star's shades of `rgb` as [`Colors::shades`] gives them, with `fallback` as the
    /// terminal's own colour where `rgb` or the background isn't known or can't be shown.
    fn shades_of(&self, rgb: Option<Rgb>, fallback: TermColor) -> Shades {
        let plain = |color| Shade { color, dim: false, bold: false };
        match (rgb, self.known.get(Slot::Background)) {
            (Some(color), Some(background)) if self.smooth() => Shades {
                connected: plain(self.rgb(color)),
                gone: plain(self.rgb(mix(background, color, GONE_SHADE, 100))),
            },
            _ => Shades {
                connected: Shade { color: fallback, dim: false, bold: true },
                gone: Shade { color: fallback, dim: true, bold: false },
            },
        }
    }

    /// `rgb` `percent` of the way from the background, where both are known and computed colours
    /// show; otherwise `fallback`'s colour, dim.
    fn toward_background(&self, rgb: Option<Rgb>, fallback: Slot, percent: usize) -> Shade {
        match (rgb, self.known.get(Slot::Background)) {
            (Some(rgb), Some(background)) if self.smooth() => {
                Shade { color: self.rgb(mix(background, rgb, percent, 100)), dim: false, bold: false }
            }
            _ => Shade { color: self.slot(fallback), dim: true, bold: false },
        }
    }

    /// `vivid`'s colour for the background, light or dark, where it is known.
    fn vivid_rgb(&self, vivid: Vivid) -> Option<Rgb> {
        self.known.get(Slot::Background).map(|background| if is_light(background) { vivid.light } else { vivid.dark })
    }

    /// `vivid`'s colour for the background where it is known and computed colours show; otherwise
    /// `fallback`.
    fn vivid(&self, vivid: Vivid, fallback: Slot) -> TermColor {
        match self.vivid_rgb(vivid) {
            Some(rgb) if self.smooth() => self.rgb(rgb),
            _ => self.slot(fallback),
        }
    }

    /// A gradient through `stops`, evenly spaced: interpolated when every stop's colour is known and
    /// the terminal shows more than 16 colours, stepping from stop to stop otherwise.
    fn gradient(&self, stops: &[Slot]) -> Gradient {
        let rgbs: Option<Vec<Rgb>> = stops.iter().map(|&slot| self.known.get(slot)).collect();
        let segments = stops.len().saturating_sub(1).max(1);
        let smooth = matches!(self.depth, Depth::Truecolor | Depth::C256);
        let steps = std::array::from_fn(|percent| match &rgbs {
            Some(rgbs) if smooth => {
                let position = percent * segments;
                let segment = (position / 100).min(segments - 1);
                let within = position - segment * 100;
                let from = rgbs.get(segment).copied().unwrap_or(Rgb(0, 0, 0));
                let to = rgbs.get(segment + 1).copied().unwrap_or(from);
                self.rgb(mix(from, to, within, 100))
            }
            _ => {
                let nearest = (percent * segments + 50) / 100;
                stops.get(nearest).map_or(TermColor::Default, |&slot| self.slot(slot))
            }
        });
        Gradient { steps }
    }
}

/// Whether `rgb` is a light colour: its perceived brightness, from the usual weights of red, green
/// and blue, is past the middle.
fn is_light(rgb: Rgb) -> bool {
    299 * u32::from(rgb.0) + 587 * u32::from(rgb.1) + 114 * u32::from(rgb.2) > 128 * 1000
}

/// Whether `rgb` is a grey: its channels at most 32 apart, as in Solarized's base greys, where a
/// tinted colour such as Nord's frost blue is 64 apart.
fn is_grey(rgb: Rgb) -> bool {
    let channels = [rgb.0, rgb.1, rgb.2];
    let (low, high) = (channels.iter().min().copied().unwrap_or(0), channels.iter().max().copied().unwrap_or(0));
    high.saturating_sub(low) <= 32
}

/// `a` moved `part / whole` of the way towards `b`.
fn mix(a: Rgb, b: Rgb, part: usize, whole: usize) -> Rgb {
    let whole = whole.max(1);
    let part = part.min(whole);
    let channel = |x: u8, y: u8| {
        let value = (usize::from(x) * (whole - part) + usize::from(y) * part + whole / 2) / whole;
        u8::try_from(value).unwrap_or(u8::MAX)
    };
    Rgb(channel(a.0, b.0), channel(a.1, b.1), channel(a.2, b.2))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    /// A bundled scheme by name.
    fn scheme(name: &str) -> Source {
        let theme = bundled::find(name).unwrap();
        Source::Scheme { name: theme.name.to_owned(), scheme: theme.scheme }
    }

    /// A palette that reported all of `scheme`.
    fn palette_of(scheme: &Scheme) -> Palette {
        Palette {
            ansi: scheme.ansi.map(Some),
            foreground: Some(scheme.foreground),
            background: Some(scheme.background),
        }
    }

    /// The terminal theme with no palette: named colours, gradients stepping through them.
    #[test]
    fn terminal_without_palette() {
        let theme = Theme::new(&Source::Terminal, Depth::Truecolor, &Palette::default());
        assert_eq!(theme.name, "terminal");
        assert_eq!((theme.background, theme.text), (TermColor::Default, TermColor::Default));
        assert_eq!(theme.good, TermColor::Ansi(2));
        assert_eq!(theme.faint, TermColor::Ansi(8));
        assert_eq!((theme.selection, theme.selection_text), (TermColor::Ansi(4), TermColor::Ansi(0)));
        assert_eq!(theme.accent.mempool, TermColor::Ansi(6));
        assert_eq!(theme.usage.at(0), TermColor::Ansi(2));
        assert_eq!(theme.usage.at(24), TermColor::Ansi(2));
        assert_eq!(theme.usage.at(50), TermColor::Ansi(3));
        assert_eq!(theme.usage.at(100), TermColor::Ansi(1));
        assert_eq!(theme.fee.at(0), TermColor::Ansi(6));
        assert_eq!(theme.fee.at(100), TermColor::Ansi(5));
    }

    /// The terminal theme with the palette: still named colours for roles, smooth gradients.
    #[test]
    fn terminal_with_palette() {
        let frappe = bundled::find("catppuccin-frappe").unwrap().scheme;
        let theme = Theme::new(&Source::Terminal, Depth::Truecolor, &palette_of(&frappe));
        assert_eq!(theme.good, TermColor::Ansi(2));
        assert_eq!(theme.background, TermColor::Default);
        assert_eq!(theme.usage.at(0), TermColor::Rgb(frappe.ansi[2]));
        assert_eq!(theme.usage.at(50), TermColor::Rgb(frappe.ansi[3]));
        assert_eq!(theme.usage.at(100), TermColor::Rgb(frappe.ansi[1]));
        let between = theme.usage.at(25);
        assert!(between != TermColor::Rgb(frappe.ansi[2]) && matches!(between, TermColor::Rgb(_)));
        // At 256 colours the gradient is still smooth, from the 256-colour palette.
        let theme = Theme::new(&Source::Terminal, Depth::C256, &palette_of(&frappe));
        assert!(matches!(theme.usage.at(25), TermColor::Indexed(_)));
    }

    /// A scheme's own colours at truecolor and 256; the terminal's at 16; nothing at none.
    #[test]
    fn scheme_at_each_depth() {
        let latte = bundled::find("catppuccin-latte").unwrap().scheme;
        let source = scheme("catppuccin-latte");
        let theme = Theme::new(&source, Depth::Truecolor, &Palette::default());
        assert_eq!(theme.name, "catppuccin-latte");
        assert_eq!(theme.background, TermColor::Rgb(latte.background));
        assert_eq!(theme.good, TermColor::Rgb(latte.ansi[2]));
        assert_eq!(theme.fee.at(0), TermColor::Rgb(latte.ansi[6]));
        let theme = Theme::new(&source, Depth::C256, &Palette::default());
        assert_eq!(theme.good, TermColor::Indexed(color::nearest_256(latte.ansi[2])));
        let theme = Theme::new(&source, Depth::C16, &Palette::default());
        assert_eq!(
            theme,
            Theme { name: "catppuccin-latte".into(), ..Theme::new(&Source::Terminal, Depth::C16, &Palette::default()) }
        );
        let theme = Theme::new(&source, Depth::None, &Palette::default());
        assert_eq!(
            (theme.good, theme.usage.at(50), theme.faint),
            (TermColor::Default, TermColor::Default, TermColor::Default)
        );
    }

    /// No colour of any theme at any depth below truecolor is an RGB colour.
    #[test]
    fn no_rgb_below_truecolor() {
        let mut sources = vec![Source::Terminal];
        sources.extend(bundled::THEMES.iter().map(|t| scheme(t.name)));
        for source in &sources {
            for depth in [Depth::C256, Depth::C16, Depth::None] {
                for palette in [Palette::default(), palette_of(&bundled::THEMES[2].scheme)] {
                    let theme = Theme::new(source, depth, &palette);
                    let text = format!("{theme:?}");
                    assert!(!text.contains("Rgb("), "{} at {depth}: {text}", source.name());
                }
            }
        }
    }

    /// Faint is ANSI 8 where that works, and computed where it would vanish or shout (Solarized).
    #[test]
    fn faint() {
        let frappe = bundled::find("catppuccin-frappe").unwrap().scheme;
        let theme = Theme::new(&scheme("catppuccin-frappe"), Depth::Truecolor, &Palette::default());
        assert_eq!(theme.faint, TermColor::Rgb(frappe.ansi[8]));
        for name in ["solarized-dark", "solarized-light"] {
            let s = bundled::find(name).unwrap().scheme;
            let theme = Theme::new(&scheme(name), Depth::Truecolor, &Palette::default());
            assert_eq!(theme.faint, TermColor::Rgb(mix(s.foreground, s.background, 1, 2)), "{name}");
            // The terminal theme in a Solarized terminal at 16 colours picks the nearest ANSI colour.
            let theme = Theme::new(&Source::Terminal, Depth::C16, &palette_of(&s));
            assert!(matches!(theme.faint, TermColor::Ansi(i) if i != 8), "{name}: {:?}", theme.faint);
        }
    }

    /// The fee scale is logarithmic: 10 sat/vB is halfway.
    #[test]
    fn fee_rates() {
        let theme = Theme::new(&scheme("catppuccin-mocha"), Depth::Truecolor, &Palette::default());
        assert_eq!(theme.fee_rate(0.5), theme.fee.at(0));
        assert_eq!(theme.fee_rate(f64::NAN), theme.fee.at(0));
        assert_eq!(theme.fee_rate(10.0), theme.fee.at(50));
        assert_eq!(theme.fee_rate(100.0), theme.fee.at(100));
        assert_eq!(theme.fee_rate(5000.0), theme.fee.at(100));
        assert_eq!(theme.fee.at(250), theme.fee.at(100));
    }

    /// Styles carry the roles' colours and the design's emphasis.
    #[test]
    fn styles() {
        use ratatui::style::Color;
        let styles = Theme::new(&Source::Terminal, Depth::Truecolor, &Palette::default()).styles();
        assert_eq!(styles.key, Style::new().fg(Color::Red).add_modifier(Modifier::BOLD));
        assert_eq!(styles.selected.bg, Some(Color::Blue));
        assert_eq!(styles.base, Style::new().fg(Color::Reset).bg(Color::Reset));
        assert!(styles.label.add_modifier.contains(Modifier::DIM));
    }

    /// The star's colours: the type's colour for a connected peer and a paler one for a peer gone,
    /// with vivid lines for the background; at 16 colours the terminal's own, bold, and dim for a
    /// peer gone.
    #[test]
    fn star_colours() {
        let frappe = bundled::find("catppuccin-frappe").unwrap().scheme;
        let star = Theme::new(&scheme("catppuccin-frappe"), Depth::Truecolor, &Palette::default()).star;
        let plain = |color| Shade { color, dim: false, bold: false };
        assert_eq!(star.full.connected, plain(TermColor::Rgb(frappe.ansi[4])));
        assert_eq!(star.manual.connected, plain(TermColor::Rgb(frappe.foreground)));
        assert_eq!(star.other.connected, plain(TermColor::Rgb(frappe.ansi[8])));
        assert_eq!(star.inbound.gone, plain(TermColor::Rgb(mix(frappe.background, frappe.ansi[3], 40, 100))));
        assert_eq!(star.line_block, TermColor::Rgb(VIVID_ORANGE.dark));
        assert_eq!(star.line_idle, TermColor::Rgb(frappe.ansi[8]));
        let indexed = Theme::new(&scheme("catppuccin-frappe"), Depth::C256, &Palette::default()).star;
        assert_eq!(indexed.full.connected, plain(TermColor::Indexed(color::nearest_256(frappe.ansi[4]))));
        assert!(matches!(indexed.full.gone, Shade { color: TermColor::Indexed(_), dim: false, bold: false }));
        let latte = Theme::new(&scheme("catppuccin-latte"), Depth::Truecolor, &Palette::default()).star;
        assert_eq!(latte.line_tx, TermColor::Rgb(VIVID_CYAN.light));
        let star = Theme::new(&Source::Terminal, Depth::C16, &Palette::default()).star;
        let blue = TermColor::Ansi(4);
        assert_eq!(star.full.connected, Shade { color: blue, dim: false, bold: true });
        assert_eq!(star.full.gone, Shade { color: blue, dim: true, bold: false });
        // Known colours that can't be shown as they are, and a reported palette without its
        // background, give the terminal's own colour, bold.
        let sixteen = Theme::new(&scheme("catppuccin-frappe"), Depth::C16, &Palette::default()).star;
        assert!(matches!(sixteen.full.connected, Shade { dim: false, bold: true, .. }), "{:?}", sixteen.full);
        let reported = Theme::new(&Source::Terminal, Depth::C16, &palette_of(&frappe)).star;
        assert_eq!(reported.full.connected, Shade { color: blue, dim: false, bold: true });
        let mut no_background = palette_of(&frappe);
        no_background.background = None;
        let star_no_background = Theme::new(&Source::Terminal, Depth::Truecolor, &no_background).star;
        assert_eq!(star_no_background.full.connected, Shade { color: blue, dim: false, bold: true });
        assert_eq!((star.line_block, star.line_tx), (TermColor::Ansi(1), TermColor::Ansi(14)));
        assert_eq!(star.block_gone, Shade { color: TermColor::Ansi(1), dim: true, bold: false });
    }

    /// Short-lived ("other") dots on the star never blend into the background and always tell
    /// connected and disconnected peers apart on every bundled scheme, at Truecolor, 256 and 16
    /// colours, both when chosen as a scheme and when reported as the terminal's palette.
    #[test]
    fn other_dots_show_on_every_bundled_scheme() {
        let check = |label: &str, theme: &Theme, known_scheme: Option<&Scheme>| {
            let other = theme.star.other;
            assert_ne!(other.connected, other.gone, "{label}: connected and gone match ({other:?})");
            for (state, shade) in [("connected", other.connected), ("gone", other.gone)] {
                assert_ne!(shade.color, theme.background, "{label} {state} equals theme background");
                if let Some(scheme) = known_scheme {
                    match shade.color {
                        TermColor::Rgb(rgb) => {
                            assert_ne!(rgb, scheme.background, "{label} {state} RGB equals scheme background");
                        }
                        TermColor::Indexed(index) => {
                            assert_ne!(
                                index,
                                color::nearest_256(scheme.background),
                                "{label} {state} index equals 256-colour background"
                            );
                        }
                        TermColor::Ansi(index) => {
                            assert_ne!(
                                scheme.ansi[usize::from(index)],
                                scheme.background,
                                "{label} {state} ANSI {index} equals scheme background"
                            );
                        }
                        TermColor::Default => panic!("{label} {state} unexpectedly Default"),
                    }
                }
            }
        };

        for bundled in &bundled::THEMES {
            let source = scheme(bundled.name);
            let palette = palette_of(&bundled.scheme);

            // Chosen as a scheme: Truecolor and C256 use the scheme's colours; C16 falls back to
            // the terminal's own colours (with or without a reported palette).
            for depth in [Depth::Truecolor, Depth::C256] {
                let theme = Theme::new(&source, depth, &Palette::default());
                check(&format!("{} scheme {depth}", bundled.name), &theme, Some(&bundled.scheme));
            }
            let theme = Theme::new(&source, Depth::C16, &Palette::default());
            check(&format!("{} scheme c16 (no palette)", bundled.name), &theme, None);
            let theme = Theme::new(&source, Depth::C16, &palette);
            check(&format!("{} scheme c16 (reported palette)", bundled.name), &theme, Some(&bundled.scheme));

            // Reported as the terminal's palette under the "terminal" theme at every colour depth.
            for depth in [Depth::Truecolor, Depth::C256, Depth::C16] {
                let theme = Theme::new(&Source::Terminal, depth, &palette);
                check(&format!("{} terminal {depth}", bundled.name), &theme, Some(&bundled.scheme));
            }
        }
    }

    /// At 16 colours, where ANSI 8 is too close to the background, faint takes the nearest grey
    /// that shows on the background, never ANSI 8 again, the background itself or a vivid colour;
    /// and the text's own colour where no ANSI colour fits.
    #[test]
    fn faint_at_16_colours_shows_on_the_background() {
        let solarized = bundled::find("solarized-dark").unwrap().scheme;
        let theme = Theme::new(&Source::Terminal, Depth::C16, &palette_of(&solarized));
        let TermColor::Ansi(index) = theme.faint else { panic!("{:?}", theme.faint) };
        let chosen = solarized.ansi[usize::from(index)];
        assert!(index != 8 && color::distance(chosen, solarized.background) >= FAINT_MIN_DISTANCE, "ANSI {index}");
        assert_eq!(theme.star.other.connected.color, theme.faint);

        // xterm's colours with a darkened ANSI 8: only vivid colours or white would show, so the
        // star takes the text's colour.
        let (fg, bg) = (Rgb(200, 200, 200), Rgb(0, 0, 0));
        let mut palette = Palette { ansi: color::XTERM_16.map(Some), foreground: Some(fg), background: Some(bg) };
        if let Some(grey) = palette.ansi.get_mut(8) {
            *grey = Some(Rgb(30, 30, 30));
        }
        let theme = Theme::new(&Source::Terminal, Depth::C16, &palette);
        assert_eq!(theme.star.other.connected.color, TermColor::Default);

        // The only grey that shows is too far from the middle: the text's colour, for the star
        // and for the rest of the screen.
        let mut far = Palette { ansi: [Some(bg); 16], foreground: Some(fg), background: Some(bg) };
        if let Some(grey) = far.ansi.get_mut(7) {
            *grey = Some(Rgb(150, 150, 150));
        }
        let theme = Theme::new(&Source::Terminal, Depth::C16, &far);
        assert_eq!((theme.faint, theme.star.other.connected.color), (TermColor::Default, TermColor::Default));

        // Greys around the middle of a dim text on black.
        let (fg, bg) = (Rgb(80, 80, 80), Rgb(0, 0, 0));
        let mut greys = Palette { ansi: color::XTERM_16.map(Some), foreground: Some(fg), background: Some(bg) };
        for (index, grey) in [(8, 10), (2, 30), (4, 50), (12, 50), (6, 60), (7, 70)] {
            if let Some(slot) = greys.ansi.get_mut(index) {
                *slot = Some(Rgb(grey, grey, grey));
            }
        }
        if let Some(slot) = greys.ansi.get_mut(1) {
            *slot = Some(Rgb(60, 40, 20));
        }
        // For the star, ANSI 1 is nearer but tinted, ANSI 2 is too close to the background, ANSI 4
        // and ANSI 12 are blue, and ANSI 6 is nearer than ANSI 7. The rest of the screen takes the
        // nearest that shows.
        let theme = Theme::new(&Source::Terminal, Depth::C16, &greys);
        assert_eq!((theme.faint, theme.star.other.connected.color), (TermColor::Ansi(4), TermColor::Ansi(6)));

        // The only grey that fits is the text's own: the star takes the text's colour, plain, so it
        // still differs from a manual connection's bold.
        let mut text_grey = Palette { ansi: [Some(bg); 16], foreground: Some(fg), background: Some(bg) };
        if let Some(slot) = text_grey.ansi.get_mut(7) {
            *slot = Some(fg);
        }
        let theme = Theme::new(&Source::Terminal, Depth::C16, &text_grey);
        assert_eq!(theme.star.other.connected, Shade { color: TermColor::Default, dim: false, bold: false });
        assert_ne!(theme.star.other.connected, theme.star.manual.connected);

        let flat = Palette { ansi: [Some(bg); 16], foreground: Some(Rgb(120, 120, 120)), background: Some(bg) };
        let theme = Theme::new(&Source::Terminal, Depth::C16, &flat);
        assert_eq!(theme.faint, TermColor::Default);
        assert_eq!(theme.star.other.connected, Shade { color: TermColor::Default, dim: false, bold: false });
        assert_ne!(theme.star.other.connected, theme.star.manual.connected);
    }

    /// A short-lived connection's dot never looks like another type's: on every bundled scheme
    /// and on palettes where ANSI 8 doesn't show (Nord's, xterm's with a darkened ANSI 8, and one
    /// with no colour but the background), at every depth, as a scheme and as a reported palette.
    #[test]
    fn other_dots_differ_from_every_type() {
        let hex = |value: u32| {
            let [_, r, g, b] = value.to_be_bytes();
            Rgb(r, g, b)
        };
        let nord_ansi = [
            0x3b4252, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x88c0d0, 0xe5e9f0, 0x4c566a, 0xbf616a,
            0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x8fbcbb, 0xeceff4,
        ];
        let nord = Palette {
            ansi: nord_ansi.map(|value| Some(hex(value))),
            foreground: Some(hex(0xd8dee9)),
            background: Some(hex(0x2e3440)),
        };
        // Nord's separators and empty cells stay its frost blue at 16 colours, as no grey of its
        // shows; only the star leaves the blue to full-relay peers.
        let nord_16 = Theme::new(&Source::Terminal, Depth::C16, &nord);
        assert_eq!((nord_16.faint, nord_16.star.other.connected.color), (TermColor::Ansi(4), TermColor::Default));
        let mut dark_grey = Palette {
            ansi: color::XTERM_16.map(Some),
            foreground: Some(Rgb(200, 200, 200)),
            background: Some(Rgb(0, 0, 0)),
        };
        if let Some(grey) = dark_grey.ansi.get_mut(8) {
            *grey = Some(Rgb(30, 30, 30));
        }
        let black = Rgb(0, 0, 0);
        let flat = Palette { ansi: [Some(black); 16], foreground: Some(Rgb(120, 120, 120)), background: Some(black) };
        let mut cases: Vec<(String, Source, Palette)> = vec![
            ("nord".into(), Source::Terminal, nord),
            ("xterm, dark ANSI 8".into(), Source::Terminal, dark_grey),
            ("flat".into(), Source::Terminal, flat),
        ];
        for bundled in &bundled::THEMES {
            cases.push((format!("{} scheme", bundled.name), scheme(bundled.name), Palette::default()));
            cases.push((format!("{} reported", bundled.name), Source::Terminal, palette_of(&bundled.scheme)));
        }
        for (name, source, palette) in &cases {
            for depth in [Depth::Truecolor, Depth::C256, Depth::C16] {
                let star = Theme::new(source, depth, palette).star;
                for (kind, shades) in
                    [("full", star.full), ("block", star.block), ("inbound", star.inbound), ("manual", star.manual)]
                {
                    assert_ne!(star.other.connected, shades.connected, "{name} {depth}: other as {kind}");
                }
            }
        }
    }

    /// Mixing is exact at the ends and rounds in between.
    #[test]
    fn mixing() {
        let (a, b) = (Rgb(0, 100, 255), Rgb(255, 0, 0));
        assert_eq!(mix(a, b, 0, 100), a);
        assert_eq!(mix(a, b, 100, 100), b);
        assert_eq!(mix(a, b, 1, 2), Rgb(128, 50, 128));
    }

    /// No code under `src/ui` other than the theme and the terminal names a colour, so panels
    /// can only take theirs from the theme.
    #[test]
    fn panels_take_colours_only_from_the_theme() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui");
        let allowed = [root.join("theme"), root.join("term")];
        let mut pending = vec![root];
        let mut checked = 0;
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if allowed.contains(&path) {
                    continue;
                }
                if path.is_dir() {
                    pending.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let text = crate::io::read_file_to_string(&path, 1 << 20).unwrap();
                    // Tests may name colours, to check what the code draws.
                    let code = text.split("#[cfg(test)]").next().unwrap_or_default();
                    for needle in ["TermColor::", "Rgb(", "Color::", "color::convert", "\\x1b[", "\\u{1b}["] {
                        assert!(!code.contains(needle), "{} names a colour: {needle}", path.display());
                    }
                    checked += 1;
                }
            }
        }
        assert!(checked >= 2);
    }
}
