//! Choosing a theme (`--theme`) and listing them (`--list-themes`).
//!
//! `--theme` takes the name of a bundled theme, the name of a file in the user's theme folder
//! (`$XDG_CONFIG_HOME/bitcoindtop/themes`, or `~/.config/bitcoindtop/themes`) without its
//! `.itermcolors`, or a path to an `.itermcolors` file anywhere. A value with a `/` or ending in
//! `.itermcolors` is a path. A theme that can't be used is an error with a clear message; the caller
//! says so and goes on with the default, "terminal".

use std::ffi::{OsStr, OsString};
use std::fmt::{self, Write as _};
use std::path::{Path, PathBuf};

use super::{Source, bundled, itermcolors};
use crate::io::{self, FileError};
use crate::{limits, paths, sanitize};

/// The extension of theme files.
const EXTENSION: &str = "itermcolors";

/// Where to find more schemes, for the listing.
const COLLECTION: &str = "https://github.com/mbadolato/iTerm2-Color-Schemes";

/// Why the requested theme can't be used.
#[derive(Debug)]
pub enum ThemeError {
    /// Not bundled, and no such file in the theme folder.
    Unknown {
        /// The name given.
        name: String,
        /// The theme folder, if there is one.
        dir: Option<PathBuf>,
    },
    /// The file can't be read.
    Read(FileError),
    /// The file isn't a usable scheme.
    Parse {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        error: itermcolors::ParseError,
    },
}

impl fmt::Display for ThemeError {
    /// What is wrong and what to do, with names from outside made safe.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown { name, dir } => {
                write!(f, "unknown theme '{}': it isn't bundled", sanitize::for_message(name))?;
                if let Some(dir) = dir {
                    let dir = dir.to_string_lossy();
                    write!(
                        f,
                        " and there is no {}.{EXTENSION} in {}",
                        sanitize::for_message(name),
                        sanitize::for_message(&dir)
                    )?;
                }
                write!(f, "; see 'bitcoindtop --list-themes'")
            }
            Self::Read(error) => write!(f, "{error}"),
            Self::Parse { path, error } => {
                write!(f, "cannot use {} as a theme: {error}", sanitize::for_message(&path.to_string_lossy()))
            }
        }
    }
}

impl std::error::Error for ThemeError {
    /// The read error, if that's what it is.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read(error) => Some(error),
            Self::Parse { error, .. } => Some(error),
            Self::Unknown { .. } => None,
        }
    }
}

/// The user's theme folder.
pub fn user_dir(env: &impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    paths::config_dir(env).map(|dir| dir.join("themes"))
}

/// The theme `requested` names; the default when nothing is requested.
pub fn resolve(requested: Option<&OsStr>, env: &impl Fn(&str) -> Option<OsString>) -> Result<Source, ThemeError> {
    let Some(requested) = requested else {
        return Ok(Source::Terminal);
    };
    let text = requested.to_string_lossy();
    if text == "terminal" {
        return Ok(Source::Terminal);
    }
    if let Some(theme) = bundled::find(&text) {
        return Ok(Source::Scheme { name: theme.name.to_owned(), scheme: theme.scheme });
    }
    let path = Path::new(requested);
    if text.contains('/') || path.extension().is_some_and(|e| e == EXTENSION) {
        return read(path);
    }
    let dir = user_dir(env);
    match &dir {
        Some(dir) => {
            let path = dir.join(format!("{text}.{EXTENSION}"));
            if path.is_file() {
                read(&path)
            } else {
                Err(ThemeError::Unknown { name: text.into_owned(), dir: Some(dir.clone()) })
            }
        }
        None => Err(ThemeError::Unknown { name: text.into_owned(), dir }),
    }
}

/// Reads the theme file at `path`, named after the file.
fn read(path: &Path) -> Result<Source, ThemeError> {
    let bytes = io::read_file(path, limits::THEME_BYTES).map_err(ThemeError::Read)?;
    let scheme = itermcolors::parse(&bytes).map_err(|error| ThemeError::Parse { path: path.to_path_buf(), error })?;
    let name = path.file_stem().map_or_else(|| "theme".to_owned(), |stem| stem.to_string_lossy().into_owned());
    Ok(Source::Scheme { name, scheme })
}

/// The names of the theme files in `dir`, sorted; at most [`limits::THEME_FILES_LISTED`] entries of
/// the folder are looked at.
fn user_themes(dir: &Path) -> std::io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir)?.take(limits::THEME_FILES_LISTED) {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == EXTENSION)
            && path.is_file()
            && let Some(stem) = path.file_stem()
        {
            names.push(stem.to_string_lossy().into_owned());
        }
    }
    names.sort();
    Ok(names)
}

/// Appends a line to `text`; writing to a `String` can't fail.
fn writeln_to(text: &mut String, line: fmt::Arguments<'_>) {
    if text.write_fmt(line).is_ok() {
        text.push('\n');
    }
}

/// The text of `--list-themes`.
pub fn listing(env: &impl Fn(&str) -> Option<OsString>) -> String {
    let mut text = String::from("Bundled themes:\n  terminal              the terminal's own colours (the default)\n");
    for theme in &bundled::THEMES {
        writeln_to(&mut text, format_args!("  {:<20}  {}", theme.name, theme.about));
    }
    let Some(dir) = user_dir(env) else {
        text.push_str("\nNo folder for your own themes: neither XDG_CONFIG_HOME nor HOME is set.\n");
        return text;
    };
    let shown = dir.to_string_lossy();
    let shown = sanitize::for_message(&shown);
    match user_themes(&dir) {
        Ok(names) if !names.is_empty() => {
            writeln_to(&mut text, format_args!("\nYour themes, in {shown}:"));
            for name in names {
                let hidden = if bundled::find(&name).is_some() || name == "terminal" {
                    "  (hidden by the bundled theme)"
                } else {
                    ""
                };
                writeln_to(&mut text, format_args!("  {}{hidden}", sanitize::for_message(&name)));
            }
        }
        Ok(_) => {
            writeln_to(&mut text, format_args!("\nNo themes of your own in {shown}."));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            writeln_to(&mut text, format_args!("\nNo themes of your own: {shown} doesn't exist."));
        }
        Err(error) => {
            writeln_to(&mut text, format_args!("\nCannot read {shown}: {error}"));
        }
    }
    writeln_to(&mut text, format_args!("Add any .{EXTENSION} file there, such as those of {COLLECTION}."));
    text
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::test_util::TempDir;

    /// The environment with HOME at `home`.
    fn env_home(home: &Path) -> impl Fn(&str) -> Option<OsString> {
        let vars: HashMap<String, OsString> = HashMap::from([("HOME".to_owned(), home.as_os_str().to_owned())]);
        move |name| vars.get(name).cloned()
    }

    /// Default, "terminal" and bundled names, in any case.
    #[test]
    fn names() {
        let env = |_: &str| None;
        assert_eq!(resolve(None, &env).unwrap(), Source::Terminal);
        assert_eq!(resolve(Some(OsStr::new("terminal")), &env).unwrap(), Source::Terminal);
        let theme = resolve(Some(OsStr::new("Catppuccin-Mocha")), &env).unwrap();
        assert_eq!(theme.name(), "catppuccin-mocha");
        let error = resolve(Some(OsStr::new("dracula")), &env).unwrap_err();
        assert_eq!(error.to_string(), "unknown theme 'dracula': it isn't bundled; see 'bitcoindtop --list-themes'");
    }

    /// Files by path and by name in the theme folder; broken ones say what's wrong.
    #[test]
    #[expect(clippy::disallowed_methods, reason = "the test writes its own theme folder")]
    fn files() {
        let home = TempDir::new("themes");
        let dir = home.path().join(".config/bitcoindtop/themes");
        std::fs::create_dir_all(&dir).unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/themes/catppuccin-frappe.itermcolors");
        std::fs::copy(&fixture, dir.join("Mine.itermcolors")).unwrap();
        std::fs::write(dir.join("broken.itermcolors"), "<plist><dict></dict></plist>").unwrap();
        let env = env_home(home.path());

        let theme = resolve(Some(OsStr::new("Mine")), &env).unwrap();
        assert_eq!(theme.name(), "Mine");
        let theme = resolve(Some(fixture.as_os_str()), &env).unwrap();
        assert_eq!(theme.name(), "catppuccin-frappe");

        let error = resolve(Some(OsStr::new("broken")), &env).unwrap_err().to_string();
        assert!(
            error.starts_with("cannot use ")
                && error.ends_with("broken.itermcolors as a theme: 'Ansi 0 Color' is missing"),
            "{error}"
        );
        let error = resolve(Some(OsStr::new("./nowhere.itermcolors")), &env).unwrap_err().to_string();
        assert!(error.starts_with("cannot read ./nowhere.itermcolors"), "{error}");
        let error = resolve(Some(OsStr::new("other\x1b[2J")), &env).unwrap_err().to_string();
        assert!(error.contains("no other\\u{1b}[2J.itermcolors in ") && !error.contains('\x1b'), "{error}");

        let listing = listing(&env);
        assert!(listing.contains("  catppuccin-latte      Catppuccin Latte, light\n"), "{listing}");
        assert!(listing.contains("Your themes, in ") && listing.contains("\n  Mine\n  broken\n"), "{listing}");
    }

    /// Without a theme folder, or with an empty one, the listing says so.
    #[test]
    fn listing_without_themes() {
        assert!(listing(&|_: &str| None).contains("neither XDG_CONFIG_HOME nor HOME is set"));
        let home = TempDir::new("no-themes");
        assert!(listing(&env_home(home.path())).contains("doesn't exist"));
    }
}
