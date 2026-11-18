//! The command line.
//!
//! Options are read with `lexopt`, a small parser with no dependencies; the help text is written by
//! hand so it reads well.

use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use crate::log::{self, Level};
use crate::net::addr;
use crate::node::{self, Network};
use crate::price::{self, Currency};
use crate::sanitize;
use crate::ui::app::Screen;
use crate::ui::term::{self, Depth};
use crate::ui::widgets::Symbols;

/// The program's version, from `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The git commit the program was built from, when the build sets `BITCOINDTOP_GIT_COMMIT` (the
/// release workflow does); `unknown` otherwise. Recorded at startup in the log.
pub const COMMIT: &str = match option_env!("BITCOINDTOP_GIT_COMMIT") {
    Some(commit) => commit,
    None => "unknown",
};

/// What the command line asks bitcoindtop to do.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    /// Start the dashboard with these options (boxed: they are much larger than the other variants).
    Run(Box<Options>),
    /// Print the help text and exit.
    Help,
    /// Print the version and exit.
    Version,
    /// List the themes and exit.
    ListThemes,
    /// Print the credits and exit.
    Credits,
}

/// The options of a run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// The logging options.
    pub log: log::Requested,
    /// The price options.
    pub price: price::Options,
    /// Where the node is and how to authenticate.
    pub rpc: node::settings::Requested,
    /// `--demo`: the simulated node instead of a real one.
    pub demo: bool,
    /// The terminal options: colour depth and palette query.
    pub term: term::Options,
    /// `--theme`: a bundled theme's name, a file's name in the theme folder, or a path;
    /// `None` for the default, "terminal".
    pub theme: Option<OsString>,
    /// `--graph-symbol`: the characters graphs are drawn with.
    pub graph_symbol: Symbols,
    /// `--interval`: how often the node is read; `None` for the default, 2 s.
    pub interval: Option<Duration>,
    /// `--allow-remote-rpc`: talk to a node outside this machine and the local network, with the
    /// credentials in clear; refused otherwise.
    pub allow_remote_rpc: bool,
    /// `--hide-addresses`: never show peer addresses, for screenshots.
    pub hide_addresses: bool,
    /// `--screen`: the screen shown first; `None` for the overview.
    pub screen: Option<Screen>,
    /// `--no-config`: the configuration file isn't read.
    pub no_config: bool,
}

/// A command line bitcoindtop can't accept.
#[derive(Debug, PartialEq, Eq)]
pub enum CliError {
    /// An option bitcoindtop doesn't know, such as `--frobnicate`.
    UnknownOption(String),
    /// An option that takes no value was given one, such as `--version=2`.
    UnexpectedValue(String),
    /// A plain argument; bitcoindtop takes none.
    UnexpectedArgument(OsString),
    /// An option's value isn't one it accepts.
    InvalidValue {
        /// The option, such as `--log-level`.
        option: &'static str,
        /// The value given.
        value: String,
        /// What the option accepts.
        expected: &'static str,
    },
    /// Any other problem the parser reports, already turned into text.
    Invalid(String),
}

impl fmt::Display for CliError {
    /// One line naming the problem. Whatever the user typed is shown with control characters made
    /// visible, since arguments can come from scripts and could hold escape sequences.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownOption(option) => write!(f, "unknown option '{}'", sanitize::for_message(option)),
            Self::UnexpectedValue(option) => {
                write!(f, "option '{}' doesn't take a value", sanitize::for_message(option))
            }
            Self::UnexpectedArgument(argument) => {
                write!(f, "unexpected argument '{}'", sanitize::for_message(&argument.to_string_lossy()))
            }
            Self::InvalidValue { option, value, expected } => {
                write!(f, "invalid value '{}' for '{option}': expected {expected}", sanitize::for_message(value))
            }
            Self::Invalid(message) => f.write_str(&sanitize::for_message(message)),
        }
    }
}

impl std::error::Error for CliError {}

/// What `--log-level` accepts, for its error message.
const LEVELS: &str = "error, warning, info, debug or trace";
/// What `--network` accepts.
const NETWORKS: &str = "mainnet, testnet, testnet4, signet or regtest";
/// What `--rpc-port` accepts.
const PORT: &str = "a port number from 1 to 65535";
/// What `--currency` accepts.
const CURRENCIES: &str = "USD, EUR, GBP, CAD, CHF, AUD or JPY";
/// What `--tor-proxy` accepts.
const HOST_PORT: &str = "host:port, such as 127.0.0.1:9050";
/// What `--screen` accepts.
const SCREENS: &str = "overview, peers, mempool, blocks, node or events";
/// What `--price-url` accepts.
const PRICE_URL: &str = "an http:// URL on a loopback, private or .onion address";

/// Reads the command line, without the program name, into a [`Command`].
///
/// Arguments are read in order. `--help` and `--version` win as soon as they are seen, like in most
/// tools, so `bitcoindtop --help --anything` prints the help; the first unacceptable argument is the
/// error. An option given twice keeps its last value.
pub fn parse<I>(args: I) -> Result<Command, CliError>
where
    I: IntoIterator,
    I::Item: Into<OsString>,
{
    use lexopt::prelude::*;

    let mut parser = lexopt::Parser::from_args(args);
    let mut options = Options::default();
    while let Some(arg) = parser.next().map_err(invalid)? {
        match arg {
            Short('h') | Long("help") => return no_value(&mut parser, "--help").map(|()| Command::Help),
            Short('V') | Long("version") => return no_value(&mut parser, "--version").map(|()| Command::Version),
            Long("no-config") => {
                no_value(&mut parser, "--no-config")?;
                options.no_config = true;
            }
            Long("demo") => {
                no_value(&mut parser, "--demo")?;
                options.demo = true;
            }
            Long("color") => {
                let value = text_value(&mut parser)?;
                options.term.color = match value.as_str() {
                    "auto" => None,
                    other => Some(Depth::parse(other).ok_or_else(|| CliError::InvalidValue {
                        option: "--color",
                        value: value.clone(),
                        expected: "auto, truecolor, 256, 16 or none",
                    })?),
                };
            }
            Long("interval") => {
                let value = text_value(&mut parser)?;
                let invalid = || CliError::InvalidValue {
                    option: "--interval",
                    value: value.clone(),
                    expected: "milliseconds from 500 to 10000",
                };
                let ms: u64 = value.parse().map_err(|_| invalid())?;
                if !(500..=10_000).contains(&ms) {
                    return Err(invalid());
                }
                options.interval = Some(Duration::from_millis(ms));
            }
            Long("graph-symbol") => {
                let value = text_value(&mut parser)?;
                options.graph_symbol = Symbols::parse(&value).ok_or(CliError::InvalidValue {
                    option: "--graph-symbol",
                    value,
                    expected: "braille, block or tty",
                })?;
            }
            Long("list-themes") => return no_value(&mut parser, "--list-themes").map(|()| Command::ListThemes),
            Long("credits") => return no_value(&mut parser, "--credits").map(|()| Command::Credits),
            Long("theme") => options.theme = Some(parser.value().map_err(invalid)?),
            Long("no-palette-query") => {
                no_value(&mut parser, "--no-palette-query")?;
                options.term.palette_query = false;
            }
            Long("debug") => {
                no_value(&mut parser, "--debug")?;
                options.log.debug = true;
            }
            Long("log-level") => {
                let value = text_value(&mut parser)?;
                let level = Level::parse(&value).ok_or(CliError::InvalidValue {
                    option: "--log-level",
                    value,
                    expected: LEVELS,
                })?;
                options.log.level = Some(level);
            }
            Long("log-file") => {
                let value = parser.value().map_err(invalid)?;
                if value.is_empty() {
                    return Err(CliError::InvalidValue {
                        option: "--log-file",
                        value: String::new(),
                        expected: "a path",
                    });
                }
                options.log.file = Some(PathBuf::from(value));
            }
            Long("network") => {
                let value = text_value(&mut parser)?;
                let network = Network::parse(&value).ok_or_else(|| CliError::InvalidValue {
                    option: "--network",
                    value: value.clone(),
                    expected: NETWORKS,
                })?;
                options.rpc.network = Some(network);
            }
            Long("datadir") => options.rpc.datadir = Some(path_value(&mut parser, "--datadir")?),
            Long("conf") => options.rpc.conf = Some(path_value(&mut parser, "--conf")?),
            Long("rpc-host") => {
                let value = text_value(&mut parser)?;
                let host = node::settings::parse_rpc_host(&value).ok_or_else(|| CliError::InvalidValue {
                    option: "--rpc-host",
                    value: value.clone(),
                    expected: "an IP address or a host name",
                })?;
                options.rpc.host = Some(host);
            }
            Long("rpc-port") => {
                let value = text_value(&mut parser)?;
                let port = node::settings::parse_port(&value).ok_or_else(|| CliError::InvalidValue {
                    option: "--rpc-port",
                    value: value.clone(),
                    expected: PORT,
                })?;
                options.rpc.port = Some(port);
            }
            Long("rpc-user") => {
                let value = text_value(&mut parser)?;
                if value.is_empty() || value.contains(':') || value.chars().any(char::is_control) {
                    return Err(CliError::InvalidValue {
                        option: "--rpc-user",
                        value,
                        expected: "a user name without ':'",
                    });
                }
                options.rpc.user = Some(value);
            }
            Long("allow-remote-rpc") => {
                no_value(&mut parser, "--allow-remote-rpc")?;
                options.allow_remote_rpc = true;
            }
            Long("screen") => {
                let value = text_value(&mut parser)?;
                options.screen = Some(Screen::parse(&value).ok_or_else(|| CliError::InvalidValue {
                    option: "--screen",
                    value: value.clone(),
                    expected: SCREENS,
                })?);
            }
            Long("hide-addresses") => {
                no_value(&mut parser, "--hide-addresses")?;
                options.hide_addresses = true;
            }
            Long("no-price") => {
                no_value(&mut parser, "--no-price")?;
                options.price.disabled = true;
            }
            Long("tor-proxy") => {
                let value = text_value(&mut parser)?;
                let proxy = addr::parse_host_port(&value).map_err(|_| CliError::InvalidValue {
                    option: "--tor-proxy",
                    value: value.clone(),
                    expected: HOST_PORT,
                })?;
                options.price.tor_proxy = Some(proxy);
            }
            Long("price-url") => {
                let value = text_value(&mut parser)?;
                let url = price::parse_price_url(&value).map_err(|_| CliError::InvalidValue {
                    option: "--price-url",
                    value: value.clone(),
                    expected: PRICE_URL,
                })?;
                options.price.url = Some(url);
            }
            Long("currency") => {
                let value = text_value(&mut parser)?;
                let currency = Currency::parse(&value).ok_or_else(|| CliError::InvalidValue {
                    option: "--currency",
                    value: value.clone(),
                    expected: CURRENCIES,
                })?;
                options.price.currency = currency;
            }
            Short(c) => return Err(CliError::UnknownOption(format!("-{c}"))),
            Long(name) => return Err(CliError::UnknownOption(format!("--{name}"))),
            Value(value) => return Err(CliError::UnexpectedArgument(value)),
        }
    }
    Ok(Command::Run(Box::new(options)))
}

/// Checks that an option taking no value wasn't given one with `=`.
fn no_value(parser: &mut lexopt::Parser, name: &str) -> Result<(), CliError> {
    match parser.optional_value() {
        Some(_) => Err(CliError::UnexpectedValue(name.to_owned())),
        None => Ok(()),
    }
}

/// The value of the current option, as a non-empty path.
fn path_value(parser: &mut lexopt::Parser, option: &'static str) -> Result<PathBuf, CliError> {
    let value = parser.value().map_err(invalid)?;
    if value.is_empty() {
        return Err(CliError::InvalidValue { option, value: String::new(), expected: "a path" });
    }
    Ok(PathBuf::from(value))
}

/// The value of the current option, as text.
fn text_value(parser: &mut lexopt::Parser) -> Result<String, CliError> {
    let value = parser.value().map_err(invalid)?;
    value.into_string().map_err(|value| CliError::Invalid(format!("'{}' is not valid UTF-8", value.to_string_lossy())))
}

/// Turns any other error of the parser into a [`CliError`].
fn invalid(error: lexopt::Error) -> CliError {
    CliError::Invalid(error.to_string())
}

/// The text printed by `--version`: the version, and the commit when the build named it.
pub fn version() -> String {
    version_with(COMMIT)
}

/// `--version`'s text for a build from `commit`, `unknown` when not known; a full hash is shortened
/// to the 12 digits git shows.
fn version_with(commit: &str) -> String {
    match commit {
        "unknown" | "" => format!("bitcoindtop {VERSION}\n"),
        _ => format!("bitcoindtop {VERSION} (commit {})\n", commit.get(..12).unwrap_or(commit)),
    }
}

/// The text printed by `--credits`: the maintainer, the original, and the projects, libraries and
/// themes bitcoindtop is built on. It is the `CREDITS` file of the repository, which each release
/// also ships, so the three can't differ.
pub fn credits() -> &'static str {
    include_str!("../CREDITS")
}

/// The text printed by `--help`.
pub fn help() -> String {
    format!(
        "\
bitcoindtop {VERSION}
A btop-style terminal dashboard for a Bitcoin Core node.

Usage: bitcoindtop [OPTIONS]

Options:
      --demo              Show a simulated node: no node, no network needed
      --no-config         Don't read the configuration file
      --network NAME      The node's network: mainnet (default), testnet, testnet4, signet or regtest
      --datadir PATH      The node's data directory (default ~/.bitcoin)
      --conf PATH         The node's bitcoin.conf (default: bitcoin.conf in the data directory)
      --rpc-host HOST     The node's RPC address (default 127.0.0.1)
      --rpc-port PORT     The node's RPC port (default: from bitcoin.conf, or the network's)
      --allow-remote-rpc  Connect to an RPC host outside this machine and the local network,
                          though the credentials travel unencrypted; prefer an SSH tunnel
      --rpc-user USER     The RPC user, with the password in BITCOIN_RPC_PASSWORD; without
                          it, the cookie is used, for a node on this machine only
      --color DEPTH       Colours: auto (default), truecolor, 256, 16 or none
      --no-palette-query  Don't ask the terminal for its colours
      --theme THEME       The colours: terminal (default, the terminal's own), a bundled theme, or
                          an .itermcolors file, by name in ~/.config/bitcoindtop/themes or by path
      --list-themes       List the themes and exit
      --interval MS       How often the node is read, in milliseconds: 500 to 10000, 2000 by
                          default; + and - change it by 500 while bitcoindtop runs
      --graph-symbol SET  Graph characters: braille (default), block, or tty for fonts with
                          neither, such as the Linux console's
      --screen NAME       The screen shown first: overview (default), peers, mempool, blocks,
                          node or events
      --hide-addresses    Never show peer addresses, for screenshots
      --debug             Write a debug log to the default file (the same as --log-level debug)
      --log-level LEVEL   Write a log at LEVEL and above: error, warning, info, debug or trace
      --log-file PATH     Write the log to PATH instead of the default file
      --tor-proxy HOST:PORT
                          The Tor SOCKS proxy, for the price from mempool.space's onion service
      --price-url URL     Take the price from your own mempool instance instead: http:// on a
                          loopback, private or .onion address
      --currency CODE     The price's currency: USD (default), EUR, GBP, CAD, CHF, AUD or JPY
      --no-price          Never fetch the price
      --credits           Print who and what bitcoindtop is built on, and exit
  -h, --help              Print this help and exit
  -V, --version           Print the version and exit

Environment:
  BITCOIN_NETWORK, BITCOIN_DATADIR, BITCOIN_CONF, BITCOIN_RPC_HOST, BITCOIN_RPC_PORT,
  BITCOIN_RPC_USER and BITCOIN_RPC_PASSWORD, as the options above
  BITCOINDTOP_DEBUG=1          The same as --debug
  BITCOINDTOP_LOG_FILE=PATH    The same as --log-file

Configuration file:
  $XDG_CONFIG_HOME/bitcoindtop/config.toml, or ~/.config/bitcoindtop/config.toml, may set the
  options above as `key = value`, such as `currency = \"EUR\"` or `hide_addresses = true`;
  `--no-config` skips it. Options and environment variables take precedence over it.

The log is off unless one of these turns it on. Its default file is
$XDG_STATE_HOME/bitcoindtop/bitcoindtop.log, or ~/.local/state/bitcoindtop/bitcoindtop.log.
It never contains passwords or cookies.

https://github.com/lazypapibara/bitcoindtop
"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No arguments start the dashboard with nothing set.
    #[test]
    fn no_arguments_run() {
        assert_eq!(parse(Vec::<OsString>::new()), Ok(Command::Run(Box::default())));
    }

    /// The node options, and what they refuse; there is no `--rpc-password`.
    #[test]
    fn node_options() {
        let Ok(Command::Run(options)) = parse([
            "--network",
            "signet",
            "--datadir",
            "/srv/btc",
            "--rpc-host",
            "[::1]",
            "--rpc-port",
            "38332",
            "--rpc-user",
            "bitcoindtop",
        ]) else {
            panic!("not a run");
        };
        assert_eq!(options.rpc.network, Some(Network::Signet));
        assert_eq!(options.rpc.datadir, Some(PathBuf::from("/srv/btc")));
        assert_eq!(options.rpc.port, Some(38332));
        assert_eq!(options.rpc.user.as_deref(), Some("bitcoindtop"));
        for (args, option) in [
            (["--network", "bitcoin"], "--network"),
            (["--rpc-port", "0"], "--rpc-port"),
            (["--rpc-host", "a b"], "--rpc-host"),
            (["--rpc-user", "a:b"], "--rpc-user"),
        ] {
            assert!(matches!(parse(args), Err(CliError::InvalidValue { option: o, .. }) if o == option), "{args:?}");
        }
        assert_eq!(parse(["--rpc-password", "x"]), Err(CliError::UnknownOption("--rpc-password".into())));
    }

    /// The terminal options.
    #[test]
    fn terminal_options() {
        let Ok(Command::Run(options)) = parse(["--color", "256", "--no-palette-query"]) else { panic!("not a run") };
        assert_eq!(options.term, term::Options { color: Some(Depth::C256), palette_query: false });
        let Ok(Command::Run(options)) = parse(["--color", "auto"]) else { panic!("not a run") };
        assert_eq!(options.term.color, None);
        let Ok(Command::Run(options)) = parse(["--theme", "solarized-dark"]) else { panic!("not a run") };
        assert_eq!(options.theme, Some(OsString::from("solarized-dark")));
        let Ok(Command::Run(options)) = parse(["--graph-symbol", "tty"]) else { panic!("not a run") };
        assert_eq!(options.graph_symbol, Symbols::Tty);
        let Ok(Command::Run(options)) = parse(["--allow-remote-rpc"]) else { panic!("not a run") };
        assert!(options.allow_remote_rpc);
        let Ok(Command::Run(options)) = parse(["--hide-addresses"]) else { panic!("not a run") };
        assert!(options.hide_addresses);
        let Ok(Command::Run(options)) = parse(["--screen", "Node", "--no-config"]) else { panic!("not a run") };
        assert_eq!(options.screen, Some(Screen::Node));
        assert!(options.no_config);
        assert!(matches!(parse(["--screen", "5"]), Err(CliError::InvalidValue { option: "--screen", .. })));
        assert!(matches!(parse(["--no-config=yes"]), Err(CliError::UnexpectedValue(_))));
        let Ok(Command::Run(options)) = parse(["--interval", "1500"]) else { panic!("not a run") };
        assert_eq!(options.interval, Some(Duration::from_millis(1500)));
        for bad in ["400", "10500", "2s"] {
            assert!(matches!(parse(["--interval", bad]), Err(CliError::InvalidValue { option: "--interval", .. })));
        }
        assert!(matches!(
            parse(["--graph-symbol", "dots"]),
            Err(CliError::InvalidValue { option: "--graph-symbol", .. })
        ));
        assert!(matches!(parse(["--color", "millions"]), Err(CliError::InvalidValue { option: "--color", .. })));
    }

    /// The price options, and what they refuse.
    #[test]
    fn price_options() {
        let Ok(Command::Run(options)) =
            parse(["--tor-proxy", "127.0.0.1:9050", "--currency", "eur", "--price-url=http://10.0.0.5:3006"])
        else {
            panic!("not a run");
        };
        assert_eq!(options.price.tor_proxy, Some(addr::parse_host_port("127.0.0.1:9050").unwrap()));
        assert_eq!(options.price.currency, Currency::Eur);
        assert_eq!(options.price.url.unwrap().port, 3006);
        let Ok(Command::Run(options)) = parse(["--no-price"]) else { panic!("not a run") };
        assert!(options.price.disabled);
        for (args, option) in [
            (["--tor-proxy", "9050"], "--tor-proxy"),
            (["--currency", "BTC"], "--currency"),
            (["--price-url", "http://mempool.space"], "--price-url"),
        ] {
            assert!(matches!(parse(args), Err(CliError::InvalidValue { option: o, .. }) if o == option), "{args:?}");
        }
    }

    /// The logging options, in both `--option value` and `--option=value` forms.
    #[test]
    fn logging_options() {
        let Ok(Command::Run(options)) = parse(["--debug", "--log-level", "trace", "--log-file=/tmp/x.log"]) else {
            panic!("not a run");
        };
        assert_eq!(
            options.log,
            log::Requested { debug: true, level: Some(Level::Trace), file: Some(PathBuf::from("/tmp/x.log")) }
        );
        assert_eq!(
            parse(["--log-level", "loud"]),
            Err(CliError::InvalidValue { option: "--log-level", value: "loud".into(), expected: LEVELS })
        );
        assert!(matches!(parse(["--log-level"]), Err(CliError::Invalid(_))));
        assert!(matches!(parse(["--log-file="]), Err(CliError::InvalidValue { option: "--log-file", .. })));
        assert_eq!(parse(["--debug=yes"]), Err(CliError::UnexpectedValue("--debug".into())));
    }

    /// Help and version, in long and short form.
    #[test]
    fn help_and_version() {
        assert_eq!(parse(["--help"]), Ok(Command::Help));
        assert_eq!(parse(["-h"]), Ok(Command::Help));
        assert_eq!(parse(["--version"]), Ok(Command::Version));
        assert_eq!(parse(["-V"]), Ok(Command::Version));
        assert_eq!(parse(["--help", "--frobnicate"]), Ok(Command::Help));
        assert_eq!(parse(["--list-themes"]), Ok(Command::ListThemes));
        assert_eq!(parse(["--credits"]), Ok(Command::Credits));
        assert_eq!(parse(["--credits=all"]), Err(CliError::UnexpectedValue("--credits".into())));
    }

    /// The credits name every library bitcoindtop depends on directly, the original and the
    /// maintainer, and stay plain text that any terminal and font can show.
    #[test]
    fn credits_are_complete_and_plain() {
        let credits = credits();
        let manifest = include_str!("../Cargo.toml");
        let dependencies = manifest.split("\n[dependencies]\n").nth(1).unwrap().split("\n[").next().unwrap();
        let names: Vec<&str> = dependencies
            .lines()
            .filter(|line| !line.starts_with('#') && line.contains(" = "))
            .map(|line| line.split(" = ").next().unwrap())
            .collect();
        assert!(names.len() >= 9, "{names:?}");
        for name in names {
            assert!(credits.lines().any(|line| line.trim_start().starts_with(name)), "CREDITS lacks {name}");
        }
        for text in ["btcmonitor, by Alexander Falk", "lazypapibara", "Claude", "Bitcoin Core", "btop"] {
            assert!(credits.contains(text), "CREDITS lacks {text}");
        }
        assert!(credits.is_ascii() && !credits.contains(['\t', '\r', '\u{1b}']));
        assert!(credits.lines().all(|line| line.len() <= 80), "a line of CREDITS is wider than 80 columns");
        assert!(credits.ends_with('\n') && !credits.ends_with("\n\n"));
    }

    /// Unknown options and plain arguments are errors that name what was typed.
    #[test]
    fn unknown_input_is_an_error() {
        assert_eq!(parse(["--frobnicate"]), Err(CliError::UnknownOption("--frobnicate".into())));
        assert_eq!(parse(["-x"]), Err(CliError::UnknownOption("-x".into())));
        assert_eq!(parse(["node"]), Err(CliError::UnexpectedArgument("node".into())));
        assert_eq!(parse(["--version=2"]), Err(CliError::UnexpectedValue("--version".into())));
    }

    /// Escape sequences in what was typed are shown as text.
    #[test]
    fn errors_show_escapes_as_text() {
        let error = parse(["--\x1b[2J"]).unwrap_err();
        assert_eq!(error.to_string(), "unknown option '--\\u{1b}[2J'");
    }

    /// The help names every option the parser accepts, and both texts carry the version.
    #[test]
    fn help_and_version_texts() {
        let help = help();
        for option in [
            "--demo",
            "--network NAME",
            "--datadir PATH",
            "--conf PATH",
            "--rpc-host HOST",
            "--rpc-port PORT",
            "--rpc-user USER",
            "--allow-remote-rpc",
            "--color DEPTH",
            "--no-palette-query",
            "--theme THEME",
            "--list-themes",
            "--graph-symbol SET",
            "--interval MS",
            "--hide-addresses",
            "--debug",
            "--log-level LEVEL",
            "--log-file PATH",
            "--tor-proxy HOST:PORT",
            "--price-url URL",
            "--currency CODE",
            "--no-price",
            "--credits",
            "-h, --help",
            "-V, --version",
        ] {
            assert!(help.contains(option), "{option} missing from the help");
        }
        assert!(help.starts_with(&format!("bitcoindtop {VERSION}\n")));
        assert_eq!(version_with("unknown"), format!("bitcoindtop {VERSION}\n"));
        let full = "a1e7017c0ffee0123456789abcdef0123456789a";
        assert_eq!(version_with(full), format!("bitcoindtop {VERSION} (commit a1e7017c0ffe)\n"));
        assert_eq!(version_with("a1e7017"), format!("bitcoindtop {VERSION} (commit a1e7017)\n"));
    }
}
