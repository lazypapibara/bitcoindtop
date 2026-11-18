//! Measures the Blocks screen's reads against a node: the 144 recent
//! blocks read as the collector reads them, `getblockstats` and `getblock` in batches, each
//! batch with its time, and the process's peak memory around them. Read-only: allowlisted calls only.
//!
//! ```text
//! blocks [--network NAME] [--datadir PATH] [--conf PATH] [--rpc-host HOST] [--rpc-port PORT] [--rpc-user USER]
//! ```
//!
//! Finds the node as bitcoindtop does, but skips its checks on the RPC host (`rpc_policy` in
//! `main.rs`): a development tool, never installed, to run against a node on this machine or
//! the local network. The cookie is still sent only to this machine. Linux only for the memory
//! figures, read from `/proc`.

use std::io::{self, Write};
use std::process::ExitCode;
use std::time::Instant;

use bitcoindtop::cli::{self, Command};
use bitcoindtop::model::blocks;
use bitcoindtop::net::connector::{Connector, Endpoints};
use bitcoindtop::node;
use bitcoindtop::rpc;
use bitcoindtop::rpc::types::{GetBlock, GetBlockStats, GetBlockchainInfo};

/// The process's peak resident memory so far, in KiB, from `/proc/self/status`.
fn peak_kib() -> Option<u64> {
    let status = bitcoindtop::io::read_file_to_string(std::path::Path::new("/proc/self/status"), 64 * 1024).ok()?;
    let line = status.lines().find(|line| line.starts_with("VmHWM:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// Measures and prints.
fn main() -> ExitCode {
    let Ok(Command::Run(options)) = cli::parse(std::env::args_os().skip(1)) else {
        return print("usage: blocks [--network NAME] [--datadir PATH] [--rpc-host HOST] [--rpc-port PORT]\n", 2);
    };
    let settings = match node::settings::resolve(&options.rpc, |name| std::env::var_os(name)) {
        Ok(settings) => settings,
        Err(error) => return print(&format!("blocks: {error}\n"), 2),
    };
    let endpoint = settings.endpoint.clone();
    let connector = Connector::new(Endpoints { rpc: Some(endpoint.clone()), ..Endpoints::default() });
    let local = matches!(&endpoint.host, bitcoindtop::net::addr::Host::Ip(ip) if ip.is_loopback())
        || matches!(&endpoint.host, bitcoindtop::net::addr::Host::Name(name) if name == "localhost");
    let auth = rpc::Auth { password: settings.password, cookie: settings.cookie, local };
    let client = rpc::Client::new(connector, endpoint.to_string(), auth);
    let mut out = String::new();
    let mut line = |text: String| {
        out.push_str(&text);
        out.push('\n');
    };
    line(format!("peak memory at start: {:?} KiB", peak_kib()));
    let tip = match client.request(&GetBlockchainInfo) {
        Ok(chain) => chain.blocks,
        Err(error) => return print(&format!("blocks: getblockchaininfo: {}\n", bitcoindtop::log::chain(&error)), 1),
    };
    let started = Instant::now();
    let mut read = 0;
    let heights: Vec<u64> = (0..blocks::RECENT as u64).filter_map(|i| tip.checked_sub(i)).collect();
    let size = std::env::var("BLOCKS_BATCH").ok().and_then(|s| s.parse().ok()).unwrap_or(12_usize).max(1);
    for batch in heights.chunks(size) {
        let start = Instant::now();
        let calls: Vec<GetBlockStats> = batch.iter().map(|&height| GetBlockStats { height }).collect();
        let stats = match client.request_batch(&calls) {
            Ok(stats) => stats.into_iter().filter_map(Result::ok).collect::<Vec<_>>(),
            Err(error) => return print(&format!("blocks: getblockstats: {}\n", bitcoindtop::log::chain(&error)), 1),
        };
        let stats_ms = start.elapsed().as_millis();
        let calls: Vec<GetBlock> = stats.iter().map(|s| GetBlock { hash: s.blockhash.clone() }).collect();
        let start = Instant::now();
        let found = match client.request_batch(&calls) {
            Ok(found) => found.iter().filter(|b| b.is_ok()).count(),
            Err(error) => return print(&format!("blocks: getblock: {}\n", bitcoindtop::log::chain(&error)), 1),
        };
        read += found;
        line(format!(
            "batch of {}: getblockstats {} in {stats_ms} ms, getblock {found} in {} ms",
            batch.len(),
            stats.len(),
            start.elapsed().as_millis()
        ));
    }
    line(format!("{read} blocks in {} ms; peak memory {:?} KiB", started.elapsed().as_millis(), peak_kib()));
    print(&out, 0)
}

/// Writes `text` to stdout and returns `code`.
fn print(text: &str, code: u8) -> ExitCode {
    let mut stdout = io::stdout();
    match stdout.write_all(text.as_bytes()).and_then(|()| stdout.flush()) {
        Ok(()) => ExitCode::from(code),
        Err(_) => ExitCode::FAILURE,
    }
}
