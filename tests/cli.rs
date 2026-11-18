//! Runs the built `bitcoindtop` binary and checks its output and exit codes.

// Running the binary under test is the point of this file; bitcoindtop itself never runs programs.
#![expect(
    clippy::disallowed_types,
    clippy::disallowed_methods,
    clippy::unwrap_used,
    reason = "tests start the bitcoindtop binary they check and write files on purpose; a helper that fails fails the test"
)]

mod common;

use std::os::unix::fs::{MetadataExt, symlink};
use std::path::Path;
use std::process::{Command, Output};

use common::TempDir;

/// Runs bitcoindtop with `args` and only the environment `vars`, with HOME in a scratch directory,
/// and returns what it printed and its exit status. The environment is cleared so the developer's
/// own settings, such as `BITCOINDTOP_DEBUG`, can't change the result or write into their home.
fn run_in(home: &Path, args: &[&str], vars: &[(&str, &str)]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_bitcoindtop"))
        .args(args)
        .env_clear()
        .env("HOME", home)
        .envs(vars.iter().copied())
        .output()
        .unwrap()
}

/// Runs bitcoindtop with `args` in an empty environment.
fn run(args: &[&str]) -> Output {
    let home = TempDir::new("home");
    run_in(home.path(), args, &[])
}

/// An RPC host outside this machine and the local network is refused before anything is sent,
/// unless the user allows it.
#[test]
fn remote_rpc_host_refused() {
    let out = run(&["--rpc-host", "203.0.113.9"]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("would travel unencrypted") && stderr.contains("--allow-remote-rpc"), "{stderr}");
    assert!(!stderr.contains("cannot connect"), "{stderr}");
}

/// `--version` prints the name and version on stdout and succeeds.
#[test]
fn version() {
    let out = run(&["--version"]);
    assert!(out.status.success());
    assert_eq!(String::from_utf8(out.stdout).unwrap(), format!("bitcoindtop {}\n", env!("CARGO_PKG_VERSION")));
    assert!(out.stderr.is_empty());
}

/// `--help` prints the usage on stdout and succeeds.
#[test]
fn help() {
    let out = run(&["--help"]);
    assert!(out.status.success());
    assert!(String::from_utf8(out.stdout).unwrap().contains("Usage: bitcoindtop [OPTIONS]"));
}

/// `--credits` prints the credits on stdout and succeeds, with no node and no configuration.
#[test]
fn credits() {
    let out = run(&["--credits"]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.starts_with("bitcoindtop: credits\n"), "{text}");
    assert!(text.contains("btcmonitor, by Alexander Falk") && text.contains("ratatui"), "{text}");
    assert!(out.stderr.is_empty());
}

/// An unknown option is reported on stderr with exit status 2.
#[test]
fn unknown_option() {
    let out = run(&["--frobnicate"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.starts_with("bitcoindtop: unknown option '--frobnicate'\n"));
}

/// With output redirected and no node to reach, the reason is reported and the exit status is 1:
/// no summary, and no silent success.
#[test]
fn no_node() {
    let out = run(&[]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8(out.stderr).unwrap().contains("127.0.0.1:8332"));
}

/// Logging is off by default: nothing is created anywhere.
#[test]
fn no_log_by_default() {
    let home = TempDir::new("nolog");
    let out = run_in(home.path(), &[], &[]);
    assert_eq!(out.status.code(), Some(1));
    assert!(!home.path().join(".local").exists());
}

/// `--debug` writes the startup record to the default file, private to the user.
#[test]
fn debug_writes_the_default_log() {
    let home = TempDir::new("debug");
    let out = run_in(home.path(), &["--debug"], &[]);
    assert_eq!(out.status.code(), Some(1));
    let dir = home.path().join(".local/state/bitcoindtop");
    let path = dir.join("bitcoindtop.log");
    let text = common::read(&path);
    let version = env!("CARGO_PKG_VERSION");
    assert!(text.contains(&format!(" INFO [main] bitcoindtop: bitcoindtop {version} (commit ")), "{text}");
    assert!(text.contains("log level debug"), "{text}");
    assert!(text.contains("RPC at 127.0.0.1:8332"), "{text}");
    assert_eq!(std::fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    assert_eq!(std::fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
}

/// With `--hide-addresses`, the log masks addresses from its first record: the node's RPC address too.
#[test]
fn hide_addresses_in_the_log() {
    let home = TempDir::new("hidden");
    let out = run_in(home.path(), &["--debug", "--hide-addresses"], &[]);
    assert_eq!(out.status.code(), Some(1));
    let text = common::read(&home.path().join(".local/state/bitcoindtop/bitcoindtop.log"));
    assert!(text.contains("RPC at (hidden)") && !text.contains("127.0.0.1"), "{text}");
}

/// The environment turns logging on too, and an unclear value is a usage error.
#[test]
fn environment() {
    let home = TempDir::new("env");
    let file = home.path().join("custom.log");
    let out = run_in(home.path(), &[], &[("BITCOINDTOP_LOG_FILE", file.to_str().unwrap())]);
    assert_eq!(out.status.code(), Some(1));
    assert!(common::read(&file).contains(" INFO [main] "));

    let out = run_in(home.path(), &[], &[("BITCOINDTOP_DEBUG", "maybe")]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8(out.stderr).unwrap().contains("BITCOINDTOP_DEBUG is 'maybe'"));
}

/// A log file replaced by a symlink is refused, and its target is left alone.
#[test]
fn refuses_a_symlinked_log() {
    let home = TempDir::new("symlink");
    let target = home.path().join("precious");
    std::fs::write(&target, "keep").unwrap();
    let link = home.path().join("x.log");
    symlink(&target, &link).unwrap();
    let out = run_in(home.path(), &["--log-file", link.to_str().unwrap()], &[]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8(out.stderr).unwrap().contains("is a symbolic link; refusing to follow it"));
    assert_eq!(common::read(&target), "keep");
}

/// `--demo` needs no node, no configuration and no network, and summarises the simulated node.
#[test]
fn demo_summary() {
    let out = run(&["--demo"]);
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.starts_with("bitcoindtop --demo: a simulated node"));
    for label in ["Chain", "Mempool", "Next block", "Network", "Last block"] {
        assert!(text.contains(label), "{label} missing:\n{text}");
    }
}
