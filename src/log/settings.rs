//! Whether to log, at which level and to which file.
//!
//! Logging is off unless something turns it on. In order of precedence, later ones only filling
//! what earlier ones left unset:
//!
//! 1. the command line: `--log-level LEVEL`, `--debug` (the same as `--log-level debug`) and
//!    `--log-file PATH`;
//! 2. the environment: `BITCOINDTOP_DEBUG=1` and `BITCOINDTOP_LOG_FILE=PATH`;
//! 3. the configuration file: its `debug`, `log_level` and `log_file`, left out by
//!    [`crate::config`] when the environment sets them.
//!
//! Naming a file without a level logs at `info`; naming a level without a file uses the default
//! file, `$XDG_STATE_HOME/bitcoindtop/bitcoindtop.log`, or `~/.local/state/bitcoindtop/bitcoindtop.log`
//! when `XDG_STATE_HOME` isn't set (the XDG Base Directory specification).

use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

use super::Level;
use crate::sanitize;

/// Turns on logging at `debug`, like `--debug`; `1`, `true`, `yes` or `on`, and `0`, `false`, `no`,
/// `off` or empty for off.
pub const ENV_DEBUG: &str = "BITCOINDTOP_DEBUG";
/// The log file, like `--log-file`.
pub const ENV_LOG_FILE: &str = "BITCOINDTOP_LOG_FILE";

/// What the command line asked for; everything unset by default.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Requested {
    /// `--debug` was given.
    pub debug: bool,
    /// The value of `--log-level`.
    pub level: Option<Level>,
    /// The value of `--log-file`.
    pub file: Option<PathBuf>,
}

/// Logging as resolved: the level and the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Records at this level and above are written.
    pub level: Level,
    /// The log file.
    pub path: PathBuf,
    /// bitcoindtop's own directory, when the default file is used; it gets the checks of
    /// [`mod@super::file`] that a directory chosen by the user doesn't.
    pub own_dir: Option<PathBuf>,
}

/// Why the settings couldn't be resolved.
#[derive(Debug, PartialEq, Eq)]
pub enum SettingsError {
    /// `BITCOINDTOP_DEBUG` has a value that is neither on nor off.
    InvalidDebug(String),
    /// Logging is on, but neither `XDG_STATE_HOME` nor `HOME` gives a place for the default file.
    NoDefaultPath,
}

impl fmt::Display for SettingsError {
    /// One line naming the problem.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDebug(value) => write!(
                f,
                "{ENV_DEBUG} is '{}': use 1, true, yes or on to turn the debug log on, and 0, false, no or off to leave it off",
                sanitize::for_message(value)
            ),
            Self::NoDefaultPath => f.write_str("no place for the log file: HOME isn't set; choose one with --log-file"),
        }
    }
}

impl std::error::Error for SettingsError {}

/// Resolves the logging settings from what the command line `requested` and the environment, read
/// through `env` (`std::env::var_os` in the program, a map in tests). `None` means logging is off.
pub fn resolve(
    requested: &Requested,
    env: impl Fn(&str) -> Option<OsString>,
) -> Result<Option<Settings>, SettingsError> {
    let env_debug = match env(ENV_DEBUG) {
        None => false,
        Some(value) => {
            parse_switch(&value).ok_or_else(|| SettingsError::InvalidDebug(value.to_string_lossy().into_owned()))?
        }
    };
    let env_file = env(ENV_LOG_FILE).filter(|value| !value.is_empty()).map(PathBuf::from);

    let level = requested.level.or(requested.debug.then_some(Level::Debug)).or(env_debug.then_some(Level::Debug));
    let file = requested.file.clone().or(env_file);
    if level.is_none() && file.is_none() {
        return Ok(None);
    }
    let level = level.unwrap_or(Level::Info);
    let settings = match file {
        Some(path) => Settings { level, path, own_dir: None },
        None => {
            let dir = crate::paths::state_dir(&env).ok_or(SettingsError::NoDefaultPath)?;
            Settings { level, path: dir.join("bitcoindtop.log"), own_dir: Some(dir) }
        }
    };
    Ok(Some(settings))
}

/// Reads an on/off value; `None` if it is neither.
fn parse_switch(value: &OsString) -> Option<bool> {
    match value.to_str()?.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "" | "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::Path;

    use super::*;

    /// Resolves `requested` with exactly the variables in `vars`.
    fn resolve_with(requested: &Requested, vars: &[(&str, &str)]) -> Result<Option<Settings>, SettingsError> {
        let vars: HashMap<String, OsString> = vars.iter().map(|(k, v)| ((*k).to_owned(), OsString::from(v))).collect();
        resolve(requested, |name| vars.get(name).cloned())
    }

    /// The home directory used in these tests.
    const HOME: (&str, &str) = ("HOME", "/home/satoshi");

    /// Nothing asked: logging is off and no path is needed.
    #[test]
    fn off_by_default() {
        assert_eq!(resolve_with(&Requested::default(), &[]), Ok(None));
        assert_eq!(resolve_with(&Requested::default(), &[HOME, (ENV_DEBUG, "0"), (ENV_LOG_FILE, "")]), Ok(None));
    }

    /// `--debug` logs at debug to the default file under HOME, or under XDG_STATE_HOME when set.
    #[test]
    fn debug_uses_the_default_file() {
        let requested = Requested { debug: true, ..Requested::default() };
        let settings = resolve_with(&requested, &[HOME]).unwrap().unwrap();
        assert_eq!(settings.level, Level::Debug);
        assert_eq!(settings.path, Path::new("/home/satoshi/.local/state/bitcoindtop/bitcoindtop.log"));
        assert_eq!(settings.own_dir.as_deref(), Some(Path::new("/home/satoshi/.local/state/bitcoindtop")));

        let settings = resolve_with(&requested, &[HOME, ("XDG_STATE_HOME", "/srv/state")]).unwrap().unwrap();
        assert_eq!(settings.path, Path::new("/srv/state/bitcoindtop/bitcoindtop.log"));
        // A relative XDG_STATE_HOME is ignored.
        let settings = resolve_with(&requested, &[HOME, ("XDG_STATE_HOME", "state")]).unwrap().unwrap();
        assert_eq!(settings.path, Path::new("/home/satoshi/.local/state/bitcoindtop/bitcoindtop.log"));
    }

    /// The command line wins over the environment, and `--log-level` over `--debug`.
    #[test]
    fn precedence() {
        let requested = Requested { debug: true, level: Some(Level::Trace), file: Some("/tmp/a.log".into()) };
        let settings = resolve_with(&requested, &[HOME, (ENV_LOG_FILE, "/tmp/b.log")]).unwrap().unwrap();
        assert_eq!((settings.level, settings.path.as_path()), (Level::Trace, Path::new("/tmp/a.log")));
        assert_eq!(settings.own_dir, None);

        let settings =
            resolve_with(&Requested::default(), &[(ENV_DEBUG, "yes"), (ENV_LOG_FILE, "/tmp/b.log")]).unwrap().unwrap();
        assert_eq!((settings.level, settings.path.as_path()), (Level::Debug, Path::new("/tmp/b.log")));
    }

    /// A file without a level logs at info.
    #[test]
    fn file_alone_logs_info() {
        let requested = Requested { file: Some("x.log".into()), ..Requested::default() };
        assert_eq!(resolve_with(&requested, &[]).unwrap().unwrap().level, Level::Info);
    }

    /// An unclear BITCOINDTOP_DEBUG is an error, and so is a default file with nowhere to go.
    #[test]
    fn errors() {
        assert_eq!(
            resolve_with(&Requested::default(), &[(ENV_DEBUG, "maybe")]),
            Err(SettingsError::InvalidDebug("maybe".into()))
        );
        let requested = Requested { debug: true, ..Requested::default() };
        assert_eq!(resolve_with(&requested, &[("HOME", "relative")]), Err(SettingsError::NoDefaultPath));
    }
}
