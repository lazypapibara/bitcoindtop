//! Measures the Mempool screen's reads against a node: the mempool's
//! summary, the fee-rate diagram and the block template, each with its time, and the process's
//! peak memory around them. Read-only: allowlisted calls only.
//!
//! ```text
//! mempool [--network NAME] [--datadir PATH] [--conf PATH] [--rpc-host HOST] [--rpc-port PORT] [--rpc-user USER]
//! ```
//!
//! Finds the node as bitcoindtop does, but skips its checks on the RPC host (`rpc_policy` in
//! `main.rs`: the refusal of a remote host without `--allow-remote-rpc`, the warning for root): a
//! development tool, never installed, to run against a node on this machine or the local
//! network. The cookie is still sent only to this machine. Linux only for the memory
//! figures, read from `/proc`.

use std::io::{self, Write};
use std::process::ExitCode;
use std::time::Instant;

use bitcoindtop::cli::{self, Command};
use bitcoindtop::model::{fees, projected};
use bitcoindtop::net::connector::{Connector, Endpoints};
use bitcoindtop::node;
use bitcoindtop::rpc;
use bitcoindtop::rpc::types::Call;
use bitcoindtop::rpc::types::{GetBlockTemplate, GetMempoolFeeRateDiagram, GetMempoolInfo, Limited};

/// The process's peak resident memory so far, in KiB, from `/proc/self/status`.
fn peak_kib() -> Option<u64> {
    let status = bitcoindtop::io::read_file_to_string(std::path::Path::new("/proc/self/status"), 64 * 1024).ok()?;
    let line = status.lines().find(|line| line.starts_with("VmHWM:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// Measures and prints.
fn main() -> ExitCode {
    let Ok(Command::Run(options)) = cli::parse(std::env::args_os().skip(1)) else {
        return print("usage: mempool [--network NAME] [--datadir PATH] [--rpc-host HOST] [--rpc-port PORT]\n", 2);
    };
    let settings = match node::settings::resolve(&options.rpc, |name| std::env::var_os(name)) {
        Ok(settings) => settings,
        Err(error) => return print(&format!("mempool: {error}\n"), 2),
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

    let started = Instant::now();
    match client.request(&GetMempoolInfo) {
        Ok(info) => line(format!(
            "getmempoolinfo: {} tx, {} vbytes, {} bytes of memory, in {} ms",
            info.size,
            info.bytes,
            info.usage,
            started.elapsed().as_millis()
        )),
        Err(error) => return print(&format!("mempool: getmempoolinfo: {}\n", bitcoindtop::log::chain(&error)), 1),
    }

    let started = Instant::now();
    match client.request(&GetMempoolFeeRateDiagram) {
        Ok(Limited(diagram)) => line(format!(
            "getmempoolfeeratediagram: {} points, {} projected blocks, in {} ms",
            diagram.len(),
            projected::blocks(&diagram, 8).len(),
            started.elapsed().as_millis()
        )),
        Err(error) => line(format!("getmempoolfeeratediagram: {}", bitcoindtop::log::chain(&error))),
    }

    // The answer's size, against the limit for it: the template carries every transaction in hex.
    let started = Instant::now();
    match client.call("getblocktemplate", GetBlockTemplate.params()) {
        Ok(value) => line(format!(
            "getblocktemplate answer: about {} bytes of JSON (limit {}), in {} ms",
            value.to_string().len(),
            bitcoindtop::limits::TEMPLATE_BODY_BYTES,
            started.elapsed().as_millis()
        )),
        Err(error) => line(format!("getblocktemplate answer: {}", bitcoindtop::log::chain(&error))),
    }

    let started = Instant::now();
    match client.request(&GetBlockTemplate) {
        Ok(template) => {
            let projection = fees::project_from_template(&template);
            line(format!(
                "getblocktemplate: {} tx, {} vbytes in {} ms",
                projection.transactions.len(),
                projection.vbytes,
                started.elapsed().as_millis()
            ));
        }
        Err(error) => line(format!("getblocktemplate: {}", bitcoindtop::log::chain(&error))),
    }
    line(format!("peak memory at the end: {:?} KiB", peak_kib()));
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
