//! The bundled themes, all MIT-licensed; their authors are credited in `CREDITS`.
//!
//! - **Catppuccin**, its four flavours, with the values of the `.itermcolors` files in
//!   iTerm2-Color-Schemes; a test checks them against copies of those files.
//! - **Solarized**, light and dark, from Ethan Schoonover's palette and its terminal mapping, as his
//!   original README gives them, rather than from the collection's file, which is GPL.

use super::Scheme;
use crate::ui::term::color::Rgb;

/// A theme that ships in the binary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bundled {
    /// The name `--theme` takes.
    pub name: &'static str,
    /// A few words for `--list-themes`.
    pub about: &'static str,
    /// Its colours.
    pub scheme: Scheme,
}

/// `0xRRGGBB` as a colour.
const fn hex(value: u32) -> Rgb {
    let [_, r, g, b] = value.to_be_bytes();
    Rgb(r, g, b)
}

/// Sixteen `0xRRGGBB` values as colours.
const fn ansi(values: [u32; 16]) -> [Rgb; 16] {
    let mut colors = [Rgb(0, 0, 0); 16];
    let mut i = 0;
    while i < 16 {
        #[expect(clippy::indexing_slicing, reason = "i < 16 in both arrays; `get` isn't usable in a const fn here")]
        {
            colors[i] = hex(values[i]);
        }
        i += 1;
    }
    colors
}

/// Solarized's sixteen colours (Ethan Schoonover, MIT).
mod solarized {
    /// Darkest background tone.
    pub const BASE03: u32 = 0x002b36;
    /// Dark background highlights.
    pub const BASE02: u32 = 0x073642;
    /// Dark secondary content.
    pub const BASE01: u32 = 0x586e75;
    /// Light body text.
    pub const BASE00: u32 = 0x657b83;
    /// Dark body text.
    pub const BASE0: u32 = 0x839496;
    /// Dark emphasised content.
    pub const BASE1: u32 = 0x93a1a1;
    /// Light background highlights.
    pub const BASE2: u32 = 0xeee8d5;
    /// Lightest background tone.
    pub const BASE3: u32 = 0xfdf6e3;
    /// Yellow.
    pub const YELLOW: u32 = 0xb58900;
    /// Orange.
    pub const ORANGE: u32 = 0xcb4b16;
    /// Red.
    pub const RED: u32 = 0xdc322f;
    /// Magenta.
    pub const MAGENTA: u32 = 0xd33682;
    /// Violet.
    pub const VIOLET: u32 = 0x6c71c4;
    /// Blue.
    pub const BLUE: u32 = 0x268bd2;
    /// Cyan.
    pub const CYAN: u32 = 0x2aa198;
    /// Green.
    pub const GREEN: u32 = 0x859900;

    /// The terminal mapping of Solarized's README, the same for light and dark.
    pub const ANSI: [u32; 16] = [
        BASE02, RED, GREEN, YELLOW, BLUE, MAGENTA, CYAN, BASE2, //
        BASE03, ORANGE, BASE01, BASE00, BASE0, VIOLET, BASE1, BASE3,
    ];
}

/// Every bundled theme, in the order `--list-themes` shows them.
pub const THEMES: [Bundled; 6] = [
    Bundled {
        name: "catppuccin-latte",
        about: "Catppuccin Latte, light",
        scheme: Scheme {
            ansi: ansi([
                0xbcc0cc, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299, 0x5c5f77, //
                0xacb0be, 0xe7103f, 0x46b02f, 0xe49931, 0x3878f6, 0xef95d7, 0x19a1a8, 0x6c6f85,
            ]),
            foreground: hex(0x4c4f69),
            background: hex(0xeff1f5),
        },
    },
    Bundled {
        name: "catppuccin-frappe",
        about: "Catppuccin Frappé, dark",
        scheme: Scheme {
            ansi: ansi([
                0x51576d, 0xe78284, 0xa6d189, 0xe5c890, 0x8caaee, 0xf4b8e4, 0x81c8be, 0xb5bfe2, //
                0x626880, 0xeda0a2, 0xb9dba2, 0xecd7ae, 0xadc2f3, 0xf38ed8, 0x98d2ca, 0xa5adce,
            ]),
            foreground: hex(0xc6d0f5),
            background: hex(0x303446),
        },
    },
    Bundled {
        name: "catppuccin-macchiato",
        about: "Catppuccin Macchiato, dark",
        scheme: Scheme {
            ansi: ansi([
                0x494d64, 0xed8796, 0xa6da95, 0xeed49f, 0x8aadf4, 0xf5bde6, 0x8bd5ca, 0xb8c0e0, //
                0x5b6078, 0xf2a7b2, 0xbde3b0, 0xf4e3c1, 0xadc5f7, 0xf493da, 0xa5ded6, 0xa5adcb,
            ]),
            foreground: hex(0xcad3f5),
            background: hex(0x24273a),
        },
    },
    Bundled {
        name: "catppuccin-mocha",
        about: "Catppuccin Mocha, dark",
        scheme: Scheme {
            ansi: ansi([
                0x45475a, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xbac2de, //
                0x585b70, 0xf7aec2, 0xc2ecbf, 0xfcd682, 0xaeccfc, 0xf398da, 0xb1eae1, 0xa6adc8,
            ]),
            foreground: hex(0xcdd6f4),
            background: hex(0x1e1e2e),
        },
    },
    Bundled {
        name: "solarized-light",
        about: "Solarized, light",
        scheme: Scheme {
            ansi: ansi(solarized::ANSI),
            foreground: hex(solarized::BASE00),
            background: hex(solarized::BASE3),
        },
    },
    Bundled {
        name: "solarized-dark",
        about: "Solarized, dark",
        scheme: Scheme {
            ansi: ansi(solarized::ANSI),
            foreground: hex(solarized::BASE0),
            background: hex(solarized::BASE03),
        },
    },
];

/// The bundled theme called `name`, in any letter case.
pub fn find(name: &str) -> Option<&'static Bundled> {
    THEMES.iter().find(|theme| theme.name.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::ui::theme::itermcolors;

    /// The Catppuccin values are those of the collection's files, copied under tests/fixtures/themes.
    #[test]
    fn catppuccin_matches_its_files() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/themes");
        for flavour in ["latte", "frappe", "macchiato", "mocha"] {
            let path = dir.join(format!("catppuccin-{flavour}.itermcolors"));
            let bytes = crate::io::read_file(&path, crate::limits::THEME_BYTES).unwrap();
            let scheme = itermcolors::parse(&bytes).unwrap();
            assert_eq!(find(&format!("catppuccin-{flavour}")).unwrap().scheme, scheme, "{flavour}");
        }
    }

    /// Solarized follows its README: the same ANSI colours, foreground and background swapped tones.
    #[test]
    fn solarized() {
        let (light, dark) = (find("solarized-light").unwrap().scheme, find("solarized-dark").unwrap().scheme);
        assert_eq!(light.ansi, dark.ansi);
        assert_eq!(dark.background, Rgb(0x00, 0x2b, 0x36));
        assert_eq!(light.background, Rgb(0xfd, 0xf6, 0xe3));
        assert_eq!(dark.ansi[8], dark.background);
    }

    /// Names are unique and found in any case.
    #[test]
    fn names() {
        for (i, theme) in THEMES.iter().enumerate() {
            assert!(THEMES.iter().skip(i + 1).all(|other| other.name != theme.name));
            assert_eq!(find(&theme.name.to_uppercase()), Some(theme));
        }
        assert_eq!(find("terminal"), None);
    }
}
