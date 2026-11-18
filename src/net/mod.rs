//! Everything that talks to the network.
//!
//! - [`connector`]: the only code that opens connections, each for a fixed purpose.
//! - [`http`]: a minimal HTTP/1.1 client with every size bounded.
//! - [`socks`]: a SOCKS5 client that sends names to the Tor proxy unresolved.
//! - [`addr`]: hosts, ports, onion names and which addresses are local.
//!
//! bitcoindtop never listens and never makes a connection outside these rules.

pub mod addr;
pub mod connector;
pub mod deadline;
pub mod http;
pub mod socks;
