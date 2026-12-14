//! Where the node's RPC interface is and how to authenticate, resolved as the original
//! btcmonitor did: the command line and the environment first, then `bitcoin.conf`, then defaults.
//!
//! - **Network:** `--network`, `BITCOIN_NETWORK`, mainnet.
//! - **Data directory:** `--datadir`, `BITCOIN_DATADIR`, `datadir=` in `bitcoin.conf`, `~/.bitcoin`.
//! - **`bitcoin.conf`:** `--conf`, `BITCOIN_CONF`, `bitcoin.conf` in the data directory given on the
//!   command line or in the environment, else in `~/.bitcoin`.
//! - **Host and port:** `--rpc-host`, `BITCOIN_RPC_HOST`, `127.0.0.1`; `--rpc-port`,
//!   `BITCOIN_RPC_PORT`, `rpcport=`, the network's default.
//! - **Credentials:** a user and password (`--rpc-user` or `BITCOIN_RPC_USER`, with
//!   `BITCOIN_RPC_PASSWORD`; or `rpcuser=` and `rpcpassword=`); the cookie (`rpccookiefile=`,
//!   relative to the network's data directory, or `.cookie` there) when there is none. A user name
//!   is checked the same wherever it comes from: HTTP Basic authentication splits `user:password` at
//!   the first `:`, so a user with one would send part of itself as the password.
//!
//! Unlike the original, there is no `--rpc-password`: a password on the command line can be read by
//! every user of the machine in the process list, so it comes only from the environment or the file.

use std::ffi::OsString;
use std::fmt;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use super::{Network, conf};
use crate::net::addr::{self, Host, HostPort};
use crate::sanitize;
use crate::secret::Secret;

/// What the command line asked for; everything unset by default.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Requested {
    /// `--network`.
    pub network: Option<Network>,
    /// `--datadir`.
    pub datadir: Option<PathBuf>,
    /// `--conf`.
    pub conf: Option<PathBuf>,
    /// `--rpc-host`.
    pub host: Option<Host>,
    /// `--rpc-port`.
    pub port: Option<u16>,
    /// `--rpc-user`.
    pub user: Option<String>,
}

/// The node's RPC interface and how to authenticate, as resolved.
#[derive(Debug)]
pub struct Settings {
    /// The network.
    pub network: Network,
    /// The RPC interface.
    pub endpoint: HostPort,
    /// A user and password, if any: then the only credentials sent.
    pub password: Option<(String, Secret)>,
    /// Where the cookie is, used when there is no password.
    pub cookie: PathBuf,
    /// The `bitcoin.conf` that was read.
    pub conf_path: PathBuf,
    /// The network's data directory: the data directory, or its subdirectory for a test network.
    pub network_dir: PathBuf,
    /// Where the node writes its log, if this is the node's host: `debug.log` in the network's data
    /// directory, or `debuglogfile` of `bitcoin.conf`; `None` with `debuglogfile=0` or
    /// `nodebuglogfile`.
    pub debug_log: Option<PathBuf>,
    /// Problems worth logging that didn't stop the resolution, such as an unreadable `bitcoin.conf`.
    pub warnings: Vec<String>,
}

/// Why the settings couldn't be resolved.
#[derive(Debug, PartialEq, Eq)]
pub enum SettingsError {
    /// An environment variable has a value that can't be used.
    InvalidEnv {
        /// The variable.
        name: &'static str,
        /// Its value.
        value: String,
        /// What it should be.
        expected: &'static str,
    },
    /// An option of `bitcoin.conf` has a value that can't be used.
    InvalidConf {
        /// The option.
        option: &'static str,
        /// What it should be.
        expected: &'static str,
    },
    /// A user was given without the password, or the password without a user. The cookie isn't
    /// used in their place: it has every right on the node, more than the user may have.
    Unpaired {
        /// Whether the user is the one given, rather than the password.
        user: bool,
    },
    /// No data directory was given and `HOME` isn't set.
    NoHome,
}

/// What a user name must be, as the errors say it.
pub const RPC_USER_EXPECTED: &str = "a user name without ':' or control characters";

/// Whether `user` can go in HTTP Basic authentication as it is: not empty, without the `:` that
/// ends the user, and without control characters.
pub fn is_valid_rpc_user(user: &str) -> bool {
    !user.is_empty() && !user.contains(':') && !user.chars().any(char::is_control)
}

impl fmt::Display for SettingsError {
    /// One line naming the problem.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidEnv { name, value, expected } => {
                write!(f, "{name} is '{}': expected {expected}", sanitize::for_message(value))
            }
            Self::InvalidConf { option, expected } => {
                write!(f, "{option} in bitcoin.conf can't be used: expected {expected}")
            }
            Self::Unpaired { user: true } => {
                f.write_str("an RPC user is set but BITCOIN_RPC_PASSWORD isn't: set both, or neither to use the cookie")
            }
            Self::Unpaired { user: false } => f.write_str(
                "BITCOIN_RPC_PASSWORD is set but no RPC user is: set --rpc-user or BITCOIN_RPC_USER too, or neither \
                 to use the cookie",
            ),
            Self::NoHome => f.write_str("HOME isn't set, so the node's data directory can't be found; use --datadir"),
        }
    }
}

impl std::error::Error for SettingsError {}

/// Resolves the settings from what the command line `requested`, the environment read through `env`,
/// and the `bitcoin.conf` found.
pub fn resolve(requested: &Requested, env: impl Fn(&str) -> Option<OsString>) -> Result<Settings, SettingsError> {
    let text = |name: &'static str| env(name).filter(|v| !v.is_empty()).map(|v| v.to_string_lossy().into_owned());
    let home = env("HOME").map(PathBuf::from).filter(|home| home.is_absolute());
    let expand = |path: PathBuf| expand_home(path, home.as_deref());

    let network = match (requested.network, text("BITCOIN_NETWORK")) {
        (Some(network), _) => network,
        (None, Some(value)) => Network::parse(&value).ok_or(SettingsError::InvalidEnv {
            name: "BITCOIN_NETWORK",
            value,
            expected: "mainnet, testnet, testnet4, signet or regtest",
        })?,
        (None, None) => Network::Main,
    };
    let given_datadir = requested
        .datadir
        .clone()
        .or_else(|| env("BITCOIN_DATADIR").filter(|v| !v.is_empty()).map(PathBuf::from))
        .map(expand);
    let default_datadir = home.as_ref().map(|home| home.join(".bitcoin"));
    let conf_path =
        match requested.conf.clone().or_else(|| env("BITCOIN_CONF").filter(|v| !v.is_empty()).map(PathBuf::from)) {
            Some(path) => expand(path),
            None => given_datadir
                .clone()
                .or_else(|| default_datadir.clone())
                .ok_or(SettingsError::NoHome)?
                .join("bitcoin.conf"),
        };

    let mut warnings = Vec::new();
    let conf = conf::read(&conf_path, network).unwrap_or_else(|error| {
        warnings.push(format!(
            "ignoring {}: {}",
            sanitize::for_message(&conf_path.to_string_lossy()),
            crate::log::chain(&error)
        ));
        conf::Conf::default()
    });

    let datadir = given_datadir
        .or_else(|| conf.get("datadir").map(|dir| expand(PathBuf::from(dir))))
        .or(default_datadir)
        .ok_or(SettingsError::NoHome)?;
    let network_dir = match network.subdir() {
        Some(subdir) => datadir.join(subdir),
        None => datadir,
    };

    let host = match (&requested.host, text("BITCOIN_RPC_HOST")) {
        (Some(host), _) => host.clone(),
        (None, Some(value)) => parse_rpc_host(&value).ok_or(SettingsError::InvalidEnv {
            name: "BITCOIN_RPC_HOST",
            value,
            expected: "an IP address or a host name",
        })?,
        (None, None) => Host::Ip(IpAddr::from([127, 0, 0, 1])),
    };
    let port = match (requested.port, text("BITCOIN_RPC_PORT")) {
        (Some(port), _) => port,
        (None, Some(value)) => parse_port(&value).ok_or(SettingsError::InvalidEnv {
            name: "BITCOIN_RPC_PORT",
            value,
            expected: "a port number from 1 to 65535",
        })?,
        (None, None) => match conf.get("rpcport").map(|value| (value, parse_port(value))) {
            Some((_, Some(port))) => port,
            Some((value, None)) => {
                warnings.push(format!(
                    "ignoring rpcport={} in bitcoin.conf: not a port number",
                    sanitize::for_message(value)
                ));
                network.default_rpc_port()
            }
            None => network.default_rpc_port(),
        },
    };

    let user = match requested.user.clone() {
        Some(user) => Some(user),
        None => match text("BITCOIN_RPC_USER") {
            Some(user) if !is_valid_rpc_user(&user) => {
                return Err(SettingsError::InvalidEnv {
                    name: "BITCOIN_RPC_USER",
                    value: user,
                    expected: RPC_USER_EXPECTED,
                });
            }
            user => user,
        },
    };
    // Taken whole into a Secret when it is UTF-8, as it nearly always is; otherwise its bytes are
    // wiped once converted.
    let password = env("BITCOIN_RPC_PASSWORD").filter(|v| !v.is_empty()).map(|value| {
        match String::from_utf8(value.into_encoded_bytes()) {
            Ok(text) => Secret::new(text),
            Err(error) => {
                let bytes = zeroize::Zeroizing::new(error.into_bytes());
                Secret::new(String::from_utf8_lossy(&bytes).into_owned())
            }
        }
    });
    let password = match (user, password) {
        (Some(user), Some(password)) => Some((user, password)),
        (Some(_), None) => return Err(SettingsError::Unpaired { user: true }),
        (None, Some(_)) => return Err(SettingsError::Unpaired { user: false }),
        // An empty rpcpassword= is no password, as for Core's own tools, which then use the cookie.
        (None, None) => match (conf.get("rpcuser"), conf.get("rpcpassword").filter(|value| !value.is_empty())) {
            (Some(user), Some(_)) if !is_valid_rpc_user(user) => {
                return Err(SettingsError::InvalidConf { option: "rpcuser", expected: RPC_USER_EXPECTED });
            }
            (Some(user), Some(password)) => Some((user.to_owned(), Secret::new(password.to_owned()))),
            _ => None,
        },
    };
    let cookie = match conf.get("rpccookiefile") {
        Some(file) => network_dir.join(expand(PathBuf::from(file))),
        None => network_dir.join(".cookie"),
    };
    // As Core places it: relative to the network's data directory, or absolute.
    let off = conf.get("nodebuglogfile").is_some_and(|value| value != "0");
    let debug_log = match conf.get("debuglogfile") {
        _ if off => None,
        Some("0") => None,
        Some(file) => Some(network_dir.join(expand(PathBuf::from(file)))),
        None => Some(network_dir.join("debug.log")),
    };
    Ok(Settings {
        network,
        endpoint: HostPort { host, port },
        password,
        cookie,
        conf_path,
        network_dir,
        debug_log,
        warnings,
    })
}

/// Reads `--rpc-host`: an IPv4 address, an IPv6 address with or without brackets, or a host name.
pub fn parse_rpc_host(text: &str) -> Option<Host> {
    let bare = text.strip_prefix('[').and_then(|t| t.strip_suffix(']')).unwrap_or(text);
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Some(Host::Ip(ip));
    }
    addr::parse_host(text).ok()
}

/// Reads a port number from 1 to 65535.
pub fn parse_port(text: &str) -> Option<u16> {
    text.parse().ok().filter(|&port| port != 0)
}

/// `path` with a leading `~/` replaced by `home`, as a shell would.
fn expand_home(path: PathBuf, home: Option<&Path>) -> PathBuf {
    match (path.strip_prefix("~"), home) {
        (Ok(rest), Some(home)) => home.join(rest),
        _ => path,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::test_util::TempDir;

    /// Writes `text` to `name` in `dir` and returns its path.
    #[expect(clippy::disallowed_methods, reason = "the test writes a bitcoin.conf to read")]
    fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, text).unwrap();
        path
    }

    /// Resolves `requested` with HOME at `home` and the variables in `vars`.
    fn resolve_in(home: &Path, requested: &Requested, vars: &[(&str, &str)]) -> Settings {
        let mut env: HashMap<String, OsString> =
            vars.iter().map(|(k, v)| ((*k).to_owned(), OsString::from(v))).collect();
        env.insert("HOME".to_owned(), home.as_os_str().to_owned());
        resolve(requested, |name| env.get(name).cloned()).unwrap()
    }

    /// The network's data directory and the node's log, as Core places them: `debug.log` in the
    /// network's directory, `debuglogfile` relative to it or absolute or under `~`, from a network's
    /// section too, none with `debuglogfile=0` or `nodebuglogfile`.
    #[test]
    fn network_dir_and_log() {
        let cases: [(&str, &str, &str, Option<&str>); 9] = [
            ("main", "", "", Some("debug.log")),
            ("testnet4", "", "testnet4", Some("testnet4/debug.log")),
            ("signet", "", "signet", Some("signet/debug.log")),
            ("regtest", "", "regtest", Some("regtest/debug.log")),
            ("main", "debuglogfile=node.log\n", "", Some("node.log")),
            ("main", "debuglogfile=/var/log/bitcoind/debug.log\n", "", Some("/var/log/bitcoind/debug.log")),
            ("main", "debuglogfile=0\n", "", None),
            ("main", "nodebuglogfile=1\n", "", None),
            ("signet", "[signet]\ndebuglogfile=s.log\n", "signet", Some("signet/s.log")),
        ];
        for (network, conf, dir, log) in cases {
            let home = TempDir::new("rpc-log");
            write(home.path(), ".bitcoin/bitcoin.conf", conf);
            let settings = resolve_in(home.path(), &Requested::default(), &[("BITCOIN_NETWORK", network)]);
            let datadir = home.path().join(".bitcoin");
            assert_eq!(settings.network_dir, datadir.join(dir), "{network} {conf}");
            assert_eq!(settings.debug_log, log.map(|log| datadir.join(log)), "{network} {conf}");
        }
        let home = TempDir::new("rpc-log-home");
        write(home.path(), ".bitcoin/bitcoin.conf", "debuglogfile=~/logs/node.log\n");
        let settings = resolve_in(home.path(), &Requested::default(), &[]);
        assert_eq!(settings.debug_log, Some(home.path().join("logs/node.log")));
    }

    /// The defaults: mainnet on loopback at 8332, the cookie in `~/.bitcoin`, as the original's
    /// `test_defaults`.
    #[test]
    fn defaults() {
        let home = TempDir::new("rpc-defaults");
        let settings = resolve_in(home.path(), &Requested::default(), &[]);
        assert_eq!(settings.network, Network::Main);
        assert_eq!(settings.endpoint.to_string(), "127.0.0.1:8332");
        assert!(settings.password.is_none());
        assert_eq!(settings.cookie, home.path().join(".bitcoin/.cookie"));
        assert!(settings.warnings.is_empty());
    }

    /// The port follows the network, from the option or the environment; an explicit port wins
    /// (`test_rpc_port_follows_network`, `test_network_from_environment_sets_port`,
    /// `test_explicit_port_wins`).
    #[test]
    fn port_follows_network() {
        let home = TempDir::new("rpc-ports");
        for network in Network::ALL {
            let requested = Requested { network: Some(network), ..Requested::default() };
            assert_eq!(resolve_in(home.path(), &requested, &[]).endpoint.port, network.default_rpc_port());
        }
        assert_eq!(
            resolve_in(home.path(), &Requested::default(), &[("BITCOIN_NETWORK", "signet")]).endpoint.port,
            38332
        );
        let requested = Requested { network: Some(Network::Signet), port: Some(7000), ..Requested::default() };
        assert_eq!(resolve_in(home.path(), &requested, &[]).endpoint.port, 7000);
    }

    /// Testnet4 has its own data directory, and a custom data directory carries the cookie
    /// (`test_testnet4_uses_its_own_datadir`, `test_cookie_found_under_custom_datadir`,
    /// `test_datadir_option_reaches_rpc_auth`, `test_datadir_from_environment`).
    #[test]
    fn datadirs() {
        let home = TempDir::new("rpc-datadirs");
        let requested = Requested { network: Some(Network::Testnet4), ..Requested::default() };
        assert_eq!(resolve_in(home.path(), &requested, &[]).cookie, home.path().join(".bitcoin/testnet4/.cookie"));
        let custom = home.path().join("node");
        let requested = Requested { datadir: Some(custom.clone()), ..Requested::default() };
        assert_eq!(resolve_in(home.path(), &requested, &[]).cookie, custom.join(".cookie"));
        let from_env = resolve_in(home.path(), &Requested::default(), &[("BITCOIN_DATADIR", "~/elsewhere")]);
        assert_eq!(from_env.cookie, home.path().join("elsewhere/.cookie"));
    }

    /// Credentials and port come from the default `bitcoin.conf`; the command line and environment win
    /// (`test_credentials_and_port_come_from_default_conf`, `test_command_line_wins_over_conf`).
    #[test]
    fn credentials_from_conf() {
        let home = TempDir::new("rpc-conf");
        write(home.path(), ".bitcoin/bitcoin.conf", "rpcuser=alice\nrpcpassword=secret\nrpcport=8999\n");
        let settings = resolve_in(home.path(), &Requested::default(), &[]);
        let (user, password) = settings.password.unwrap();
        assert_eq!((user.as_str(), password.expose(), settings.endpoint.port), ("alice", "secret", 8999));

        let requested = Requested { user: Some("carol".into()), port: Some(7000), ..Requested::default() };
        let settings = resolve_in(home.path(), &requested, &[("BITCOIN_RPC_PASSWORD", "pw")]);
        let (user, password) = settings.password.unwrap();
        assert_eq!((user.as_str(), password.expose(), settings.endpoint.port), ("carol", "pw", 7000));
    }

    /// A user without the password, or the password without a user, is an error rather than the
    /// cookie in their place; an empty `rpcpassword=` in `bitcoin.conf` is no password.
    #[test]
    fn credentials_in_pairs() {
        let home = TempDir::new("rpc-pairs");
        let resolve_with = |requested: &Requested, conf: &str, vars: &[(&'static str, &str)]| {
            write(home.path(), ".bitcoin/bitcoin.conf", conf);
            let mut env: HashMap<&str, OsString> = vars.iter().map(|(k, v)| (*k, OsString::from(v))).collect();
            env.insert("HOME", home.path().as_os_str().to_owned());
            resolve(requested, |name| env.get(name).cloned())
        };
        let flag = Requested { user: Some("carol".into()), ..Requested::default() };
        let none = Requested::default();
        for (requested, vars) in [(&flag, &[][..]), (&none, &[("BITCOIN_RPC_USER", "carol")][..])] {
            let error = resolve_with(requested, "rpcuser=alice\nrpcpassword=secret\n", vars).unwrap_err();
            assert_eq!(error, SettingsError::Unpaired { user: true });
            assert!(error.to_string().contains("BITCOIN_RPC_PASSWORD isn't"), "{error}");
            // An empty password is no password.
            let empty = [vars, &[("BITCOIN_RPC_PASSWORD", "")]].concat();
            assert_eq!(resolve_with(requested, "", &empty).unwrap_err(), SettingsError::Unpaired { user: true });
        }
        let error = resolve_with(&none, "rpcuser=alice\n", &[("BITCOIN_RPC_PASSWORD", "pw")]).unwrap_err();
        assert_eq!(error, SettingsError::Unpaired { user: false });
        assert!(error.to_string().contains("--rpc-user"), "{error}");
        let settings = resolve_with(&none, "rpcuser=alice\nrpcpassword=\n", &[]).unwrap();
        assert!(settings.password.is_none() && settings.warnings.is_empty());
    }

    /// An explicit `bitcoin.conf`, and the data directory and cookie file named in one
    /// (`test_explicit_conf_path`, `test_datadir_and_cookie_file_from_conf`).
    #[test]
    fn conf_paths() {
        let home = TempDir::new("rpc-confpath");
        let other = write(home.path(), "other.conf", "[signet]\nrpcport=39999\n");
        let requested = Requested { network: Some(Network::Signet), conf: Some(other), ..Requested::default() };
        assert_eq!(resolve_in(home.path(), &requested, &[]).endpoint.port, 39999);

        let node = home.path().join("node");
        write(home.path(), ".bitcoin/bitcoin.conf", &format!("datadir={}\nrpccookiefile=my.cookie\n", node.display()));
        let requested = Requested { network: Some(Network::Regtest), ..Requested::default() };
        assert_eq!(resolve_in(home.path(), &requested, &[]).cookie, node.join("regtest/my.cookie"));
    }

    /// An unreadable `bitcoin.conf` and a bad `rpcport=` are warnings; bad variables are errors.
    #[test]
    fn warnings_and_errors() {
        let home = TempDir::new("rpc-warn");
        write(home.path(), ".bitcoin/bitcoin.conf", &format!("rpcport=abc\nrpcuser={}\n", "x".repeat(5000)));
        let settings = resolve_in(home.path(), &Requested::default(), &[]);
        assert_eq!(settings.warnings.len(), 1, "{:?}", settings.warnings);
        assert!(settings.password.is_none());

        let env: HashMap<&str, OsString> =
            HashMap::from([("HOME", home.path().as_os_str().to_owned()), ("BITCOIN_RPC_PORT", "0".into())]);
        let error = resolve(&Requested::default(), |name| env.get(name).cloned()).unwrap_err();
        assert!(matches!(error, SettingsError::InvalidEnv { name: "BITCOIN_RPC_PORT", .. }));
        assert_eq!(resolve(&Requested::default(), |_| None).unwrap_err(), SettingsError::NoHome);
    }

    /// A user name with a `:`, a control character or nothing is refused from the environment and
    /// from `bitcoin.conf`, as on the command line.
    #[test]
    fn rpc_users_checked() {
        for bad in ["", "a:b", "user\n", "\u{1b}[2J"] {
            assert!(!is_valid_rpc_user(bad), "{bad:?}");
        }
        assert!(is_valid_rpc_user("alice") && is_valid_rpc_user("Ünïcode user"));
        let home = TempDir::new("rpc-users");
        let resolve_with = |conf: &str, vars: &[(&'static str, &str)]| {
            write(home.path(), ".bitcoin/bitcoin.conf", conf);
            let mut env: HashMap<&str, OsString> = vars.iter().map(|(k, v)| (*k, OsString::from(v))).collect();
            env.insert("HOME", home.path().as_os_str().to_owned());
            resolve(&Requested::default(), |name| env.get(name).cloned())
        };
        // A line of bitcoin.conf can't hold a line break, but it can hold other control characters.
        for bad in ["a:b", "us\u{7}er"] {
            let error = resolve_with("", &[("BITCOIN_RPC_USER", bad), ("BITCOIN_RPC_PASSWORD", "pw")]).unwrap_err();
            assert!(matches!(error, SettingsError::InvalidEnv { name: "BITCOIN_RPC_USER", .. }), "{error}");
            let error = resolve_with(&format!("rpcuser={bad}\nrpcpassword=pw\n"), &[]).unwrap_err();
            assert_eq!(error, SettingsError::InvalidConf { option: "rpcuser", expected: RPC_USER_EXPECTED });
        }
        let error = resolve_with("", &[("BITCOIN_RPC_USER", "user\n"), ("BITCOIN_RPC_PASSWORD", "pw")]).unwrap_err();
        assert!(matches!(error, SettingsError::InvalidEnv { name: "BITCOIN_RPC_USER", .. }), "{error}");
        // An empty rpcuser= in bitcoin.conf is refused too, but only when it would be used.
        let error = resolve_with("rpcuser=\nrpcpassword=pw\n", &[]).unwrap_err();
        assert!(error.to_string().contains("rpcuser in bitcoin.conf"), "{error}");
        assert!(resolve_with("rpcuser=\n", &[]).unwrap().password.is_none());
    }

    /// RPC hosts in their forms.
    #[test]
    fn rpc_hosts() {
        assert_eq!(parse_rpc_host("::1"), Some(Host::Ip("::1".parse().unwrap())));
        assert_eq!(parse_rpc_host("[::1]"), Some(Host::Ip("::1".parse().unwrap())));
        assert_eq!(parse_rpc_host("10.0.0.2"), Some(Host::Ip("10.0.0.2".parse().unwrap())));
        assert_eq!(parse_rpc_host("node.lan"), Some(Host::Name("node.lan".into())));
        assert_eq!(parse_rpc_host("a b"), None);
    }
}
