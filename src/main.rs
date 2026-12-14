//! The `bitcoindtop` command.
//!
//! A thin layer over the library: it reads the command line, does what it asks and turns
//! the outcome into an exit code. It never calls `std::process::exit`, so whatever needs cleaning up
//! (the terminal, the log) is always cleaned up on the way out of `main`.

// No unsafe code; see `src/lib.rs`.
#![forbid(unsafe_code)]

use std::io::{self, IsTerminal, Write};
use std::panic::{self, AssertUnwindSafe};
use std::process::ExitCode;

use bitcoindtop::cli::{self, Command, Options};
use bitcoindtop::log::{self, Settings};
use bitcoindtop::net::addr;
use bitcoindtop::net::connector::{Connector, Endpoints};
use bitcoindtop::price::Route;
use bitcoindtop::rpc::Rpc;
use bitcoindtop::rpc::types::{GetBlockchainInfo, GetNetworkInfo};
use bitcoindtop::ui::{self, app::Status, theme};
use bitcoindtop::{node, rpc, sanitize};

/// The exit status for a command line that can't be accepted, as most command-line tools use.
const EXIT_USAGE: u8 = 2;
/// The exit status after a panic, the same Rust uses by default.
const EXIT_CRASH: u8 = 101;

/// Runs bitcoindtop with the process's arguments.
fn main() -> ExitCode {
    // First, so a panic at any later point restores the terminal and is reported.
    log::crash::install();
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    match cli::parse(args.clone()) {
        Ok(Command::Help) => emit(&mut io::stdout(), &cli::help(), ExitCode::SUCCESS),
        Ok(Command::Version) => emit(&mut io::stdout(), &cli::version(), ExitCode::SUCCESS),
        Ok(Command::Credits) => emit(&mut io::stdout(), cli::credits(), ExitCode::SUCCESS),
        Ok(Command::ListThemes) => {
            emit(&mut io::stdout(), &theme::load::listing(&|name| std::env::var_os(name)), ExitCode::SUCCESS)
        }
        Ok(Command::Run(options)) if options.no_config => run(&options, None),
        Ok(Command::Run(_)) => match bitcoindtop::config::load(&|name| std::env::var_os(name)) {
            Ok(None) => run_with(args, None),
            Ok(Some((path, mut from_file))) => {
                // The command line after the file, so it wins.
                from_file.extend(args);
                run_with(from_file, Some(path))
            }
            Err(error) => emit(&mut io::stderr(), &format!("bitcoindtop: {error}\n"), ExitCode::from(EXIT_USAGE)),
        },
        Err(error) => emit(
            &mut io::stderr(),
            &format!("bitcoindtop: {error}\nTry 'bitcoindtop --help'.\n"),
            ExitCode::from(EXIT_USAGE),
        ),
    }
}

/// Runs with `args`, the configuration file's options then the command line's, both already
/// checked; `config` is the file they came from.
fn run_with(args: Vec<std::ffi::OsString>, config: Option<std::path::PathBuf>) -> ExitCode {
    match cli::parse(args) {
        Ok(Command::Run(options)) => run(&options, config.as_deref()),
        // Each part was accepted alone, and options only ever replace one another.
        _ => emit(
            &mut io::stderr(),
            "bitcoindtop: the configuration file and the command line don't fit together\n",
            ExitCode::from(EXIT_USAGE),
        ),
    }
}

/// Starts logging if asked to, runs the dashboard and reports how it ended; `config` is the
/// configuration file read, if any.
fn run(options: &Options, config: Option<&std::path::Path>) -> ExitCode {
    let settings = match log::resolve(&options.log, |name| std::env::var_os(name)) {
        Ok(settings) => settings,
        Err(error) => return emit(&mut io::stderr(), &format!("bitcoindtop: {error}\n"), ExitCode::from(EXIT_USAGE)),
    };
    if options.hide_addresses {
        log::hide_addresses();
    }
    if let Some(settings) = &settings {
        if let Err(error) = log::init(settings) {
            return emit(&mut io::stderr(), &format!("bitcoindtop: {error}\n"), ExitCode::FAILURE);
        }
        log_startup(settings);
    }
    if let Some(path) = config {
        bitcoindtop::info!("configuration file {}", sanitize::for_message(&path.to_string_lossy()));
    }
    // No core dumps of a process that will hold RPC credentials, and no reading its memory from other
    // processes of the same user. Done before any credential is read.
    #[cfg(target_os = "linux")]
    if let Err(error) = rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable) {
        bitcoindtop::warn!("couldn't turn off core dumps: {error}");
    }
    // A theme that can't be used is reported, and the default takes its place.
    let source = match theme::load::resolve(options.theme.as_deref(), &|name| std::env::var_os(name)) {
        Ok(source) => source,
        Err(error) => {
            bitcoindtop::warn!("{error}; using the terminal's own colours");
            emit(
                &mut io::stderr(),
                &format!("bitcoindtop: {error}; using the terminal's own colours\n"),
                ExitCode::SUCCESS,
            );
            theme::Source::Terminal
        }
    };
    bitcoindtop::info!("theme {}", sanitize::for_message(source.name()));
    let setup = ui::Setup {
        term: options.term,
        theme: source,
        symbols: options.graph_symbol,
        interval: options.interval.unwrap_or(bitcoindtop::collector::DEFAULT_INTERVAL),
        screen: options.screen.unwrap_or_default(),
    };
    let code = if options.demo {
        // A panic ends up here, after the hook has restored the terminal and logged it.
        panic::catch_unwind(AssertUnwindSafe(|| demo(options, &setup))).unwrap_or(ExitCode::from(EXIT_CRASH))
    } else {
        let node = match node::settings::resolve(&options.rpc, |name| std::env::var_os(name)) {
            Ok(node) => node,
            Err(error) => {
                return emit(&mut io::stderr(), &format!("bitcoindtop: {error}\n"), ExitCode::from(EXIT_USAGE));
            }
        };
        panic::catch_unwind(AssertUnwindSafe(|| dashboard(options, node, &setup))).unwrap_or(ExitCode::from(EXIT_CRASH))
    };
    log::crash::restore();
    finish(code)
}

/// What running as `root` against the node at `endpoint` means for safety: the warnings to give, or
/// why bitcoindtop refuses to go on.
///
/// - Running as root gives a bug or an attacker far more than bitcoindtop needs.
/// - Credentials sent to a host outside this machine and the local network travel in clear,
///   so that takes the user's explicit consent, `allow_remote`.
/// - The cookie is only sent to a node on this machine, so a node elsewhere needs a password.
fn rpc_policy(
    endpoint: &addr::HostPort,
    has_password: bool,
    allow_remote: bool,
    root: bool,
) -> Result<Vec<String>, String> {
    let mut warnings = Vec::new();
    if root {
        warnings.push("running as root; run bitcoindtop as an ordinary user".to_owned());
    }
    if !addr::is_local_host(&endpoint.host) {
        if !allow_remote {
            return Err(format!(
                "the RPC host {endpoint} isn't on this machine or a local network address, and the RPC credentials \
                 would travel unencrypted; reach the node through an SSH tunnel on 127.0.0.1, give its local IP \
                 address, or run with --allow-remote-rpc"
            ));
        }
        warnings.push(format!(
            "the RPC host {endpoint} isn't a local address, so the RPC credentials travel unencrypted; consider an SSH tunnel"
        ));
    }
    if !has_password && !addr::is_loopback_host(&endpoint.host) {
        warnings.push(format!(
            "the RPC host {endpoint} isn't this machine and no password is set; the cookie is only used for a node \
             here, so give --rpc-user with BITCOIN_RPC_PASSWORD"
        ));
    }
    Ok(warnings)
}

/// Whether bitcoindtop runs on a terminal it can take over: otherwise it prints text.
fn interactive() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

/// Runs the full-screen dashboard; any notes are printed once it is closed, on the main screen.
fn full_screen<R: Rpc + Send + 'static>(
    setup: &ui::Setup,
    status: Status,
    notes: &[String],
    sources: ui::Sources<R>,
) -> ExitCode {
    let result = ui::run(setup, status, sources);
    log::crash::restore();
    for note in notes {
        emit(&mut io::stderr(), &format!("bitcoindtop: {}\n", sanitize::for_message(note)), ExitCode::SUCCESS);
    }
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            bitcoindtop::error!("terminal: {error}");
            emit(&mut io::stderr(), &format!("bitcoindtop: terminal: {error}\n"), ExitCode::FAILURE)
        }
    }
}

/// The simulated node, with no node, no configuration and no connection: the dashboard on a
/// terminal, a summary otherwise.
fn demo(options: &Options, setup: &ui::Setup) -> ExitCode {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    // The simulation's first block came three hours ago, so there is some history to show.
    let clock: rpc::sim::Clock = std::sync::Arc::new(|| {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
    });
    let node = rpc::sim::SimulatedNode::new(now.saturating_sub(3 * 3600), clock);
    if interactive() {
        bitcoindtop::info!("--demo: the dashboard of the simulated node");
        let status = match (node.request(&GetNetworkInfo), node.request(&GetBlockchainInfo)) {
            (Ok(network), Ok(chain)) => Status::of_node(network.version, &chain.chain),
            _ => Status::default(),
        };
        // The simulated node needs no network, and gets no price.
        let price = Route::Off(bitcoindtop::price::OffReason::Disabled);
        let sources = ui::Sources {
            rpc: node,
            datadir: None,
            price,
            currency: options.price.currency,
            hide_addresses: options.hide_addresses,
            node_log: None,
        };
        return full_screen(setup, status, &[], sources);
    }
    bitcoindtop::info!("--demo: summarising the simulated node");
    match bitcoindtop::demo::summary(&node, now, Some(options.price.currency)) {
        Ok(text) => {
            emit(&mut io::stdout(), &format!("bitcoindtop --demo: a simulated node\n\n{text}"), ExitCode::SUCCESS)
        }
        Err(error) => emit(&mut io::stderr(), &format!("bitcoindtop: {}\n", log::chain(&error)), ExitCode::FAILURE),
    }
}

/// Connects to the node, then runs the dashboard on a terminal, or reports what it found otherwise.
fn dashboard(options: &Options, node: node::settings::Settings, setup: &ui::Setup) -> ExitCode {
    let mut notes = Vec::new();
    for warning in &node.warnings {
        bitcoindtop::warn!("{warning}");
        notes.push(format!("warning: {warning}"));
    }
    let root = rustix::process::geteuid().is_root();
    match rpc_policy(&node.endpoint, node.password.is_some(), options.allow_remote_rpc, root) {
        Ok(warnings) => {
            for warning in warnings {
                bitcoindtop::warn!("{warning}");
                notes.push(format!("warning: {warning}"));
            }
        }
        Err(message) => {
            bitcoindtop::error!("{message}");
            return emit(
                &mut io::stderr(),
                &format!("bitcoindtop: {}\n", sanitize::for_message(&message)),
                ExitCode::from(EXIT_USAGE),
            );
        }
    }
    bitcoindtop::info!("node: {} RPC at {}, bitcoin.conf {}", node.network, node.endpoint, node.conf_path.display());
    let endpoint = node.endpoint.clone();
    let (network_dir, debug_log) = (node.network_dir.clone(), node.debug_log.clone());
    let connector = Connector::new(Endpoints { rpc: Some(endpoint.clone()), ..Endpoints::default() });
    let client = rpc::Client::new(
        connector,
        endpoint.to_string(),
        rpc::Auth { password: node.password, cookie: node.cookie, local: addr::is_loopback_host(&endpoint.host) },
    );
    let mut price = options.price.clone();
    let mut ui_status = Status::default();
    match rpc::info::check_node(&client) {
        Ok(status) => {
            ui_status = Status::of_node(status.version, &status.chain);
            bitcoindtop::info!("connected: {status}");
            notes.push(format!("connected to {status}"));
            match status.tor_proxy {
                Some(proxy) if price.tor_proxy.is_none() => {
                    if bitcoindtop::price::node_proxy_acceptable(&proxy, &endpoint.host) {
                        price.tor_proxy = Some(proxy);
                    } else {
                        let warning = format!(
                            "the node's Tor proxy {proxy} is neither local nor on the node's host, so it isn't used \
                             for the price; give one with --tor-proxy"
                        );
                        bitcoindtop::warn!("{warning}");
                        notes.push(format!("warning: {warning}"));
                    }
                }
                _ => {}
            }
        }
        Err(error) => {
            let message = log::chain(&error);
            bitcoindtop::error!("{message}");
            notes.push(message);
        }
    }
    // The price route is decided once the node's own Tor proxy is known; the collector that
    // fetches it arrives with the dashboard.
    let route = Route::from_options(&price);
    bitcoindtop::info!("{route}; currency {}", price.currency);
    notes.push(route.to_string());
    // Printed when the dashboard closes, or at once without one: under --hide-addresses, with the
    // proxy's, the price source's and the node's addresses masked as in the log.
    if options.hide_addresses {
        for note in &mut notes {
            *note = bitcoindtop::nodelog::mask(note);
        }
    }
    if interactive() {
        // Until the in-app log arrives, the footer counts the warnings and errors above.
        ui_status.alerts =
            notes.iter().filter(|note| note.starts_with("warning:")).count() + usize::from(ui_status.version.is_none());
        // The free disk space is the network data directory's, when the node is here.
        let local = addr::is_loopback_host(&endpoint.host);
        let datadir = local.then_some(network_dir);
        let sources = ui::Sources {
            rpc: client,
            datadir,
            price: route,
            currency: price.currency,
            hide_addresses: options.hide_addresses,
            // Its log too, where its data directory and bitcoin.conf put it, once the node confirms
            // it.
            node_log: debug_log.filter(|_| local),
        };
        return full_screen(setup, ui_status, &notes, sources);
    }
    for note in notes {
        emit(&mut io::stderr(), &format!("bitcoindtop: {}\n", sanitize::for_message(&note)), ExitCode::SUCCESS);
    }
    if ui_status.version.is_none() {
        // The node couldn't be asked, and the reason is above.
        return ExitCode::FAILURE;
    }
    bitcoindtop::info!("output isn't a terminal: summarising the node");
    match bitcoindtop::demo::summary(&client, bitcoindtop::time::now(), None) {
        Ok(text) => emit(&mut io::stdout(), &text, ExitCode::SUCCESS),
        Err(error) => emit(&mut io::stderr(), &format!("bitcoindtop: {}\n", log::chain(&error)), ExitCode::FAILURE),
    }
}

/// The first record of a session: what is running, where, and how the log is set up.
fn log_startup(settings: &Settings) {
    bitcoindtop::info!(
        "bitcoindtop {} (commit {}) on {} {}; log level {}, file {}",
        cli::VERSION,
        cli::COMMIT,
        std::env::consts::OS,
        std::env::consts::ARCH,
        settings.level,
        settings.path.display()
    );
}

/// Closes the log and reports, after the terminal is back, what the user needs to know: a log that
/// stopped working, and a crash with where to find its details.
fn finish(code: ExitCode) -> ExitCode {
    let mut code = code;
    if let Some(failure) = log::finish() {
        code =
            emit(&mut io::stderr(), &format!("bitcoindtop: {}\n", sanitize::for_message(&failure)), ExitCode::FAILURE);
    }
    if let Some(crash) = log::crash::crashed() {
        let details = match log::path() {
            Some(path) => format!("The details are in {}", sanitize::for_message(&path.to_string_lossy())),
            None => "Run it again with --debug to record the details in a log.".to_owned(),
        };
        let report = format!("bitcoindtop crashed: {}\n{details}\n", sanitize::for_message(crash));
        code = emit(&mut io::stderr(), &report, ExitCode::from(EXIT_CRASH));
    }
    code
}

/// Writes `text` to `out` and returns `code`, or a failure if the output can't be written.
///
/// A closed output, such as a pipe whose reader has already exited, is reported through the exit code rather
/// than by crashing as `println!` would. The write error itself is not shown: the output it would go to
/// is the one that just failed.
fn emit(out: &mut impl Write, text: &str, code: ExitCode) -> ExitCode {
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Ok(()) => code,
        Err(_) => ExitCode::FAILURE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The address `text` as a host and port.
    fn at(text: &str) -> addr::HostPort {
        addr::parse_host_port(text).unwrap_or_else(|error| panic!("{text}: {error}"))
    }

    /// The policy checks, each on its own: root, a remote host with and without consent, a node
    /// elsewhere without a password, and a local node with nothing to say.
    #[test]
    fn policy() {
        assert_eq!(rpc_policy(&at("127.0.0.1:8332"), false, false, false), Ok(Vec::new()));
        let root = rpc_policy(&at("127.0.0.1:8332"), false, false, true).unwrap_or_default();
        assert!(root.len() == 1 && root.iter().all(|w| w.contains("root")));
        assert!(
            rpc_policy(&at("203.0.113.7:8332"), true, false, false).is_err_and(|e| e.contains("--allow-remote-rpc"))
        );
        let remote = rpc_policy(&at("203.0.113.7:8332"), true, true, false).unwrap_or_default();
        assert!(remote.len() == 1 && remote.iter().all(|w| w.contains("unencrypted")));
        let lan = rpc_policy(&at("192.0.2.1:8332"), false, true, false).unwrap_or_default();
        assert!(lan.iter().any(|w| w.contains("no password")));
        assert_eq!(rpc_policy(&at("10.0.0.2:8332"), true, false, false), Ok(Vec::new()));
        // Carrier-grade NAT and link-local are shared with others: they need consent too.
        for shared in ["100.64.0.9:8332", "169.254.1.1:8332"] {
            assert!(rpc_policy(&at(shared), true, false, false).is_err(), "{shared}");
        }
        // This machine in its other spellings: no warning about the cookie.
        for this in ["localhost.:8332", "[::ffff:127.0.0.1]:8332"] {
            assert_eq!(rpc_policy(&at(this), false, false, false), Ok(Vec::new()), "{this}");
        }
    }
}
