//! Finding and reading the node's configuration: the network, the data directory,
//! `bitcoin.conf` and the authentication cookie, following Bitcoin Core's own rules as the
//! original btcmonitor did.

pub mod conf;
pub mod cookie;
pub mod settings;

use std::fmt;

/// A Bitcoin network, as `--network` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Network {
    /// The main network.
    Main,
    /// Testnet 3.
    Testnet3,
    /// Testnet 4.
    Testnet4,
    /// Signet.
    Signet,
    /// Regression test mode.
    Regtest,
}

impl Network {
    /// Every network.
    pub const ALL: [Self; 5] = [Self::Main, Self::Testnet3, Self::Testnet4, Self::Signet, Self::Regtest];

    /// The network called `name`: `mainnet` (or `main`), `testnet` (or `testnet3`, `test`), `testnet4`,
    /// `signet` or `regtest`.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "mainnet" | "main" => Some(Self::Main),
            "testnet" | "testnet3" | "test" => Some(Self::Testnet3),
            "testnet4" => Some(Self::Testnet4),
            "signet" => Some(Self::Signet),
            "regtest" => Some(Self::Regtest),
            _ => None,
        }
    }

    /// The name used on the command line.
    pub fn name(self) -> &'static str {
        match self {
            Self::Main => "mainnet",
            Self::Testnet3 => "testnet",
            Self::Testnet4 => "testnet4",
            Self::Signet => "signet",
            Self::Regtest => "regtest",
        }
    }

    /// The subdirectory of the data directory Bitcoin Core uses for this network; none for mainnet.
    pub fn subdir(self) -> Option<&'static str> {
        match self {
            Self::Main => None,
            Self::Testnet3 => Some("testnet3"),
            Self::Testnet4 => Some("testnet4"),
            Self::Signet => Some("signet"),
            Self::Regtest => Some("regtest"),
        }
    }

    /// The `bitcoin.conf` section for this network.
    pub fn section(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Testnet3 => "test",
            Self::Testnet4 => "testnet4",
            Self::Signet => "signet",
            Self::Regtest => "regtest",
        }
    }

    /// Bitcoin Core's default RPC port for this network.
    pub fn default_rpc_port(self) -> u16 {
        match self {
            Self::Main => 8332,
            Self::Testnet3 => 18332,
            Self::Testnet4 => 48332,
            Self::Signet => 38332,
            Self::Regtest => 18443,
        }
    }
}

impl fmt::Display for Network {
    /// The command-line name.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every network has its name, subdirectory, section and port, as in the original's tests
    /// (`test_paths.py`: network subdirectories, every network has a port and a subdirectory).
    #[test]
    fn networks() {
        assert_eq!(Network::parse("testnet3"), Some(Network::Testnet3));
        assert_eq!(Network::parse("mainnet"), Some(Network::Main));
        assert_eq!(Network::parse("bitcoin"), None);
        let table: Vec<_> =
            Network::ALL.iter().map(|n| (n.name(), n.subdir(), n.section(), n.default_rpc_port())).collect();
        assert_eq!(
            table,
            [
                ("mainnet", None, "main", 8332),
                ("testnet", Some("testnet3"), "test", 18332),
                ("testnet4", Some("testnet4"), "testnet4", 48332),
                ("signet", Some("signet"), "signet", 38332),
                ("regtest", Some("regtest"), "regtest", 18443),
            ]
        );
        for network in Network::ALL {
            assert_eq!(Network::parse(network.name()), Some(network));
        }
    }
}
