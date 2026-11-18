//! The terminal: how many colours it shows, what its colours are, and converting
//! colours to what it can show.
//!
//! Colour depth is chosen in this order, so that the widest range of terminals gets the best they
//! can show without any setting, and any of them can be set by hand:
//!
//! 1. `--color` (`truecolor`, `256`, `16`, `none`), when given;
//! 2. `NO_COLOR`, set to anything, means no colour (no-color.org);
//! 3. `COLORTERM` set to `truecolor` or `24bit` means truecolor; most modern terminals set it, and it
//!    can be forwarded over SSH;
//! 4. inside tmux (`TMUX` set), truecolor: tmux 2.2 and later accept it from programs and convert it
//!    themselves for an outer terminal that can't show it;
//! 5. a `TERM` of a terminal known to support truecolor (Ghostty, kitty, WezTerm, Alacritty, foot,
//!    Contour, Rio, or any `*-direct` entry) means truecolor;
//! 6. a marker a truecolor terminal leaves when bitcoindtop runs in it directly: `TERM_PROGRAM` of
//!    iTerm2, WezTerm, Ghostty, VS Code, Hyper, Tabby, Warp or Rio; `WT_SESSION` (Windows Terminal);
//!    `KONSOLE_VERSION`; `VTE_VERSION` from 0.36 (GNOME Terminal, Tilix, Terminator and other VTE
//!    terminals);
//! 7. a `TERM` with `256color` means 256 colours, `dumb` or none means no colour, anything else 16.
//!
//! These markers rarely cross SSH, where most terminals arrive as `xterm-256color`: 256 colours, a
//! safe choice that every common terminal shows. The README says how to get truecolor there.

pub mod color;
pub mod palette;
pub mod tty;

use std::ffi::OsString;
use std::fmt;

/// How many colours the terminal shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Depth {
    /// 24-bit colour.
    Truecolor,
    /// The 256-colour palette.
    C256,
    /// The 16 ANSI colours.
    C16,
    /// No colour at all.
    None,
}

impl Depth {
    /// The depth named as on the command line.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "truecolor" | "24bit" => Some(Self::Truecolor),
            "256" => Some(Self::C256),
            "16" => Some(Self::C16),
            "none" => Some(Self::None),
            _ => None,
        }
    }
}

impl fmt::Display for Depth {
    /// The command-line name.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Truecolor => "truecolor",
            Self::C256 => "256",
            Self::C16 => "16",
            Self::None => "none",
        })
    }
}

/// The terminal options from the command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// `--color`: a depth, or `None` for automatic.
    pub color: Option<Depth>,
    /// Whether to ask the terminal for its palette; `--no-palette-query` turns it off.
    pub palette_query: bool,
}

impl Default for Options {
    /// Automatic depth, palette query on.
    fn default() -> Self {
        Self { color: None, palette_query: true }
    }
}

/// `TERM` values of terminals known to support truecolor.
const TRUECOLOR_TERMS: [&str; 8] =
    ["xterm-ghostty", "xterm-kitty", "wezterm", "alacritty", "foot", "contour", "rio", "xterm-rio"];

/// `TERM_PROGRAM` values of terminals that support truecolor.
const TRUECOLOR_PROGRAMS: [&str; 8] =
    ["iTerm.app", "WezTerm", "ghostty", "vscode", "Hyper", "Tabby", "WarpTerminal", "rio"];

/// The first VTE version with truecolor: 0.36, written as 3600.
const VTE_TRUECOLOR: u32 = 3600;

/// The colour depth for `option`, and why, reading the environment through `env`.
pub fn detect(option: Option<Depth>, env: impl Fn(&str) -> Option<OsString>) -> (Depth, &'static str) {
    if let Some(depth) = option {
        return (depth, "--color");
    }
    let text = |name| env(name).map(|v| v.to_string_lossy().into_owned());
    if env("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return (Depth::None, "NO_COLOR");
    }
    if text("COLORTERM").is_some_and(|v| v == "truecolor" || v == "24bit") {
        return (Depth::Truecolor, "COLORTERM");
    }
    if in_tmux(&env) {
        return (Depth::Truecolor, "tmux");
    }
    let term = text("TERM").unwrap_or_default();
    if TRUECOLOR_TERMS.contains(&term.as_str()) || term.ends_with("-direct") {
        return (Depth::Truecolor, "TERM");
    }
    if text("TERM_PROGRAM").is_some_and(|program| TRUECOLOR_PROGRAMS.contains(&program.as_str())) {
        return (Depth::Truecolor, "TERM_PROGRAM");
    }
    if env("WT_SESSION").is_some() || env("KONSOLE_VERSION").is_some() {
        return (Depth::Truecolor, "terminal marker");
    }
    if text("VTE_VERSION").and_then(|v| v.parse::<u32>().ok()).is_some_and(|v| v >= VTE_TRUECOLOR) {
        return (Depth::Truecolor, "VTE_VERSION");
    }
    if term.contains("256color") {
        return (Depth::C256, "TERM");
    }
    if term == "dumb" || term.is_empty() {
        return (Depth::None, "TERM");
    }
    (Depth::C16, "TERM")
}

/// Whether bitcoindtop runs inside tmux, which sets `TMUX` in its panes.
pub fn in_tmux(env: &impl Fn(&str) -> Option<OsString>) -> bool {
    env("TMUX").is_some_and(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// The depth with exactly the variables in `vars`.
    fn with(option: Option<Depth>, vars: &[(&str, &str)]) -> (Depth, &'static str) {
        let env: HashMap<&str, OsString> = vars.iter().map(|(k, v)| (*k, OsString::from(v))).collect();
        detect(option, |name| env.get(name).cloned())
    }

    /// Every rule, in order.
    #[test]
    fn detection() {
        assert_eq!(with(Some(Depth::C16), &[("COLORTERM", "truecolor")]), (Depth::C16, "--color"));
        assert_eq!(with(None, &[("NO_COLOR", "1"), ("COLORTERM", "truecolor")]), (Depth::None, "NO_COLOR"));
        assert_eq!(with(None, &[("NO_COLOR", ""), ("COLORTERM", "24bit")]), (Depth::Truecolor, "COLORTERM"));
        assert_eq!(with(None, &[("TERM", "xterm-ghostty")]), (Depth::Truecolor, "TERM"));
        assert_eq!(with(None, &[("TERM", "xterm-direct")]), (Depth::Truecolor, "TERM"));
        assert_eq!(with(None, &[("TERM", "xterm-256color")]), (Depth::C256, "TERM"));
        assert_eq!(
            with(None, &[("TERM", "tmux-256color"), ("TMUX", "/tmp/tmux-1000/default,1,0")]),
            (Depth::Truecolor, "tmux")
        );
        for (program, depth) in
            [("iTerm.app", Depth::Truecolor), ("WezTerm", Depth::Truecolor), ("Apple_Terminal", Depth::C256)]
        {
            assert_eq!(with(None, &[("TERM", "xterm-256color"), ("TERM_PROGRAM", program)]).0, depth, "{program}");
        }
        for marker in ["WT_SESSION", "KONSOLE_VERSION"] {
            assert_eq!(with(None, &[("TERM", "xterm-256color"), (marker, "1")]), (Depth::Truecolor, "terminal marker"));
        }
        assert_eq!(
            with(None, &[("TERM", "xterm-256color"), ("VTE_VERSION", "7600")]),
            (Depth::Truecolor, "VTE_VERSION")
        );
        assert_eq!(with(None, &[("TERM", "xterm-256color"), ("VTE_VERSION", "3405")]), (Depth::C256, "TERM"));
        assert_eq!(with(None, &[("TERM", "screen-256color"), ("STY", "1234.pts-0")]), (Depth::C256, "TERM"));
        assert_eq!(with(None, &[("TERM", "xterm")]), (Depth::C16, "TERM"));
        assert_eq!(with(None, &[("TERM", "dumb")]), (Depth::None, "TERM"));
        assert_eq!(with(None, &[]), (Depth::None, "TERM"));
    }

    /// Depth names round-trip.
    #[test]
    fn names() {
        for depth in [Depth::Truecolor, Depth::C256, Depth::C16, Depth::None] {
            assert_eq!(Depth::parse(&depth.to_string()), Some(depth));
        }
        assert_eq!(Depth::parse("auto"), None);
    }
}
