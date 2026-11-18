//! The manual page, `bitcoindtop.1`, names every option of the help, every environment variable it
//! lists and every key of the configuration file, so the three can't drift apart.

/// The manual page's source.
const MAN: &str = include_str!("../bitcoindtop.1");

/// The words of `text` that start with `prefix` and go on with letters, digits, `-` or `_`.
fn words<'a>(text: &'a str, prefix: &str) -> Vec<&'a str> {
    let mut found: Vec<&str> = text
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .filter(|word| word.starts_with(prefix) && word.len() > prefix.len())
        .collect();
    found.sort_unstable();
    found.dedup();
    found
}

#[test]
fn every_option() {
    let help = bitcoindtop::cli::help();
    let options = words(&help, "--");
    assert!(options.len() >= 25, "{options:?}");
    for option in options {
        // mdoc writes `--demo` as `Fl -demo`.
        let flag = format!("Fl -{}", option.trim_start_matches('-'));
        assert!(MAN.contains(&flag), "{option} isn't in bitcoindtop.1");
    }
    for short in ["Fl h", "Fl V"] {
        assert!(MAN.contains(short), "{short}");
    }
}

#[test]
fn every_environment_variable() {
    let help = bitcoindtop::cli::help();
    let variables: Vec<&str> = words(&help, "BITCOIN")
        .into_iter()
        .filter(|word| word.chars().all(|c| c.is_ascii_uppercase() || c == '_'))
        .collect();
    assert!(variables.len() >= 9, "{variables:?}");
    for variable in variables {
        assert!(MAN.contains(variable), "{variable} isn't in bitcoindtop.1");
    }
}

#[test]
fn every_configuration_key() {
    let keys: Vec<&str> = bitcoindtop::config::keys().collect();
    assert_eq!(keys.len(), 20);
    for key in keys {
        assert!(MAN.contains(&format!("Ic {key}")), "{key} isn't in bitcoindtop.1");
    }
}
