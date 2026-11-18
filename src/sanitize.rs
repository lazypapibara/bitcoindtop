//! Making outside text safe to show and to log.
//!
//! Text that bitcoindtop didn't write itself (a path from the command line, and later user agents,
//! coinbase tags and lines of the node's log) can contain control characters and escape sequences.
//! Printed as they are, they could clear the screen, move the cursor, set the window title or forge a
//! line in the log. This module turns every such character into a visible escape, so the text is shown
//! as plain characters and nothing in it is acted on.
//!
//! Two variants: [`for_message`] for errors and the log, where the escape must say exactly what was
//! there, and [`for_screen`] for drawing, where every such character takes one cell as `�`.

// Code reading outside input: no unchecked arithmetic.
#![deny(clippy::arithmetic_side_effects)]

use std::borrow::Cow;

/// Returns `text` with every character that could act on a terminal or a log replaced by a visible
/// escape such as `\u{1b}`, and every other character unchanged.
///
/// Escaped: control characters (DEL and, which include ESC and the 8-bit CSI), line and paragraph
/// separators, and the Unicode bidirectional controls, which can make text read differently from what
/// it contains. Borrows `text` when there is nothing to escape, which is the usual case.
pub fn for_message(text: &str) -> Cow<'_, str> {
    if !text.chars().any(needs_escape) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len().saturating_add(16));
    for c in text.chars() {
        if needs_escape(c) {
            // `escape_unicode` always gives the `\u{…}` form, so the result is unambiguous.
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

/// Returns `text` with every character that [`for_message`] would escape replaced by `�` (U+FFFD),
/// and every other character unchanged.
///
/// For drawing: the replacement takes one cell, like a character the font lacks, so the layout stays
/// as measured. Borrows `text` when there is nothing to replace.
pub fn for_screen(text: &str) -> Cow<'_, str> {
    if !text.chars().any(needs_escape) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(text.chars().map(|c| if needs_escape(c) { char::REPLACEMENT_CHARACTER } else { c }).collect())
}

/// Whether `c` must be escaped by [`for_message`] or replaced by [`for_screen`].
///
/// Besides controls and separators, every invisible "format" character of Unicode (category Cf:
/// zero-width spaces and joiners, the byte-order mark, the soft hyphen, tag characters, invisible
/// operators, bidirectional controls) and the Hangul fillers, which draw as nothing: they could
/// hide text in a user agent or a coinbase tag. Escaping the zero-width joiner
/// splits emoji sequences, which is fine for text nobody vouches for.
///
/// U+2800, the blank braille pattern, is escaped too, but it is also the empty cell of the braille
/// graphs (`ui::widgets::graph`): graph text must never pass through here, or its empty cells
/// would turn into U+FFFD.
fn needs_escape(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            // Line and paragraph separators: some terminals and viewers start a new line.
            '\u{2028}' | '\u{2029}'
            // Format characters (Unicode category Cf), the bidirectional controls among them.
            | '\u{00AD}'
            | '\u{0600}'..='\u{0605}'
            | '\u{061C}'
            | '\u{06DD}'
            | '\u{070F}'
            | '\u{0890}'..='\u{0891}'
            | '\u{08E2}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{110BD}'
            | '\u{110CD}'
            | '\u{13430}'..='\u{1343F}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0001}'
            | '\u{E0020}'..='\u{E007F}'
            // Hangul fillers, letters that draw as blank space.
            | '\u{115F}' | '\u{1160}' | '\u{3164}' | '\u{FFA0}'
            // Other invisible marks: the combining grapheme joiner, the blank braille pattern, the
            // variation selectors (a known channel for hiding data in text), Mongolian free variation
            // selectors and Khmer inherent vowels.
            | '\u{034F}'
            | '\u{2800}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{E0100}'..='\u{E01EF}'
            | '\u{180B}'..='\u{180D}'
            | '\u{17B4}'..='\u{17B5}'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Invisible characters are made visible.
    #[test]
    fn invisible_characters_are_escaped() {
        for c in [
            '\u{00AD}',
            '\u{180E}',
            '\u{200B}',
            '\u{200C}',
            '\u{200D}',
            '\u{2060}',
            '\u{2062}',
            '\u{FEFF}',
            '\u{E0041}',
            '\u{E007F}',
            '\u{115F}',
            '\u{1160}',
            '\u{3164}',
            '\u{FFA0}',
            '\u{034F}',
            '\u{2800}',
            '\u{FE0F}',
            '\u{E0100}',
            '\u{180B}',
            '\u{17B4}',
        ] {
            let text = format!("Foundry{c}USA");
            assert!(for_message(&text).contains("\\u{"), "{:?}", c);
            assert_eq!(for_screen(&text).chars().filter(|&x| x == char::REPLACEMENT_CHARACTER).count(), 1, "{:?}", c);
        }
        // Visible text in many scripts stays as it is.
        let text = "Ünïcödé · 東京 · مرحبا · Привет · ⣿⣀ · 🙂";
        assert!(matches!(for_message(text), Cow::Borrowed(_)));
    }

    /// Ordinary text, including non-ASCII letters, comes back unchanged and without a copy.
    #[test]
    fn plain_text_is_borrowed() {
        let text = "Satoshi Nakamoto · 東京 · /home/satoshi/.bitcoin/bitcoin.conf";
        assert!(matches!(for_message(text), Cow::Borrowed(t) if t == text));
    }

    /// An escape sequence that would clear the screen is shown as text.
    #[test]
    fn escape_sequences_are_made_visible() {
        assert_eq!(for_message("a\x1b[2Jb"), "a\\u{1b}[2Jb");
    }

    /// Newlines and carriage returns can't forge a new log line.
    #[test]
    fn line_breaks_are_escaped() {
        assert_eq!(for_message("x\nWARN fake\r"), "x\\u{a}WARN fake\\u{d}");
    }

    /// C1 controls, including the 8-bit CSI, and DEL are escaped too.
    #[test]
    fn c1_controls_and_del_are_escaped() {
        assert_eq!(for_message("\u{9b}31m\u{7f}"), "\\u{9b}31m\\u{7f}");
    }

    /// On screen, each dangerous character becomes one `�`, and plain text is borrowed.
    #[test]
    fn screen_variant_replaces_with_one_character() {
        assert_eq!(for_screen("a\x1b[2Jb\u{202E}c\n"), "a�[2Jb�c�");
        assert!(matches!(for_screen("東京 tip"), Cow::Borrowed(_)));
    }

    /// Bidirectional overrides and line separators are escaped.
    #[test]
    fn bidi_controls_and_separators_are_escaped() {
        assert_eq!(for_message("a\u{202E}b\u{2066}c\u{2028}"), "a\\u{202e}b\\u{2066}c\\u{2028}");
    }
}
