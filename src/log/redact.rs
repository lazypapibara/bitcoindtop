//! Masking known secrets in log messages, as defence in depth.
//!
//! Secrets are kept in [`Secret`]s, which never format as their text, so they shouldn't reach a
//! message in the first place. If one does anyway, through a payload at trace level or a careless
//! `expose`, the logger replaces every occurrence of every registered secret with `***` before the
//! record is written.

use std::borrow::Cow;
use std::collections::VecDeque;

use zeroize::Zeroizing;

use crate::secret::{MASK, Secret};

/// How many secrets are kept, their encoded forms included. A long session sees a new cookie at every
/// node restart; past this number the oldest is dropped, being the least likely to turn up again.
const MAX_SECRETS: usize = 128;

/// How many forms of the configured credentials are kept for the whole session, never dropped for a
/// cookie: a password and its user take a dozen.
const MAX_KEPT: usize = 32;

/// The secrets masked in every message.
pub(super) struct Redactor {
    /// Copies of the registered secrets, oldest first, wiped when dropped like the originals.
    secrets: VecDeque<Secret>,
    /// Copies of the configured credentials, which stay for the whole session.
    kept: Vec<Secret>,
}

impl Redactor {
    /// A redactor with no secrets; `const` so it can live in a `static`.
    pub(super) const fn new() -> Self {
        Self { secrets: VecDeque::new(), kept: Vec::new() }
    }

    /// Adds `secret` and the forms it takes when written escaped: as Rust's `Debug` prints it, as
    /// JSON writes it, and percent-encoded. A password with a quote, a backslash or a tab would
    /// otherwise reach the log in one of those forms unmasked. With `keep`, the forms stay for the
    /// whole session, up to [`MAX_KEPT`]; otherwise the oldest go past [`MAX_SECRETS`].
    pub(super) fn add(&mut self, secret: &Secret, keep: bool) {
        let text = secret.expose();
        // Each form is built where it is kept, or wiped: none is left behind unwiped. The buffers
        // are sized for the longest form up front, so they never grow and leave a copy.
        let mut debug = String::with_capacity(text.len().saturating_mul(10));
        debug.extend(text.escape_debug());
        let forms = [debug, json_escaped(text), percent_encoded(text)];
        self.add_one(secret.clone(), keep);
        for form in forms {
            self.add_one(Secret::new(form), keep);
        }
    }

    /// Adds one form, unless it is empty or already known.
    fn add_one(&mut self, secret: Secret, keep: bool) {
        if secret.is_empty() || self.kept.contains(&secret) {
            return;
        }
        if keep && self.kept.len() < MAX_KEPT {
            self.secrets.retain(|known| *known != secret);
            self.kept.push(secret);
            return;
        }
        if self.secrets.contains(&secret) {
            return;
        }
        if self.secrets.len() >= MAX_SECRETS {
            self.secrets.pop_front();
        }
        self.secrets.push_back(secret);
    }

    /// `text` with every registered secret replaced by `***`. Longer secrets are masked first, so a
    /// secret that contains another is masked whole. Borrows `text` when it holds no secret.
    pub(super) fn mask<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let mut found: Vec<&str> =
            self.kept.iter().chain(&self.secrets).map(Secret::expose).filter(|secret| text.contains(secret)).collect();
        if found.is_empty() {
            return Cow::Borrowed(text);
        }
        found.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
        // Each step's text still holds the secrets not yet replaced: it is built in a buffer sized
        // for it up front, so growing it leaves no copy behind, and wiped when the next replaces it.
        let mut masked = Zeroizing::new(text.to_owned());
        for secret in found {
            let room = MASK.len().saturating_mul(masked.matches(secret).count());
            let mut next = Zeroizing::new(String::with_capacity(masked.len().saturating_add(room)));
            let mut from = 0;
            for (at, _) in masked.match_indices(secret) {
                next.push_str(masked.get(from..at).unwrap_or_default());
                next.push_str(MASK);
                from = at.saturating_add(secret.len());
            }
            next.push_str(masked.get(from..).unwrap_or_default());
            masked = next;
        }
        Cow::Owned(std::mem::take(&mut *masked))
    }
}

/// `text` as JSON writes it inside a string, without the quotes around it. Written into a buffer
/// sized for its longest form and wiped after, so no copy of the secret is left unwiped.
fn json_escaped(text: &str) -> String {
    // JSON writes a control character as six bytes, `\u00XX`, and any other in two at most.
    let mut json = Zeroizing::new(Vec::with_capacity(text.len().saturating_mul(6).saturating_add(2)));
    if serde_json::to_writer(&mut *json, text).is_err() {
        return String::new();
    }
    // One quote off each end: the secret's own last character may be an escaped quote.
    std::str::from_utf8(&json)
        .ok()
        .and_then(|quoted| quoted.strip_prefix('"')?.strip_suffix('"'))
        .map(str::to_owned)
        .unwrap_or_default()
}

/// `text` with every byte outside the unreserved set of RFC 3986 written as `%XX`.
fn percent_encoded(text: &str) -> String {
    let mut out = String::with_capacity(text.len().saturating_mul(3));
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            // Pushed digit by digit: a formatted "%XX" would be a copy of part of the secret.
            out.push('%');
            for digit in [byte >> 4, byte & 0x0f] {
                out.extend(char::from_digit(u32::from(digit), 16).map(|c| c.to_ascii_uppercase()));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A redactor knowing `secrets`.
    fn with(secrets: &[&str]) -> Redactor {
        let mut redactor = Redactor::new();
        for secret in secrets {
            redactor.add(&Secret::new((*secret).to_owned()), false);
        }
        redactor
    }

    /// A password with characters that get escaped is masked in its escaped forms too.
    #[test]
    fn escaped_forms() {
        let password = "pa\"ss\\w\tord ü";
        let redactor = with(&[password]);
        let debug = format!("{password:?}");
        let json = serde_json::to_string(password).unwrap();
        let percent = percent_encoded(password);
        for text in [debug, json, percent] {
            let masked = redactor.mask(&text);
            assert!(!masked.contains("ord"), "{text} -> {masked}");
        }
    }

    /// The JSON form loses only the quotes around it, even after a quote that ends the secret.
    #[test]
    fn json_form() {
        assert_eq!(json_escaped("ab\""), "ab\\\"");
        assert_eq!(json_escaped("\u{1}\"\\"), "\\u0001\\\"\\\\");
        let password = "end\"";
        let json = serde_json::to_string(password).unwrap();
        assert_eq!(with(&[password]).mask(&json), "\"***\"");
    }

    /// Several secrets with escaped characters in one message are all masked, in every form; the
    /// percent form is what a URL encoder writes.
    #[test]
    fn several_secrets_in_one_message() {
        let (first, second) = ("p%ss \"one\"", "tw\\o\t2");
        let redactor = with(&[first, second]);
        assert_eq!(percent_encoded("a b/~"), "a%20b%2F~");
        let text = format!("{first} {second:?} {} {}", percent_encoded(first), serde_json::to_string(second).unwrap());
        let masked = redactor.mask(&text);
        assert!(!masked.contains("one") && !masked.contains("tw"), "{text} -> {masked}");
    }

    /// Every occurrence is masked, and text without secrets is borrowed.
    #[test]
    fn masks_every_occurrence() {
        let redactor = with(&["s3cret"]);
        assert_eq!(redactor.mask("a s3cret and s3cret"), "a *** and ***");
        assert!(matches!(redactor.mask("nothing here"), Cow::Borrowed(_)));
    }

    /// A secret containing another is masked whole, not left half visible.
    #[test]
    fn longer_secrets_first() {
        let redactor = with(&["abc", "xxabcxx"]);
        assert_eq!(redactor.mask("key xxabcxx and abc"), "key *** and ***");
    }

    /// Empty secrets are ignored, duplicates kept once, and the oldest dropped past the limit.
    #[test]
    fn bounded_and_deduplicated() {
        let mut redactor = with(&["", "one", "one"]);
        assert_eq!(redactor.secrets.len(), 1);
        for i in 0..MAX_SECRETS {
            redactor.add(&Secret::new(format!("secret-{i}")), false);
        }
        assert_eq!(redactor.secrets.len(), MAX_SECRETS);
        assert_eq!(redactor.mask("one"), "one");
        assert_eq!(redactor.mask("secret-0"), "***");
    }

    /// The configured credentials stay however many cookies follow them.
    #[test]
    fn credentials_kept() {
        let mut redactor = Redactor::new();
        redactor.add(&Secret::new("configured".to_owned()), true);
        for i in 0..MAX_SECRETS * 2 {
            redactor.add(&Secret::new(format!("cookie-{i}")), false);
        }
        assert_eq!(redactor.mask("configured"), "***");
        assert_eq!(redactor.mask("cookie-0"), "cookie-0");
    }
}
