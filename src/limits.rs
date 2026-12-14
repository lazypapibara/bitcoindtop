//! Every limit on outside input, in one place.
//!
//! Each constant bounds one thing bitcoindtop reads from outside: a network response, a file, a
//! terminal reply, a line of the node's log. Going over a limit is a logged error and the rest of the
//! program keeps working; it is never an unbounded read. The values are initial ones, checked against
//! real data from a node (the recorded fixtures, a full mempool) and kept with a wide margin.

use std::time::Duration;

/// One kibibyte, for readable sizes below.
const KIB: u64 = 1024;
/// One mebibyte, for readable sizes below.
const MIB: u64 = 1024 * KIB;

// --- HTTP (RPC and the price source) ---------------------------------------------------------------

/// The HTTP status line, such as `HTTP/1.1 200 OK`; real ones are a few dozen bytes.
pub const HTTP_STATUS_LINE_BYTES: u64 = KIB;
/// All response headers together; the node and mempool.space send well under 1 KiB.
pub const HTTP_HEADER_BYTES: u64 = 16 * KIB;
/// How many response headers are accepted.
pub const HTTP_HEADER_COUNT: usize = 64;
/// One chunk-size line of a chunked body: a hexadecimal size, optional extensions, CRLF.
pub const HTTP_CHUNK_SIZE_LINE_BYTES: u64 = 32;

/// The body of a price response: a small JSON object.
pub const PRICE_BODY_BYTES: u64 = MIB;
/// The body of an ordinary RPC response or batch: blocks with txids, statistics, peers, a few MiB at
/// most.
pub const RPC_BODY_BYTES: u64 = 8 * MIB;
/// The body of the startup batch, `getnetworkinfo` and `getblockchaininfo`, read into a generic JSON
/// tree to check the version before the shapes are known: real answers take a few KiB together.
pub const STARTUP_BODY_BYTES: u64 = 64 * KIB;
/// The body of `getpeerinfo` asked on its own: a real peer takes about 2.5 KB, so some 1,700 peers,
/// against 125 by default.
pub const PEERS_BODY_BYTES: u64 = 4 * MIB;
/// The body of `getblocktemplate`, which carries every transaction in hex. A block of 4,000,000
/// weight units is at most 4 MB serialised, 8 MB in hex, plus a few hundred bytes of JSON per
/// transaction: some 13 MB at worst, more than [`RPC_BODY_BYTES`].
pub const TEMPLATE_BODY_BYTES: u64 = IN_MEMORY_BYTES;

/// The most any input is read whole into memory, whatever limit a caller gives.
pub const IN_MEMORY_BYTES: u64 = 16 * MIB;

// --- Time ------------------------------------------------------------------------------------------

/// Connecting to the RPC host or to a price source on a loopback or private address.
pub const CONNECT_TIMEOUT_LOCAL: Duration = Duration::from_secs(5);
/// Connecting through Tor, where building a circuit can take a while.
pub const CONNECT_TIMEOUT_TOR: Duration = Duration::from_secs(30);
/// Waiting for an answer to a fast RPC call (blockchain, mempool and network summaries).
pub const READ_TIMEOUT_FAST: Duration = Duration::from_secs(5);
/// Waiting for an answer to a heavy RPC call (full mempool, block template) on a small host.
pub const READ_TIMEOUT_HEAVY: Duration = Duration::from_secs(60);
/// Waiting for an answer from the price source through Tor.
pub const READ_TIMEOUT_TOR: Duration = Duration::from_secs(30);
/// How many of the addresses a name resolves to are tried, each with its connect timeout.
pub const CONNECT_ADDRESSES: usize = 3;
/// How long a name's addresses are kept before it is looked up again: the RPC host is read every
/// couple of seconds, and a lookup can't be given a timeout.
pub const RESOLVE_KEEP: Duration = Duration::from_secs(300);
/// A whole RPC call, from connecting to the last byte: a heavy call's read timeout twice over.
/// The read timeouts above only bound each wait for the next bytes.
pub const REQUEST_DEADLINE_RPC: Duration = Duration::from_secs(120);
/// A whole price request through Tor: building the circuit, the SOCKS handshake and the answer.
pub const REQUEST_DEADLINE_TOR: Duration = Duration::from_secs(90);
/// A whole price request to a source on the local network.
pub const REQUEST_DEADLINE_LOCAL: Duration = Duration::from_secs(30);

// --- SOCKS5 ----------------------------------------------------------------------------------------

/// A host name sent to the Tor proxy; RFC 1928 stores its length in one byte.
pub const SOCKS_HOST_BYTES: usize = 255;

// --- Terminal --------------------------------------------------------------------------------------

/// All replies to the palette query together (OSC 4 for 16 colours, OSC 10 and 11); about 600 bytes
/// in practice.
pub const TERMINAL_REPLY_BYTES: u64 = 4 * KIB;

// --- The node's answers -----------------------------------------------------------------------------

/// The highest block height accepted from the node: 2^32, about 80,000 years of blocks. Anything
/// above is refused when it is read, so no calculation on heights can overflow.
pub const MAX_HEIGHT: u64 = 1 << 32;

// --- Files -----------------------------------------------------------------------------------------

/// `bitcoin.conf`; real ones are a few KiB.
pub const BITCOIN_CONF_BYTES: u64 = MIB;
/// One line of `bitcoin.conf`.
pub const BITCOIN_CONF_LINE_BYTES: usize = 4 * 1024;
/// The node's `.cookie` file: `__cookie__:` and 64 hexadecimal characters.
pub const COOKIE_BYTES: u64 = KIB;
/// bitcoindtop's own `config.toml`: a few dozen keys at most.
pub const CONFIG_BYTES: u64 = 64 * KIB;
/// A `.itermcolors` theme file; real ones are about 10–20 KiB.
pub const THEME_BYTES: u64 = MIB;
/// How deeply elements may nest in a theme file; a real one nests four deep (`plist`, `dict`, a
/// colour's `dict`, a component's `real`).
pub const THEME_XML_DEPTH: usize = 16;
/// How many files of the user's theme folder `--list-themes` and a theme lookup look at.
pub const THEME_FILES_LISTED: usize = 1000;
/// A file under `/proc` or `/sys` read for the system panel.
pub const PROC_FILE_BYTES: u64 = 64 * KIB;
/// `/proc/self/mountinfo`, which lists every mount: a few KiB, more with many containers.
pub const MOUNTINFO_BYTES: u64 = 256 * KIB;
/// How many filesystems the Node screen lists.
pub const MOUNTS_SHOWN: usize = 16;
/// How many processes are read from `/proc` for the Node screen; more are left out.
pub const PROCESSES_READ: usize = 4096;
/// How many of them, the busiest, are kept and listed.
pub const PROCESSES_KEPT: usize = 64;
/// The longest program path kept from a process's `cmdline`.
pub const COMMAND_BYTES: usize = 256;

// --- The node's log -------------------------------------------------------------------------

/// One line of `debug.log`; longer lines are cut at this length and marked as cut.
pub const NODE_LOG_LINE_BYTES: usize = 16 * 1024;
/// How much of `debug.log` is read in one poll; the rest waits for the next one.
pub const NODE_LOG_READ_BYTES: u64 = MIB;
/// How much of the end of `debug.log` is read at startup.
pub const NODE_LOG_TAIL_BYTES: u64 = MIB;
/// Lines of `debug.log` kept for the raw tail (`r` on the Events screen), newest last.
pub const NODE_LOG_LINES_KEPT: usize = 200;
/// How much of each of those lines is kept; the screen is narrower.
pub const NODE_LOG_LINE_KEPT_BYTES: usize = 1024;
/// How much of a log line `--hide-addresses` masks before it is cut to what is kept: twice
/// [`NODE_LOG_LINE_KEPT_BYTES`], so a hostile line of address fragments costs little.
pub const MASKED_BYTES: usize = 2 * NODE_LOG_LINE_KEPT_BYTES;
/// A path sent by the node, such as `getrpcinfo.logpath`; Linux's `PATH_MAX`.
pub const PATH_BYTES: usize = 4096;

// --- In memory -------------------------------------------------------------------------------------

/// Peers read from `getpeerinfo` at most; a longer answer is refused. Core accepts 125 connections
/// by default.
pub const PEERS_READ: usize = 4096;
/// Bans read from `listbanned` at most; a longer answer is refused. Only their count and the next
/// unban are kept.
pub const BANS_READ: usize = 100_000;
/// The longest address or subnet read, with its port: an onion or I2P name with a port is under 70.
pub const ADDRESS_BYTES: usize = 128;
/// The longest user agent read: Core's own limit.
pub const USER_AGENT_BYTES: usize = 256;
/// The longest name read for a network, connection type, transport, service, permission or message
/// type.
pub const NAME_BYTES: usize = 32;
/// The most names read in one list: 64 service flags at most.
pub const NAMES_READ: usize = 64;
/// The most blocks in flight read for one peer; Core asks a peer for 16 at most.
pub const IN_FLIGHT_READ: usize = 128;
/// The most message types read in one peer's byte counts; Core has about 40.
pub const MESSAGE_TYPES_READ: usize = 128;
/// The most warnings read in one answer of `getblockchaininfo` or `getnetworkinfo`; a node has a few
/// at most.
pub const WARNINGS_READ: usize = 16;
/// The longest warning read; Core's are a sentence or two.
pub const WARNING_BYTES: usize = 1024;
/// The most local addresses read from `getnetworkinfo`; a node has one per network it listens on.
pub const LOCAL_ADDRESSES_READ: usize = 64;
/// The most networks read from `getaddrmaninfo` or `getnetworkinfo`; Core has six.
pub const NETWORKS_READ: usize = 32;
/// The most chain tips read from `getchaintips`: one per stale block or header branch the node has
/// seen, a few hundred on a node that has run for years; some 150 bytes each.
pub const CHAIN_TIPS_READ: usize = 10_000;
/// The most points read from `getmempoolfeeratediagram`: one per chunk of the mempool, and a full
/// mempool of the default size holds a few hundred thousand transactions.
pub const DIAGRAM_POINTS_READ: usize = 500_000;
/// The most transactions read from `getblocktemplate`, and the most each depends on: a block of
/// 4,000,000 weight units holds under 17,000 of the smallest transactions, 240 units each.
pub const TEMPLATE_TXS_READ: usize = 20_000;
/// The longest coinbase input script read, in hexadecimal. Consensus allows 100 bytes, 200 digits;
/// a longer one is cut to that before the miner's name is looked for.
pub const COINBASE_HEX_BYTES: usize = 4096;
/// The most transactions read from `getprivatebroadcastinfo`.
pub const PRIVATE_TXS_READ: usize = 1000;

/// Events kept for the Events screen; older ones are dropped first.
pub const EVENTS_KEPT: usize = 1000;
/// The text an event keeps from the node, such as one of its warnings or a miner's name; longer
/// text is cut on a character boundary and marked with `…`.
pub const EVENT_TEXT_BYTES: usize = 256;
/// The node's warnings followed at once; past it, new ones are not reported until some clear.
pub const WARNINGS_TRACKED: usize = 16;
/// Log records of WARN and above kept for the in-app log screen.
pub const LOG_RECORDS_KEPT: usize = 500;
