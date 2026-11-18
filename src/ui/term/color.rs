//! Colours and their conversion to what the terminal can show.
//!
//! crossterm sends any RGB colour as a truecolor escape, whatever the terminal supports, so
//! bitcoindtop converts every theme colour itself, once, when the theme is loaded: to the nearest of
//! the 256-colour palette's fixed entries (the 6×6×6 cube and the grey ramp), to the nearest of the
//! 16 ANSI colours (the terminal's own, when the palette query got them), or to no colour at all.

use super::Depth;

/// A colour as red, green and blue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

/// A colour as the terminal will be told to show it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TermColor {
    /// The terminal's default foreground or background.
    Default,
    /// One of the 16 ANSI colours, 0–15, as the terminal's scheme defines it.
    Ansi(u8),
    /// An entry of the 256-colour palette, 16–255.
    Indexed(u8),
    /// A truecolor value.
    Rgb(Rgb),
}

impl From<TermColor> for ratatui::style::Color {
    /// The same colour for ratatui: the 16 ANSI colours by name, so the terminal's scheme applies.
    fn from(color: TermColor) -> Self {
        use ratatui::style::Color;
        match color {
            TermColor::Default => Color::Reset,
            TermColor::Ansi(i) => match i {
                0 => Color::Black,
                1 => Color::Red,
                2 => Color::Green,
                3 => Color::Yellow,
                4 => Color::Blue,
                5 => Color::Magenta,
                6 => Color::Cyan,
                7 => Color::Gray,
                8 => Color::DarkGray,
                9 => Color::LightRed,
                10 => Color::LightGreen,
                11 => Color::LightYellow,
                12 => Color::LightBlue,
                13 => Color::LightMagenta,
                14 => Color::LightCyan,
                15 => Color::White,
                other => Color::Indexed(other),
            },
            TermColor::Indexed(i) => Color::Indexed(i),
            TermColor::Rgb(Rgb(r, g, b)) => Color::Rgb(r, g, b),
        }
    }
}

/// The 16 ANSI colours as xterm defines them, used when the terminal's own aren't known.
pub const XTERM_16: [Rgb; 16] = [
    Rgb(0, 0, 0),
    Rgb(205, 0, 0),
    Rgb(0, 205, 0),
    Rgb(205, 205, 0),
    Rgb(0, 0, 238),
    Rgb(205, 0, 205),
    Rgb(0, 205, 205),
    Rgb(229, 229, 229),
    Rgb(127, 127, 127),
    Rgb(255, 0, 0),
    Rgb(0, 255, 0),
    Rgb(255, 255, 0),
    Rgb(92, 92, 255),
    Rgb(255, 0, 255),
    Rgb(0, 255, 255),
    Rgb(255, 255, 255),
];

/// The six levels of each channel in the 256-colour cube.
const CUBE_LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];

/// `color` as the terminal should be told to show it at `depth`. `ansi` is the terminal's 16 colours,
/// when known, used to find the nearest one at 16 colours.
pub fn convert(color: Rgb, depth: Depth, ansi: &[Rgb; 16]) -> TermColor {
    match depth {
        Depth::Truecolor => TermColor::Rgb(color),
        Depth::C256 => TermColor::Indexed(nearest_256(color)),
        Depth::C16 => TermColor::Ansi(nearest_16(color, ansi)),
        Depth::None => TermColor::Default,
    }
}

/// The index, 16–255, of the cube or grey-ramp entry nearest to `color`.
pub fn nearest_256(color: Rgb) -> u8 {
    let level = |channel: u8| -> usize {
        let mut best = 0;
        for (i, &value) in CUBE_LEVELS.iter().enumerate() {
            if channel.abs_diff(value) < channel.abs_diff(CUBE_LEVELS.get(best).copied().unwrap_or(0)) {
                best = i;
            }
        }
        best
    };
    let (r, g, b) = (level(color.0), level(color.1), level(color.2));
    let at = |i: usize| CUBE_LEVELS.get(i).copied().unwrap_or(0);
    let cube = Rgb(at(r), at(g), at(b));
    let cube_index = 16 + 36 * r + 6 * g + b;

    // The grey ramp: 232–255, values 8, 18, …, 238.
    let average = (u16::from(color.0) + u16::from(color.1) + u16::from(color.2)) / 3;
    let step = (average.saturating_sub(3) / 10).min(23);
    let grey_value = u8::try_from(8 + step * 10).unwrap_or(238);
    let grey = Rgb(grey_value, grey_value, grey_value);
    let grey_index = 232 + usize::from(step);

    let index = if distance(color, grey) < distance(color, cube) { grey_index } else { cube_index };
    u8::try_from(index).unwrap_or(15)
}

/// The index, 0–15, of the colour of `ansi` nearest to `color`.
pub fn nearest_16(color: Rgb, ansi: &[Rgb; 16]) -> u8 {
    let mut best = (0_u8, u32::MAX);
    for (i, &candidate) in (0_u8..).zip(ansi) {
        let d = distance(color, candidate);
        if d < best.1 {
            best = (i, d);
        }
    }
    best.0
}

/// How different two colours look: the "redmean" approximation of perceived distance, squared.
pub fn distance(a: Rgb, b: Rgb) -> u32 {
    let mean = (u32::from(a.0) + u32::from(b.0)) / 2;
    let (dr, dg, db) = (u32::from(a.0.abs_diff(b.0)), u32::from(a.1.abs_diff(b.1)), u32::from(a.2.abs_diff(b.2)));
    (((512 + mean) * dr * dr) >> 8) + 4 * dg * dg + (((767 - mean) * db * db) >> 8)
}

/// Whether `color` is light, by its relative luminance (ITU-R BT.709 weights, without gamma).
pub fn is_light(color: Rgb) -> bool {
    let luminance = 0.2126 * f64::from(color.0) + 0.7152 * f64::from(color.1) + 0.0722 * f64::from(color.2);
    luminance > 127.5
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Exact cube and grey colours map to their own entries; others to the nearest.
    #[test]
    fn to_256() {
        assert_eq!(nearest_256(Rgb(255, 0, 0)), 196);
        assert_eq!(nearest_256(Rgb(0, 0, 0)), 16);
        assert_eq!(nearest_256(Rgb(255, 255, 255)), 231);
        assert_eq!(nearest_256(Rgb(95, 135, 175)), 16 + 36 + 2 * 6 + 3);
        assert_eq!(nearest_256(Rgb(128, 128, 128)), 244);
        assert_eq!(nearest_256(Rgb(8, 8, 8)), 232);
        assert_eq!(nearest_256(Rgb(238, 238, 238)), 255);
        // Catppuccin Frappé's blue, #8caaee: the cube's (135, 175, 255).
        assert_eq!(nearest_256(Rgb(0x8c, 0xaa, 0xee)), 16 + 36 * 2 + 6 * 3 + 5);
        for value in 0..=255 {
            assert!(nearest_256(Rgb(value, value / 2, 255 - value)) >= 16);
        }
    }

    /// The nearest of the 16, with xterm's colours or with a terminal's own.
    #[test]
    fn to_16() {
        assert_eq!(nearest_16(Rgb(250, 10, 10), &XTERM_16), 9);
        assert_eq!(nearest_16(Rgb(200, 0, 0), &XTERM_16), 1);
        assert_eq!(nearest_16(Rgb(10, 10, 10), &XTERM_16), 0);
        let mut custom = XTERM_16;
        custom[4] = Rgb(0x8c, 0xaa, 0xee);
        assert_eq!(nearest_16(Rgb(0x8a, 0xab, 0xf0), &custom), 4);
    }

    /// Every depth below truecolor gives no RGB colour.
    #[test]
    fn depths() {
        let color = Rgb(0x12, 0x34, 0x56);
        assert_eq!(convert(color, Depth::Truecolor, &XTERM_16), TermColor::Rgb(color));
        for depth in [Depth::C256, Depth::C16, Depth::None] {
            assert!(!matches!(convert(color, depth, &XTERM_16), TermColor::Rgb(_)));
        }
        assert_eq!(convert(color, Depth::None, &XTERM_16), TermColor::Default);
    }

    /// Every kind of colour reaches ratatui as the same colour; ANSI ones by name.
    #[test]
    fn to_ratatui() {
        use ratatui::style::Color;
        assert_eq!(Color::from(TermColor::Default), Color::Reset);
        assert_eq!(Color::from(TermColor::Ansi(1)), Color::Red);
        assert_eq!(Color::from(TermColor::Ansi(8)), Color::DarkGray);
        assert_eq!(Color::from(TermColor::Ansi(15)), Color::White);
        assert_eq!(Color::from(TermColor::Indexed(196)), Color::Indexed(196));
        assert_eq!(Color::from(TermColor::Rgb(Rgb(1, 2, 3))), Color::Rgb(1, 2, 3));
    }

    /// Light and dark backgrounds.
    #[test]
    fn lightness() {
        assert!(is_light(Rgb(0xef, 0xf1, 0xf5)));
        assert!(!is_light(Rgb(0x30, 0x34, 0x46)));
    }
}
