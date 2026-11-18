//! What bitcoindtop learns from the node at startup: its version, checked against the minimum,
//! the Tor proxy it uses, for the price, and where its chain is.

// Code reading outside input: no unchecked arithmetic.
#![deny(clippy::arithmetic_side_effects)]

use std::fmt;

use serde_json::{Value, json};

use super::types::GetBlockchainInfo;
use super::{Client, RpcError, decode};
use crate::net::addr::{self, HostPort};
use crate::net::connector::Connect;
use crate::sanitize;

/// The oldest Bitcoin Core supported, as `getnetworkinfo.version` writes it: 31.0.0.
pub const MIN_VERSION: u64 = 310_000;

/// Where to find the original program, for nodes older than [`MIN_VERSION`].
const ORIGINAL: &str = "https://github.com/afalk42/btcmonitor";

/// `getnetworkinfo.version`, such as 310200 for 31.2.0.
pub fn version(network_info: &Value) -> Option<u64> {
    network_info.get("version").and_then(Value::as_u64)
}

/// A version number as Bitcoin Core shows it: 310200 is `31.2.0`.
pub fn format_version(version: u64) -> String {
    format!("{}.{}.{}", version / 10_000, version / 100 % 100, version % 100)
}

/// A node older than bitcoindtop supports.
#[derive(Debug, PartialEq, Eq)]
pub struct TooOld {
    /// Its version.
    pub version: u64,
}

impl fmt::Display for TooOld {
    /// The message shown instead of the dashboard.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "This node runs Bitcoin Core {}; bitcoindtop needs {} or later. For older nodes, the original btcmonitor works: {ORIGINAL}",
            format_version(self.version),
            format_version(MIN_VERSION)
        )
    }
}

impl std::error::Error for TooOld {}

/// Checks the node's version: `Ok` with it if supported, [`TooOld`] otherwise. A missing version is
/// treated as too old, version 0.
pub fn check_version(network_info: &Value) -> Result<u64, TooOld> {
    let version = version(network_info).unwrap_or(0);
    if version >= MIN_VERSION { Ok(version) } else { Err(TooOld { version }) }
}

/// The Tor proxy the node uses for onion connections, from `networks[]`: the `onion` network's
/// `proxy`, if it is reachable and set.
pub fn tor_proxy(network_info: &Value) -> Option<HostPort> {
    let networks = network_info.get("networks")?.as_array()?;
    let onion = networks.iter().find(|n| n.get("name").and_then(Value::as_str) == Some("onion"))?;
    if onion.get("reachable").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let proxy = onion.get("proxy").and_then(Value::as_str).filter(|p| !p.is_empty())?;
    addr::parse_host_port(proxy).ok()
}

/// What the startup check found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeStatus {
    /// The node's version, such as 310200.
    pub version: u64,
    /// Its chain, as `getblockchaininfo` names it (`main`, `test`, `testnet4`, `signet`, `regtest`).
    pub chain: String,
    /// The height of its best block.
    pub blocks: u64,
    /// The Tor proxy it uses, if any.
    pub tor_proxy: Option<HostPort>,
}

impl fmt::Display for NodeStatus {
    /// One line, such as `Bitcoin Core 31.2.0 on main, at block 900000`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Bitcoin Core {} on {}, at block {}",
            format_version(self.version),
            sanitize::for_message(&self.chain),
            self.blocks
        )
    }
}

/// Why the startup check failed.
#[derive(Debug)]
pub enum StartupError {
    /// The node couldn't be asked.
    Rpc(RpcError),
    /// The node is too old.
    TooOld(TooOld),
}

impl fmt::Display for StartupError {
    /// The underlying error's message.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rpc(error) => write!(f, "{error}"),
            Self::TooOld(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for StartupError {
    /// The underlying error.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Rpc(error) => Some(error),
            Self::TooOld(error) => Some(error),
        }
    }
}

/// The methods of the startup batch, in order; their answers are read whole within
/// [`crate::limits::STARTUP_BODY_BYTES`].
pub(crate) const STARTUP_METHODS: [&str; 2] = ["getnetworkinfo", "getblockchaininfo"];

/// Asks the node, in one batch, for `getnetworkinfo` and `getblockchaininfo`, checks its version and
/// returns what bitcoindtop needs to start. The version is read before anything else, so an older node,
/// whose answers may have another shape, gets the version message rather than a parsing error.
pub fn check_node<C: Connect>(client: &Client<C>) -> Result<NodeStatus, StartupError> {
    let mut results =
        client.batch(&STARTUP_METHODS.map(|method| (method, json!([])))).map_err(StartupError::Rpc)?.into_iter();
    let network_info =
        results.next().unwrap_or(Err(RpcError::Malformed("no getnetworkinfo"))).map_err(StartupError::Rpc)?;
    let version = check_version(&network_info).map_err(StartupError::TooOld)?;
    let chain_info =
        results.next().unwrap_or(Err(RpcError::Malformed("no getblockchaininfo"))).map_err(StartupError::Rpc)?;
    let chain_info = decode::<GetBlockchainInfo>(chain_info).map_err(StartupError::Rpc)?;
    Ok(NodeStatus {
        version,
        chain: chain_info.chain.chars().take(32).collect(),
        blocks: chain_info.blocks,
        tor_proxy: tor_proxy(&network_info),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 30.2 is too old and gets the message; 31.0 and later pass.
    #[test]
    fn version_gate() {
        let error = check_version(&json!({"version": 300200})).unwrap_err();
        assert_eq!(error.version, 300_200);
        let message = error.to_string();
        assert!(
            message.contains("Bitcoin Core 30.2.0")
                && message.contains("31.0.0 or later")
                && message.contains(ORIGINAL),
            "{message}"
        );
        assert_eq!(check_version(&json!({"version": 310000})), Ok(310_000));
        assert_eq!(check_version(&json!({"version": 330000})), Ok(330_000));
        assert_eq!(check_version(&json!({})), Err(TooOld { version: 0 }));
        assert_eq!(format_version(310_200), "31.2.0");
    }

    /// The onion network's proxy, only when reachable.
    #[test]
    fn proxy_from_networks() {
        let info = |reachable: bool, proxy: &str| {
            json!({"networks": [
                {"name": "ipv4", "reachable": true, "proxy": ""},
                {"name": "onion", "reachable": reachable, "proxy": proxy}
            ]})
        };
        assert_eq!(tor_proxy(&info(true, "127.0.0.1:9050")).unwrap().to_string(), "127.0.0.1:9050");
        assert_eq!(tor_proxy(&info(false, "127.0.0.1:9050")), None);
        assert_eq!(tor_proxy(&info(true, "")), None);
        assert_eq!(tor_proxy(&json!({})), None);
    }
}
