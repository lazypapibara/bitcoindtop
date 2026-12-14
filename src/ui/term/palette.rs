//! The terminal palette query: the query bytes and the parser of the replies.
//!
//! bitcoindtop asks for the 16 ANSI colours (OSC 4), the default foreground (OSC 10) and background
//! (OSC 11) in one write. Inside tmux each sequence is wrapped for passthrough (`DCS tmux; … ST`, its
//! escapes doubled), which tmux forwards only with `allow-passthrough on`; before them, the plain
//! OSC 10 and 11 go to tmux itself, which from version 3.4 answers with the colours it learnt from
//! the outer terminal, so light and dark are known even without passthrough. Replies that come
//! through passthrough arrive later and take precedence. Outside tmux a final device-attributes
//! request (DA1), which every terminal answers, marks the end of the replies, so the wait usually
//! ends long before the timeout.
//!
//! The parser reads whatever came back, at most [`crate::limits::TERMINAL_REPLY_BYTES`]: replies end
//! with BEL or ST, and give each channel as 1 to 4 hexadecimal digits. Anything else is skipped. It
//! never fails: a missing colour is simply unknown.

// Code reading outside input: no unchecked arithmetic.
#![deny(clippy::arithmetic_side_effects)]

use super::color::Rgb;

/// What the palette query learnt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Palette {
    /// The 16 ANSI colours, each if it was reported.
    pub ansi: [Option<Rgb>; 16],
    /// The default foreground.
    pub foreground: Option<Rgb>,
    /// The default background.
    pub background: Option<Rgb>,
}

impl Palette {
    /// How many of the 18 colours were reported.
    pub fn reported(&self) -> usize {
        [self.foreground, self.background].iter().chain(&self.ansi).filter(|c| c.is_some()).count()
    }

    /// Whether every colour was reported.
    pub fn complete(&self) -> bool {
        self.reported() == 18
    }
}

/// The OSC sequences of the query, without the end marker.
fn osc_queries() -> Vec<String> {
    let mut queries: Vec<String> = (0..16).map(|i| format!("\x1b]4;{i};?\x07")).collect();
    queries.push("\x1b]10;?\x07".to_owned());
    queries.push("\x1b]11;?\x07".to_owned());
    queries
}

/// The device-attributes request that marks the end of the replies.
pub const DA1: &str = "\x1b[c";

/// The bytes to write for the query. Inside tmux, foreground and background are first asked of tmux
/// itself, then every OSC sequence is wrapped for passthrough, and no DA1 is sent, since tmux would
/// answer it itself before the outer terminal's replies arrive.
pub fn query(in_tmux: bool) -> String {
    let queries = osc_queries().concat();
    if in_tmux {
        format!("\x1b]10;?\x07\x1b]11;?\x07\x1bPtmux;{}\x1b\\", queries.replace('\x1b', "\x1b\x1b"))
    } else {
        format!("{queries}{DA1}")
    }
}

/// Whether `bytes` hold the answer to DA1: `ESC [ ?`, digits and semicolons, `c`.
pub fn has_da1_reply(bytes: &[u8]) -> bool {
    let mut rest = bytes;
    while let Some(start) = find(rest, b"\x1b[?") {
        rest = rest.get(start.saturating_add(3)..).unwrap_or_default();
        let params = rest.iter().take_while(|&&b| b.is_ascii_digit() || b == b';').count();
        if rest.get(params) == Some(&b'c') {
            return true;
        }
    }
    false
}

/// Reads every complete OSC 4, 10 and 11 reply in `bytes`.
pub fn parse(bytes: &[u8]) -> Palette {
    let mut palette = Palette::default();
    let mut rest = bytes;
    while let Some(start) = find(rest, b"\x1b]") {
        rest = rest.get(start.saturating_add(2)..).unwrap_or_default();
        // The reply runs to BEL or ST, whichever comes first.
        let bel = rest.iter().position(|&b| b == 0x07);
        let st = find(rest, b"\x1b\\");
        let (end, skip) = match (bel, st) {
            (Some(b), Some(s)) if s < b => (s, 2),
            (Some(b), _) => (b, 1),
            (None, Some(s)) => (s, 2),
            (None, None) => break,
        };
        if let Some(body) = rest.get(..end).and_then(|body| std::str::from_utf8(body).ok()) {
            apply(&mut palette, body);
        }
        rest = rest.get(end.saturating_add(skip)..).unwrap_or_default();
    }
    palette
}

/// Stores the colour of one reply body, such as `4;1;rgb:cccc/0000/0000` or `11;rgb:30/34/46`. A
/// body without a readable colour leaves what an earlier reply gave: inside tmux, foreground and
/// background are answered twice, by tmux and by the outer terminal.
fn apply(palette: &mut Palette, body: &str) {
    let mut parts = body.split(';');
    match (parts.next(), parts.next(), parts.next()) {
        (Some("4"), Some(index), Some(spec)) => {
            if let (Ok(index), Some(color)) = (index.parse::<usize>(), parse_color(spec))
                && let Some(slot) = palette.ansi.get_mut(index)
            {
                *slot = Some(color);
            }
        }
        (Some("10"), Some(spec), None) => palette.foreground = parse_color(spec).or(palette.foreground),
        (Some("11"), Some(spec), None) => palette.background = parse_color(spec).or(palette.background),
        _ => {}
    }
}

/// A colour in X11 form: `rgb:R/G/B` (or `rgba:R/G/B/A`), each channel 1 to 4 hexadecimal digits.
pub fn parse_color(spec: &str) -> Option<Rgb> {
    let channels = spec.strip_prefix("rgb:").or_else(|| spec.strip_prefix("rgba:"))?;
    let mut values = channels.split('/').map(channel);
    let (r, g, b) = (values.next()??, values.next()??, values.next()??);
    Some(Rgb(r, g, b))
}

/// One channel of 1 to 4 hexadecimal digits, scaled to 0–255.
fn channel(digits: &str) -> Option<u8> {
    if digits.is_empty() || digits.len() > 4 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(digits, 16).ok()?;
    // The largest value of 1 to 4 hexadecimal digits.
    let max: u32 = *[0xF, 0xFF, 0xFFF, 0xFFFF].get(digits.len().checked_sub(1)?)?;
    let scaled = value.checked_mul(255)?.checked_add(max.checked_div(2)?)?.checked_div(max)?;
    u8::try_from(scaled).ok()
}

/// The position of `needle` in `haystack`.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The query asks for 16 + 2 colours; outside tmux it ends with DA1, inside it is wrapped.
    #[test]
    fn query_bytes() {
        let plain = query(false);
        assert_eq!(plain.matches("\x1b]4;").count(), 16);
        assert!(plain.contains("\x1b]10;?\x07\x1b]11;?\x07") && plain.ends_with(DA1));
        let wrapped = query(true);
        assert!(wrapped.starts_with("\x1b]10;?\x07\x1b]11;?\x07\x1bPtmux;\x1b\x1b]4;0;?\x07"));
        assert!(wrapped.ends_with("\x1b\\"));
        assert!(!wrapped.contains(DA1));
    }

    /// Real replies, with both terminators and both digit widths.
    #[test]
    fn replies() {
        let bytes = b"\x1b]4;0;rgb:5151/5757/6d6d\x1b\\\x1b]4;1;rgb:e7/82/84\x07\x1b]10;rgb:c6c6/d0d0/f5f5\x1b\\\x1b]11;rgb:3030/3434/4646\x07\x1b[?62;22c";
        let palette = parse(bytes);
        assert_eq!(palette.ansi[0], Some(Rgb(0x51, 0x57, 0x6d)));
        assert_eq!(palette.ansi[1], Some(Rgb(0xe7, 0x82, 0x84)));
        assert_eq!(palette.foreground, Some(Rgb(0xc6, 0xd0, 0xf5)));
        assert_eq!(palette.background, Some(Rgb(0x30, 0x34, 0x46)));
        assert_eq!(palette.reported(), 4);
        assert!(has_da1_reply(bytes));
    }

    /// Partial, cut and malformed replies give what is complete and nothing else.
    #[test]
    fn partial_and_malformed() {
        assert_eq!(parse(b""), Palette::default());
        assert_eq!(parse(b"\x1b]4;3;rgb:ff/ff").ansi[3], None);
        assert_eq!(parse(b"\x1b]4;99;rgb:ff/ff/ff\x07").reported(), 0);
        assert_eq!(parse(b"\x1b]4;2;rgb:zz/00/00\x07").reported(), 0);
        assert_eq!(parse(b"\x1b]11;rgb:12345/0/0\x07").background, None);
        assert_eq!(parse(b"\x1b]11;rgba:ffff/0000/0000/ffff\x07").background, Some(Rgb(255, 0, 0)));
        let twice = parse(b"\x1b]10;rgb:ff/ff/ff\x07\x1b]11;rgb:30/34/46\x07\x1b]10;bad\x07\x1b]11;rgb:zz/0/0\x07");
        assert_eq!((twice.foreground, twice.background), (Some(Rgb(255, 255, 255)), Some(Rgb(0x30, 0x34, 0x46))));
        assert!(!has_da1_reply(b"\x1b[?62;22"));
        assert!(!has_da1_reply(b"\x1b]11;rgb:0/0/0\x07"));
    }

    /// Channel widths scale to 8 bits.
    #[test]
    fn channels() {
        assert_eq!(parse_color("rgb:f/8/0"), Some(Rgb(255, 136, 0)));
        assert_eq!(parse_color("rgb:fff/800/000"), Some(Rgb(255, 128, 0)));
        assert_eq!(parse_color("rgb:ffff/8080/0000"), Some(Rgb(255, 128, 0)));
        assert_eq!(parse_color("#ff8000"), None);
    }
}
