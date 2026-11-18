//! bitcoindtop's own directories, placed as the XDG Base Directory specification says: the state
//! directory holds the log, the configuration directory the user's themes and
//! `config.toml`. Relative values of the variables are ignored, as the specification says.

use std::ffi::OsString;
use std::path::PathBuf;

/// `$XDG_STATE_HOME/bitcoindtop`, or `$HOME/.local/state/bitcoindtop`.
pub fn state_dir(env: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    own_dir(env, "XDG_STATE_HOME", ".local/state")
}

/// `$XDG_CONFIG_HOME/bitcoindtop`, or `$HOME/.config/bitcoindtop`.
pub fn config_dir(env: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    own_dir(env, "XDG_CONFIG_HOME", ".config")
}

/// `$variable/bitcoindtop`, or `$HOME/fallback/bitcoindtop`.
fn own_dir(env: &impl Fn(&str) -> Option<OsString>, variable: &str, fallback: &str) -> Option<PathBuf> {
    let absolute = |name: &str| env(name).map(PathBuf::from).filter(|path| path.is_absolute());
    let base = absolute(variable).or_else(|| absolute("HOME").map(|home| home.join(fallback)))?;
    Some(base.join("bitcoindtop"))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::Path;

    use super::*;

    /// The environment holding exactly `vars`.
    fn env(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let map: HashMap<String, OsString> = vars.iter().map(|(k, v)| ((*k).to_owned(), OsString::from(v))).collect();
        move |name| map.get(name).cloned()
    }

    /// The XDG variable wins, HOME is the fallback, relative values are ignored.
    #[test]
    fn directories() {
        let home = env(&[("HOME", "/home/satoshi")]);
        assert_eq!(state_dir(&home).as_deref(), Some(Path::new("/home/satoshi/.local/state/bitcoindtop")));
        assert_eq!(config_dir(&home).as_deref(), Some(Path::new("/home/satoshi/.config/bitcoindtop")));
        let xdg = env(&[("HOME", "/home/satoshi"), ("XDG_CONFIG_HOME", "/srv/config"), ("XDG_STATE_HOME", "rel")]);
        assert_eq!(config_dir(&xdg).as_deref(), Some(Path::new("/srv/config/bitcoindtop")));
        assert_eq!(state_dir(&xdg).as_deref(), Some(Path::new("/home/satoshi/.local/state/bitcoindtop")));
        assert_eq!(config_dir(&env(&[("HOME", "relative")])), None);
        assert_eq!(state_dir(&env(&[])), None);
    }
}
