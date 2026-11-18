//! The [`Secret`] type: a password or cookie that can't be printed and is wiped when dropped.
//!
//! RPC passwords and cookie contents are held only in a `Secret`. Its `Debug` and `Display` show `***`,
//! so a secret can't reach the screen, an error message or the log by being formatted, even by
//! accident inside a larger structure. The text is reached only through [`Secret::expose`], at the one
//! place that needs it (building the `Authorization` header just before a request is sent), and its
//! memory is overwritten with zeros when the value is dropped. Every secret is also handed to the
//! logger, which masks it if it ever turns up in a message anyway ([`crate::log`]).

use std::fmt;

use zeroize::Zeroizing;

/// What `Debug` and `Display` show instead of a secret, and what the logger writes in its place.
pub const MASK: &str = "***";

/// A secret string: never printed, wiped from memory when dropped.
///
/// Cloning makes a second wiped copy; it exists so the logger can keep the values it masks.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    /// Wraps `text`. The caller's `String` moves in, so no unwiped copy is left behind.
    pub fn new(text: String) -> Self {
        Self(Zeroizing::new(text))
    }

    /// The secret text, for the one place that has to send it. Never format or log the result.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Whether the secret is empty, such as a password left blank in a configuration file.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<String> for Secret {
    /// Same as [`Secret::new`].
    fn from(text: String) -> Self {
        Self::new(text)
    }
}

impl fmt::Debug for Secret {
    /// Always `***`, whatever the secret is.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(MASK)
    }
}

impl fmt::Display for Secret {
    /// Always `***`, whatever the secret is.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(MASK)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Formatting never shows the secret, alone or inside another value's `Debug` output.
    #[test]
    fn formatting_masks_the_secret() {
        let secret = Secret::new("hunter2-correct-horse".to_owned());
        assert_eq!(format!("{secret}"), "***");
        assert_eq!(format!("{secret:?}"), "***");

        /// A structure holding a secret, as an error or a configuration would.
        #[derive(Debug)]
        #[expect(dead_code, reason = "only formatted, never read")]
        struct Credentials {
            /// The user name, which isn't secret.
            user: String,
            /// The password.
            password: Secret,
        }
        let credentials = Credentials { user: "satoshi".to_owned(), password: secret.clone() };
        let shown = format!("{credentials:?} {credentials:#?}");
        assert!(shown.contains("satoshi"));
        assert!(!shown.contains("hunter2"), "{shown}");
    }

    /// The text is still there for the code that has to send it.
    #[test]
    fn expose_returns_the_text() {
        let secret = Secret::from("hunter2".to_owned());
        assert_eq!(secret.expose(), "hunter2");
        assert!(!secret.is_empty());
        assert!(Secret::new(String::new()).is_empty());
    }
}
