//! The configuration file: `$XDG_CONFIG_HOME/bitcoindtop/config.toml`, or
//! `~/.config/bitcoindtop/config.toml`, optional.
//!
//! It is read by our own strict parser of a small TOML subset: `key = value` lines with
//! strings (`"…"` with TOML's escapes, or `'…'` taken as written), whole numbers and `true` or
//! `false`, comments starting with `#`, and blank lines. Anything else, such as a table, an array, a
//! float, a date, a key given twice or a key bitcoindtop doesn't know, is an error that names its
//! line: nothing is silently ignored.
//!
//! Each key is an option of the command line with `_` for `-` (`hide_addresses = true` is
//! `--hide-addresses`, `palette_query = false` is `--no-palette-query`), and is checked exactly as
//! the option is. The file becomes options placed before the command line's, so the command line
//! wins; a key whose environment variable is set is left out, so the environment wins too. The order
//! is the command line, the environment, the file, then the defaults. The password has no key: it
//! comes only from `BITCOIN_RPC_PASSWORD` or `bitcoin.conf`. Neither has `--allow-remote-rpc`, a
//! consent given for one run, nor `--demo`.

use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

use crate::cli::{self, CliError};
use crate::io::{FileError, ReadError};
use crate::sanitize;

/// The file's name in bitcoindtop's configuration directory.
pub const FILE_NAME: &str = "config.toml";

/// A value of the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    /// A string.
    Text(String),
    /// A whole number.
    Integer(i64),
    /// `true` or `false`.
    Boolean(bool),
}

/// One `key = value` line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Its line, from 1.
    pub line: usize,
    /// The key.
    pub key: String,
    /// The value.
    pub value: Value,
}

/// A line of the file that can't be accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigError {
    /// The line, from 1.
    pub line: usize,
    /// What is wrong with it.
    pub message: String,
}

impl fmt::Display for ConfigError {
    /// `line N: what is wrong`, with control characters made visible.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, sanitize::for_message(&self.message))
    }
}

impl std::error::Error for ConfigError {}

/// What a key takes, and how it becomes an option.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// A string, the option's value.
    Text,
    /// A whole number, the option's value.
    Integer,
    /// `true` gives the option, which takes no value; `false` nothing.
    Flag,
    /// `false` gives the option, which takes no value; `true` nothing.
    NotFlag,
}

/// A key of the file.
struct Key {
    /// Its name in the file.
    name: &'static str,
    /// The option it stands for.
    option: &'static str,
    /// What it takes.
    kind: Kind,
    /// The environment variables that take precedence over it: when one is set, the key is left out.
    env: &'static [&'static str],
}

/// Every key, in the order of the help text.
const KEYS: [Key; 20] = [
    Key { name: "network", option: "--network", kind: Kind::Text, env: &["BITCOIN_NETWORK"] },
    Key { name: "datadir", option: "--datadir", kind: Kind::Text, env: &["BITCOIN_DATADIR"] },
    Key { name: "conf", option: "--conf", kind: Kind::Text, env: &["BITCOIN_CONF"] },
    Key { name: "rpc_host", option: "--rpc-host", kind: Kind::Text, env: &["BITCOIN_RPC_HOST"] },
    Key { name: "rpc_port", option: "--rpc-port", kind: Kind::Integer, env: &["BITCOIN_RPC_PORT"] },
    Key { name: "rpc_user", option: "--rpc-user", kind: Kind::Text, env: &["BITCOIN_RPC_USER"] },
    Key { name: "color", option: "--color", kind: Kind::Text, env: &["NO_COLOR"] },
    Key { name: "palette_query", option: "--no-palette-query", kind: Kind::NotFlag, env: &[] },
    Key { name: "theme", option: "--theme", kind: Kind::Text, env: &[] },
    Key { name: "interval", option: "--interval", kind: Kind::Integer, env: &[] },
    Key { name: "graph_symbol", option: "--graph-symbol", kind: Kind::Text, env: &[] },
    Key { name: "screen", option: "--screen", kind: Kind::Text, env: &[] },
    Key { name: "hide_addresses", option: "--hide-addresses", kind: Kind::Flag, env: &[] },
    Key { name: "debug", option: "--debug", kind: Kind::Flag, env: &["BITCOINDTOP_DEBUG"] },
    Key { name: "log_level", option: "--log-level", kind: Kind::Text, env: &["BITCOINDTOP_DEBUG"] },
    Key { name: "log_file", option: "--log-file", kind: Kind::Text, env: &["BITCOINDTOP_LOG_FILE"] },
    Key { name: "tor_proxy", option: "--tor-proxy", kind: Kind::Text, env: &[] },
    Key { name: "price_url", option: "--price-url", kind: Kind::Text, env: &[] },
    Key { name: "currency", option: "--currency", kind: Kind::Text, env: &[] },
    Key { name: "no_price", option: "--no-price", kind: Kind::Flag, env: &[] },
];

/// The keys the file accepts.
pub fn keys() -> impl Iterator<Item = &'static str> {
    KEYS.iter().map(|key| key.name)
}

/// What a value may be, for an error about one that is none of them.
const VALUES: &str = "expected a string in quotes, a whole number, true or false";

/// Spaces and tabs, the only blanks TOML allows around keys and values.
const BLANKS: [char; 2] = [' ', '\t'];

/// Reads the file's text into its entries, in order; the first line that can't be accepted is the
/// error.
pub fn parse(text: &str) -> Result<Vec<Entry>, ConfigError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut entries: Vec<Entry> = Vec::new();
    for (index, raw) in text.split('\n').enumerate() {
        let line = index + 1;
        let error = |message: &str| ConfigError { line, message: message.to_owned() };
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if raw.chars().any(|c| c.is_control() && c != '\t') {
            return Err(error("a control character"));
        }
        let trimmed = raw.trim_matches(BLANKS);
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') {
            return Err(error("tables aren't supported: write every key at the top, as key = value"));
        }
        let Some((key, rest)) = trimmed.split_once('=') else { return Err(error("expected key = value")) };
        let key = key.trim_matches(BLANKS);
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            return Err(error("expected a key of letters, digits, _ and -"));
        }
        let (value, after) = value(rest.trim_start_matches(BLANKS)).map_err(|message| error(&message))?;
        let after = after.trim_start_matches(BLANKS);
        if !after.is_empty() && !after.starts_with('#') {
            return Err(error("unexpected text after the value"));
        }
        if let Some(first) = entries.iter().find(|entry| entry.key == key) {
            return Err(ConfigError { line, message: format!("'{key}' is already set on line {}", first.line) });
        }
        entries.push(Entry { line, key: key.to_owned(), value });
    }
    Ok(entries)
}

/// The value at the start of `text`, and the text after it.
fn value(text: &str) -> Result<(Value, &str), String> {
    if text.starts_with("\"\"\"") || text.starts_with("'''") {
        return Err("multi-line strings aren't supported".to_owned());
    }
    if let Some(rest) = text.strip_prefix('"') {
        return basic_string(rest).map(|(text, after)| (Value::Text(text), after));
    }
    if let Some(rest) = text.strip_prefix('\'') {
        let (inside, after) = rest.split_once('\'').ok_or("the string has no closing '")?;
        return Ok((Value::Text(inside.to_owned()), after));
    }
    if text.starts_with('[') || text.starts_with('{') {
        return Err("arrays and inline tables aren't supported".to_owned());
    }
    let end = text.find([' ', '\t', '#']).unwrap_or(text.len());
    let (token, after) = text.split_at(end);
    match token {
        "true" => Ok((Value::Boolean(true), after)),
        "false" => Ok((Value::Boolean(false), after)),
        _ => integer(token).map(|n| (Value::Integer(n), after)),
    }
}

/// A string between double quotes, its opening quote already read: its text with TOML's escapes
/// read, and the text after its closing quote.
fn basic_string(text: &str) -> Result<(String, &str), String> {
    let mut out = String::new();
    let mut chars = text.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Ok((out, text.get(i + 1..).unwrap_or_default())),
            '\\' => {
                let escaped = match chars.next().map(|(_, c)| c) {
                    Some('"') => '"',
                    Some('\\') => '\\',
                    Some('b') => '\u{8}',
                    Some('t') => '\t',
                    Some('n') => '\n',
                    Some('f') => '\u{c}',
                    Some('r') => '\r',
                    Some('e') => '\u{1b}',
                    Some(kind @ ('u' | 'U')) => {
                        let digits = if kind == 'u' { 4 } else { 8 };
                        let hex: String = chars.by_ref().take(digits).map(|(_, c)| c).collect();
                        let code = (hex.len() == digits && hex.chars().all(|c| c.is_ascii_hexdigit()))
                            .then(|| u32::from_str_radix(&hex, 16).ok())
                            .flatten()
                            .and_then(char::from_u32);
                        code.ok_or("an escape \\u or \\U that isn't a Unicode character")?
                    }
                    _ => return Err("an unknown escape: write \\\\ for a backslash".to_owned()),
                };
                out.push(escaped);
            }
            c => out.push(c),
        }
    }
    Err("the string has no closing \"".to_owned())
}

/// A whole number as TOML writes it: an optional sign, digits with single underscores between them,
/// no leading zero.
fn integer(token: &str) -> Result<i64, String> {
    let digits = token.strip_prefix(['+', '-']).unwrap_or(token);
    let well_formed = digits.starts_with(|c: char| c.is_ascii_digit())
        && digits.ends_with(|c: char| c.is_ascii_digit())
        && !digits.contains("__")
        && digits.chars().all(|c| c.is_ascii_digit() || c == '_')
        && !(digits.len() > 1 && digits.starts_with('0'));
    if !well_formed {
        return Err(VALUES.to_owned());
    }
    token.replace('_', "").parse().map_err(|_| "a whole number too large".to_owned())
}

/// Turns `entries` into the options they stand for, checking each as the command line would, and
/// leaving out those whose environment variable `env` has set.
pub fn options(entries: &[Entry], env: &impl Fn(&str) -> Option<OsString>) -> Result<Vec<OsString>, ConfigError> {
    let mut all = Vec::new();
    for entry in entries {
        let error = |message: String| ConfigError { line: entry.line, message };
        let Some(key) = KEYS.iter().find(|key| key.name == entry.key) else {
            return Err(error(format!("unknown key '{}'", entry.key)));
        };
        let args: Vec<OsString> = match (key.kind, &entry.value) {
            (Kind::Text, Value::Text(text)) => vec![key.option.into(), text.into()],
            (Kind::Integer, Value::Integer(n)) => vec![key.option.into(), n.to_string().into()],
            (Kind::Flag, Value::Boolean(true)) | (Kind::NotFlag, Value::Boolean(false)) => vec![key.option.into()],
            (Kind::Flag | Kind::NotFlag, Value::Boolean(_)) => Vec::new(),
            (kind, _) => {
                let expected = match kind {
                    Kind::Text => "a string in quotes",
                    Kind::Integer => "a whole number",
                    Kind::Flag | Kind::NotFlag => "true or false",
                };
                return Err(error(format!("'{}' takes {expected}", key.name)));
            }
        };
        cli::parse(args.clone()).map_err(|e| error(described(key.name, e)))?;
        if key.env.iter().any(|name| env(name).is_some_and(|value| !value.is_empty())) {
            continue;
        }
        all.extend(args);
    }
    Ok(all)
}

/// A command-line error about `key`, worded for the file.
fn described(key: &str, error: CliError) -> String {
    match error {
        CliError::InvalidValue { value, expected, .. } => {
            format!("invalid value '{value}' for '{key}': expected {expected}")
        }
        other => other.to_string(),
    }
}

/// Why the file couldn't be used.
#[derive(Debug)]
pub enum LoadError {
    /// It exists but can't be read.
    Read(FileError),
    /// It was read, and a line can't be accepted.
    Invalid {
        /// The file.
        path: PathBuf,
        /// The line and what is wrong with it.
        error: ConfigError,
    },
}

impl fmt::Display for LoadError {
    /// The file and what is wrong with it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(error) => error.fmt(f),
            Self::Invalid { path, error } => write!(f, "{}, {error}", sanitize::for_message(&path.to_string_lossy())),
        }
    }
}

impl std::error::Error for LoadError {}

/// The file, found through the environment `env`, as options for the command line to follow, with
/// its path; `None` when there is no file, or no place for one.
pub fn load(env: &impl Fn(&str) -> Option<OsString>) -> Result<Option<(PathBuf, Vec<OsString>)>, LoadError> {
    let Some(path) = crate::paths::config_dir(env).map(|dir| dir.join(FILE_NAME)) else { return Ok(None) };
    let text = match crate::io::read_file_to_string(&path, crate::limits::CONFIG_BYTES) {
        Ok(text) => text,
        Err(FileError { error: ReadError::Io(ref io), .. }) if io.kind() == std::io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(error) => return Err(LoadError::Read(error)),
    };
    let invalid = |error| LoadError::Invalid { path: path.clone(), error };
    let entries = parse(&text).map_err(invalid)?;
    let args = options(&entries, env).map_err(invalid)?;
    Ok(Some((path, args)))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// The environment holding exactly `vars`.
    fn env(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> + use<> {
        let map: HashMap<String, OsString> = vars.iter().map(|(k, v)| ((*k).to_owned(), OsString::from(v))).collect();
        move |name| map.get(name).cloned()
    }

    /// The line and message of the first line that can't be accepted.
    fn fails(text: &str) -> (usize, String) {
        let error = parse(text).unwrap_err();
        (error.line, error.message)
    }

    /// `text`'s entries as options, with no environment.
    fn as_options(text: &str) -> Result<Vec<OsString>, ConfigError> {
        options(&parse(text)?, &env(&[]))
    }

    /// Strings, numbers and switches, with comments, blanks and Windows line ends.
    #[test]
    fn values() {
        let text = "\u{feff}# bitcoindtop\n\ncurrency = \"EUR\"   # inline\r\ninterval=1_500\nhide_addresses = true\n\
                    theme = 'C:\\themes\\x' \n  palette_query\t=\tfalse\nrpc_port = +8332\nescaped = \"a\\\"b\\\\c\\u00e9\\t\"\n";
        let entries = parse(text).unwrap();
        let pairs: Vec<(usize, &str, Value)> =
            entries.iter().map(|e| (e.line, e.key.as_str(), e.value.clone())).collect();
        assert_eq!(
            pairs,
            [
                (3, "currency", Value::Text("EUR".into())),
                (4, "interval", Value::Integer(1500)),
                (5, "hide_addresses", Value::Boolean(true)),
                (6, "theme", Value::Text("C:\\themes\\x".into())),
                (7, "palette_query", Value::Boolean(false)),
                (8, "rpc_port", Value::Integer(8332)),
                (9, "escaped", Value::Text("a\"b\\c\u{e9}\t".into())),
            ]
        );
        assert_eq!(parse(""), Ok(Vec::new()));
        assert_eq!(parse("# only a comment"), Ok(Vec::new()));
        assert_eq!(parse("a = -0").map(|e| e.len()), Ok(1));
    }

    /// Everything outside the subset is an error naming its line.
    #[test]
    fn refused() {
        assert_eq!(fails("a = 1\n[node]\n").0, 2);
        assert!(fails("[node]").1.contains("tables"));
        assert!(fails("a.b = 1").1.contains("key"));
        assert!(fails("\"a\" = 1").1.contains("key"));
        assert!(fails("= 1").1.contains("key"));
        assert!(fails("currency").1.contains("key = value"));
        assert!(fails("a = [1, 2]").1.contains("arrays"));
        assert!(fails("a = { b = 1 }").1.contains("inline tables"));
        assert!(fails("a = \"\"\"x\"\"\"").1.contains("multi-line"));
        for value in ["1.5", "1e3", "2026-11-12", "0x10", "012", "1__0", "_1", "1_", "True", "yes", "inf", "", "+"] {
            assert_eq!(fails(&format!("a = {value}")).1, VALUES, "{value}");
        }
        assert!(fails("a = 99999999999999999999").1.contains("too large"));
        assert!(fails("a = \"open").1.contains("closing"));
        assert!(fails("a = 'open").1.contains("closing"));
        assert!(fails("a = \"\\q\"").1.contains("escape"));
        assert!(fails("a = \"\\uD800\"").1.contains("Unicode"));
        assert!(fails("a = \"\\u12\"").1.contains("Unicode"));
        assert!(fails("a = 1 2").1.contains("after the value"));
        assert!(fails("a = \"x\" y").1.contains("after the value"));
        assert!(fails("a = \"x\u{1b}[31m\"").1.contains("control"));
        assert!(fails("a = 1\r\r").1.contains("control"));
        assert_eq!(fails("a = 1\nb = 2\na = 3"), (3, "'a' is already set on line 1".to_owned()));
    }

    /// Each key becomes its option; false switches give nothing, `palette_query = false` its `--no-`.
    #[test]
    fn keys_become_options() {
        let text = "currency = \"EUR\"\nhide_addresses = true\nno_price = false\npalette_query = false\n\
                    interval = 1500\nscreen = \"node\"\nrpc_port = 8332\npalette_query_x = 1\n";
        let error = as_options(text).unwrap_err();
        assert_eq!(error.line, 8);
        let args = as_options(text.trim_end().rsplit_once('\n').unwrap().0).unwrap();
        let expected = [
            "--currency",
            "EUR",
            "--hide-addresses",
            "--no-palette-query",
            "--interval",
            "1500",
            "--screen",
            "node",
            "--rpc-port",
            "8332",
        ];
        assert_eq!(args, expected.map(OsString::from));
        // Every switch is an option the command line takes as it is.
        for key in KEYS.iter().filter(|key| matches!(key.kind, Kind::Flag | Kind::NotFlag)) {
            assert!(cli::parse([key.option]).is_ok(), "{}", key.name);
        }
        assert_eq!(keys().count(), KEYS.len());
    }

    /// Unknown keys, values of the wrong kind and values the option refuses name their line.
    #[test]
    fn checked_as_options() {
        let message = |text: &str| as_options(text).unwrap_err().message;
        assert_eq!(
            as_options("currency = \"EUR\"\nfrobnicate = 1").unwrap_err().to_string(),
            "line 2: unknown key 'frobnicate'"
        );
        assert_eq!(message("rpc_password = \"x\""), "unknown key 'rpc_password'");
        assert_eq!(message("allow_remote_rpc = true"), "unknown key 'allow_remote_rpc'");
        assert_eq!(message("no_config = true"), "unknown key 'no_config'");
        assert_eq!(message("hide_addresses = \"yes\""), "'hide_addresses' takes true or false");
        assert_eq!(message("interval = \"2000\""), "'interval' takes a whole number");
        assert_eq!(message("currency = 1"), "'currency' takes a string in quotes");
        assert_eq!(
            message("currency = \"XYZ\""),
            "invalid value 'XYZ' for 'currency': expected USD, EUR, GBP, CAD, CHF, AUD or JPY"
        );
        assert!(message("interval = 100").contains("'interval'"));
        assert!(message("rpc_port = 70000").contains("'rpc_port'"));
        assert!(message("screen = \"home\"").contains("overview, peers"));
        assert!(message("log_file = \"\"").contains("'log_file'"));
        assert!(message("price_url = \"https://example.com\"").contains("'price_url'"));
        assert!(message("rpc_user = \"a:b\"").contains("'rpc_user'"));
        // A value that looks like an option is still the key's value.
        assert!(as_options("rpc_user = \"--demo\"").is_ok());
    }

    /// A key whose environment variable is set gives way to it; an empty variable doesn't count.
    #[test]
    fn environment_first() {
        let text = "network = \"signet\"\ncolor = \"truecolor\"\ndebug = true\nlog_file = \"/tmp/x.log\"\ncurrency = \"EUR\"\n";
        let entries = parse(text).unwrap();
        let set = env(&[
            ("BITCOIN_NETWORK", "regtest"),
            ("NO_COLOR", "1"),
            ("BITCOINDTOP_DEBUG", "0"),
            ("BITCOINDTOP_LOG_FILE", ""),
        ]);
        let args = options(&entries, &set).unwrap();
        assert_eq!(args, ["--log-file", "/tmp/x.log", "--currency", "EUR"].map(OsString::from));
    }

    /// The README's example is a file bitcoindtop accepts.
    #[test]
    fn readme_example() {
        let readme = include_str!("../README.md");
        let example = readme.split("```toml\n").nth(1).and_then(|rest| rest.split("```").next()).unwrap();
        let args = as_options(example).unwrap();
        assert!(matches!(cli::parse(args), Ok(cli::Command::Run(_))));
    }

    /// The command line after the file wins.
    #[test]
    fn command_line_wins() {
        let mut args = as_options("currency = \"EUR\"\ninterval = 1500").unwrap();
        args.extend(["--currency", "GBP"].map(OsString::from));
        let Ok(cli::Command::Run(run)) = cli::parse(args) else { panic!("refused") };
        assert_eq!(run.price.currency, crate::price::Currency::Gbp);
        assert_eq!(run.interval, Some(std::time::Duration::from_millis(1500)));
    }

    /// No file is no configuration; a file is found under `XDG_CONFIG_HOME`, and its errors name it.
    #[test]
    #[expect(clippy::disallowed_methods, reason = "the test writes its own configuration files")]
    fn loading() {
        let dir = crate::test_util::TempDir::new("config");
        let own = dir.path().join("bitcoindtop");
        std::fs::create_dir(&own).unwrap();
        let file = own.join(FILE_NAME);
        let vars = env(&[("XDG_CONFIG_HOME", dir.path().to_str().unwrap())]);
        assert!(load(&vars).unwrap().is_none());
        assert!(load(&env(&[])).unwrap().is_none());
        std::fs::write(&file, b"currency = \"EUR\"\n").unwrap();
        let (path, args) = load(&vars).unwrap().unwrap();
        assert_eq!(path, file);
        assert_eq!(args, ["--currency", "EUR"].map(OsString::from));
        std::fs::write(&file, b"\ncurrency = EUR\n").unwrap();
        let error = load(&vars).unwrap_err().to_string();
        assert!(
            error.ends_with("config.toml, line 2: expected a string in quotes, a whole number, true or false"),
            "{error}"
        );
        std::fs::write(&file, [0xff, 0xfe]).unwrap();
        assert!(matches!(load(&vars), Err(LoadError::Read(_))));
    }
}
