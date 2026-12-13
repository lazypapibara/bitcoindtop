//! Reading `bitcoin.conf` for one network, as Bitcoin Core does.
//!
//! `[section]` blocks and `section.option=` prefixes apply to one network; options at the top level
//! apply to every network, except network-only ones such as `rpcport`, which at the top level apply to
//! mainnet only; a network's own value wins over a top-level one; for a single-value option the first
//! value counts. `#` starts a comment anywhere on a line. Lines bitcoindtop doesn't understand are
//! skipped, since the file belongs to the node and Bitcoin Core may accept more than bitcoindtop reads.
//! The file and each line have a size limit.

// Code reading outside input: no unchecked arithmetic.
#![deny(clippy::arithmetic_side_effects)]

use std::collections::HashMap;
use std::fmt;
use std::path::Path;

use super::Network;
use zeroize::Zeroizing;

use crate::io::{self, FileError, ReadError};
use crate::limits;

/// Options that Bitcoin Core applies at the top level of `bitcoin.conf` to mainnet only.
const NETWORK_ONLY: &[&str] = &["rpcport"];

/// The options bitcoindtop reads; every other line of `bitcoin.conf` is skipped, so a large file
/// can't fill memory with options nobody uses.
const KNOWN: [&str; 7] =
    ["datadir", "debuglogfile", "nodebuglogfile", "rpccookiefile", "rpcpassword", "rpcport", "rpcuser"];

/// The settings of `bitcoin.conf` that apply to one network.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Conf {
    /// Each known option's value, wiped when dropped: `rpcpassword` is among them.
    values: HashMap<String, Zeroizing<String>>,
}

impl fmt::Debug for Conf {
    /// The options set, without their values: `rpcpassword` is among them.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut keys: Vec<&String> = self.values.keys().collect();
        keys.sort();
        f.debug_struct("Conf").field("options", &keys).finish_non_exhaustive()
    }
}

impl Conf {
    /// The value of `option`, if set.
    pub fn get(&self, option: &str) -> Option<&str> {
        self.values.get(option).map(|value| value.as_str())
    }
}

/// Why `bitcoin.conf` couldn't be read.
#[derive(Debug)]
pub enum ConfError {
    /// The file couldn't be read, or is over its size limit.
    File(FileError),
    /// A line is longer than [`limits::BITCOIN_CONF_LINE_BYTES`].
    LineTooLong {
        /// The line's number, from 1.
        line: usize,
    },
}

impl fmt::Display for ConfError {
    /// One line naming the problem.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(error) => write!(f, "{error}"),
            Self::LineTooLong { line } => {
                write!(f, "line {line} is longer than {} bytes", limits::BITCOIN_CONF_LINE_BYTES)
            }
        }
    }
}

impl std::error::Error for ConfError {
    /// The file error, if that was the cause.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::File(error) => Some(error),
            Self::LineTooLong { .. } => None,
        }
    }
}

/// Reads `path` for `network`. A missing file is no settings, as for Bitcoin Core.
pub fn read(path: &Path, network: Network) -> Result<Conf, ConfError> {
    match io::read_file_to_secret_string(path, limits::BITCOIN_CONF_BYTES) {
        Ok(text) => parse(&text, network),
        Err(FileError { error: ReadError::Io(error), .. }) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(Conf::default())
        }
        Err(error) => Err(ConfError::File(error)),
    }
}

/// Reads the text of a `bitcoin.conf` for `network`.
pub fn parse(text: &str, network: Network) -> Result<Conf, ConfError> {
    let wanted = network.section();
    let mut top: HashMap<String, Zeroizing<String>> = HashMap::new();
    let mut scoped: HashMap<String, Zeroizing<String>> = HashMap::new();
    let mut section = String::new();
    for (number, line) in text.lines().enumerate() {
        if line.len() > limits::BITCOIN_CONF_LINE_BYTES {
            return Err(ConfError::LineTooLong { line: number.saturating_add(1) });
        }
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            name.trim().clone_into(&mut section);
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let (key, value) = (key.trim(), value.trim());
        let (key_section, key) = match key.split_once('.') {
            Some((prefix, key)) => (prefix, key),
            None => (section.as_str(), key),
        };
        if !KNOWN.contains(&key) {
            continue;
        }
        let target = if key_section.is_empty() {
            &mut top
        } else if key_section == wanted {
            &mut scoped
        } else {
            continue;
        };
        target.entry(key.to_owned()).or_insert_with(|| Zeroizing::new(value.to_owned()));
    }
    let mut values: HashMap<String, Zeroizing<String>> =
        top.into_iter().filter(|(key, _)| network == Network::Main || !NETWORK_ONLY.contains(&key.as_str())).collect();
    values.extend(scoped);
    Ok(Conf { values })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::TempDir;

    /// Only the options bitcoindtop reads are kept, and Debug never shows a value.
    #[test]
    fn only_known_options_and_no_values_in_debug() {
        let conf = parse("rpcpassword=hunter2\nrpcport=8332\nmaxmempool=300\ndbcache=4000\n", Network::Main).unwrap();
        assert_eq!(conf.get("maxmempool"), None);
        assert_eq!(conf.get("rpcport"), Some("8332"));
        let debug = format!("{conf:?}");
        assert!(debug.contains("rpcpassword") && !debug.contains("hunter2"), "{debug}");
    }

    /// Sections, prefixes, comments and first values, as in the original's
    /// `test_reads_sections_prefixes_and_comments`.
    #[test]
    fn sections_prefixes_and_comments() {
        let text = "# comment\n\
                    rpcuser=alice   # trailing comment\n\
                    rpcpassword=pw1\n\
                    rpcport=1111\n\
                    rpcpassword=ignored-second-value\n\
                    signet.rpcport=3333\n\
                    [regtest]\n\
                    rpcport=2222\n\
                    rpcuser=bob\n";
        let main = parse(text, Network::Main).unwrap();
        assert_eq!(
            (main.get("rpcuser"), main.get("rpcpassword"), main.get("rpcport")),
            (Some("alice"), Some("pw1"), Some("1111"))
        );
        // A top-level rpcport is mainnet-only; a section's values win over top-level ones.
        let regtest = parse(text, Network::Regtest).unwrap();
        assert_eq!(
            (regtest.get("rpcuser"), regtest.get("rpcpassword"), regtest.get("rpcport")),
            (Some("bob"), Some("pw1"), Some("2222"))
        );
        assert_eq!(parse(text, Network::Signet).unwrap().get("rpcport"), Some("3333"));
        assert_eq!(parse(text, Network::Testnet4).unwrap().get("rpcport"), None);
    }

    /// Spaces around names and values, lines without `=` and other sections are tolerated.
    #[test]
    fn tolerant_of_what_core_accepts() {
        let conf = parse("  [ test ]  \nrpcport = 18000\nnoequals\n[main]\nrpcport=1\n", Network::Testnet3).unwrap();
        assert_eq!(conf.get("rpcport"), Some("18000"));
    }

    /// A missing file is no settings, as in the original's `test_missing_file_has_no_settings`.
    #[test]
    fn missing_file() {
        let dir = TempDir::new("conf-missing");
        assert_eq!(read(&dir.path().join("absent.conf"), Network::Main).unwrap(), Conf::default());
    }

    /// Lines and files over their limits are refused.
    #[test]
    fn limits() {
        let long = format!("rpcuser={}\n", "a".repeat(limits::BITCOIN_CONF_LINE_BYTES));
        assert!(matches!(parse(&long, Network::Main), Err(ConfError::LineTooLong { line: 1 })));
    }
}
