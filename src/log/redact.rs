//! Masking known secrets in log messages, as defence in depth.
//!
//! Secrets are kept in [`Secret`]s, which never format as their text, so they shouldn't reach a
//! message in the first place. If one does anyway, through a payload at trace level or a careless
//! `expose`, the logger replaces every occurrence of every registered secret with `***` before the
//! record is written.

use std::borrow::Cow;
use std::collections::VecDeque;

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
        let forms = [
            text.escape_debug().to_string(),
            serde_json::to_string(text).unwrap_or_default().trim_matches('"').to_owned(),
            percent_encoded(text),
        ];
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
        let mut masked = text.to_owned();
        for secret in found {
            masked = masked.replace(secret, MASK);
        }
        Cow::Owned(masked)
    }
}

/// `text` with every byte outside the unreserved set of RFC 3986 written as `%XX`.
fn percent_encoded(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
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
