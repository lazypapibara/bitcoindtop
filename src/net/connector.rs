//! The only code that opens network connections.
//!
//! Callers don't give an address: they ask for a connection for a [`Purpose`], and the connector
//! knows the one endpoint configured for each: the node's RPC interface, the Tor SOCKS proxy, or a
//! price source on the local network. Any other destination simply can't be asked for. A local
//! price source must also *resolve* to a local address: a name that points outside is refused
//! and logged. `clippy.toml` keeps `TcpStream` and name lookups out of every other module, and the
//! rest of the program works on [`Stream`], so tests replace the network with in-memory fakes.

// Code reading outside input: no unchecked arithmetic.
#![deny(clippy::arithmetic_side_effects)]

use std::collections::HashMap;
use std::fmt;
use std::io::{self, Read, Write};
#[expect(clippy::disallowed_types, reason = "the connector is the one module that opens sockets")]
use std::net::TcpStream;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::addr::{self, Host, HostPort};
use crate::limits;

/// What a connection is for; each purpose has at most one configured endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Purpose {
    /// The node's JSON-RPC interface.
    Rpc,
    /// The Tor SOCKS proxy, through which onion services are reached.
    TorProxy,
    /// A price source on a loopback or private address.
    LocalPrice,
}

impl fmt::Display for Purpose {
    /// A short name for messages.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Rpc => "the node's RPC interface",
            Self::TorProxy => "the Tor proxy",
            Self::LocalPrice => "the local price source",
        })
    }
}

/// A connection the rest of the program can read, write and set a read timeout on.
pub trait Stream: Read + Write {
    /// How long a read may wait before failing; `None` waits forever, which bitcoindtop never asks for.
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;

    /// How long a write may wait before failing; `None` waits forever, which bitcoindtop never asks
    /// for.
    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;
}

#[expect(clippy::disallowed_types, reason = "the connector is the one module that opens sockets")]
impl Stream for TcpStream {
    /// Sets the socket's read timeout.
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        TcpStream::set_read_timeout(self, timeout)
    }

    /// Sets the socket's write timeout.
    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        TcpStream::set_write_timeout(self, timeout)
    }
}

/// Opens connections by purpose. The real one is [`Connector`]; tests use fakes.
pub trait Connect {
    /// The kind of connection it opens.
    type Stream: Stream;

    /// Opens a connection to the endpoint configured for `purpose`.
    fn connect(&self, purpose: Purpose) -> Result<Self::Stream, ConnectError>;
}

/// The endpoint configured for each purpose; `None` means that kind of connection is never made.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Endpoints {
    /// The node's RPC interface.
    pub rpc: Option<HostPort>,
    /// The Tor SOCKS proxy.
    pub tor_proxy: Option<HostPort>,
    /// A price source on the local network.
    pub local_price: Option<HostPort>,
}

/// The real connector: TCP connections to the configured endpoints, with timeouts.
pub struct Connector {
    /// Where each purpose may connect.
    endpoints: Endpoints,
    /// Each purpose's addresses as last resolved, and when, so a name isn't looked up on every call.
    resolved: Mutex<HashMap<Purpose, (Instant, Vec<SocketAddr>)>>,
}

impl Connector {
    /// A connector allowed to reach `endpoints` and nothing else.
    pub fn new(endpoints: Endpoints) -> Self {
        Self { endpoints, resolved: Mutex::new(HashMap::new()) }
    }

    /// The addresses `purpose` may connect to for `endpoint`: resolved at most once every
    /// [`limits::RESOLVE_KEEP`], and at most [`limits::CONNECT_ADDRESSES`] of them. Only allowed
    /// addresses are kept, so a refusal is looked up again on the next call, in case the name has
    /// been corrected.
    fn addresses(&self, purpose: Purpose, endpoint: &HostPort) -> Result<Vec<SocketAddr>, ConnectError> {
        if let Some((at, addresses)) = self.resolved.lock().unwrap_or_else(PoisonError::into_inner).get(&purpose)
            && at.elapsed() < limits::RESOLVE_KEEP
        {
            return Ok(addresses.clone());
        }
        // Looked up without the lock, which a lookup with no timeout could hold for long.
        let addresses = usable(purpose, endpoint, resolve(endpoint)?)?;
        self.resolved
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(purpose, (Instant::now(), addresses.clone()));
        Ok(addresses)
    }
}

impl Connect for Connector {
    #[expect(clippy::disallowed_types, reason = "the connector is the one module that opens sockets")]
    type Stream = TcpStream;

    /// Resolves the endpoint, checks every address against the purpose's rules and connects to the
    /// first one that answers, with the purpose's timeouts.
    #[expect(clippy::disallowed_types, reason = "the connector is the one module that opens sockets")]
    fn connect(&self, purpose: Purpose) -> Result<TcpStream, ConnectError> {
        let endpoint = match purpose {
            Purpose::Rpc => self.endpoints.rpc.as_ref(),
            Purpose::TorProxy => self.endpoints.tor_proxy.as_ref(),
            Purpose::LocalPrice => self.endpoints.local_price.as_ref(),
        }
        .ok_or(ConnectError::NotConfigured(purpose))?;
        let (connect_timeout, read_timeout) = timeouts(purpose);
        let addresses = self.addresses(purpose, endpoint)?;
        let mut last_error = None;
        for address in addresses {
            match open(address, connect_timeout, read_timeout) {
                Ok(stream) => return Ok(stream),
                Err(error) => last_error = Some(error),
            }
        }
        // Nothing answered: look the name up again next time, in case its address changed.
        self.resolved.lock().unwrap_or_else(PoisonError::into_inner).remove(&purpose);
        Err(ConnectError::Io { endpoint: endpoint.to_string(), error: last_error.unwrap_or_else(no_address) })
    }
}

/// The connect and read timeouts for `purpose`: short on the local network, long through Tor.
/// RPC calls that take longer set their own read timeout (`limits::READ_TIMEOUT_HEAVY`).
fn timeouts(purpose: Purpose) -> (Duration, Duration) {
    match purpose {
        Purpose::Rpc => (limits::CONNECT_TIMEOUT_LOCAL, limits::READ_TIMEOUT_FAST),
        Purpose::TorProxy => (limits::CONNECT_TIMEOUT_TOR, limits::READ_TIMEOUT_TOR),
        Purpose::LocalPrice => (limits::CONNECT_TIMEOUT_LOCAL, limits::READ_TIMEOUT_FAST),
    }
}

/// The addresses of `endpoint`: the address itself, or a lookup of its name. Names are looked up only
/// here, and only for endpoints on the local side; onion names never get here. `localhost` is
/// this machine's loopback addresses without a lookup: the cookie goes to it as to this machine, so a
/// resolver that answers otherwise, such as one without `localhost` in its hosts file, can't receive
/// it.
#[expect(clippy::disallowed_methods, reason = "the connector is the one module that resolves names")]
fn resolve(endpoint: &HostPort) -> Result<Vec<SocketAddr>, ConnectError> {
    match &endpoint.host {
        Host::Ip(ip) => Ok(vec![SocketAddr::new(*ip, endpoint.port)]),
        Host::Name(name) if addr::is_onion(name) => Err(ConnectError::Refused {
            endpoint: endpoint.to_string(),
            reason: "is an onion address, reachable only through the Tor proxy",
        }),
        Host::Name(name) if name.eq_ignore_ascii_case("localhost") => Ok(vec![
            SocketAddr::new(Ipv4Addr::LOCALHOST.into(), endpoint.port),
            SocketAddr::new(Ipv6Addr::LOCALHOST.into(), endpoint.port),
        ]),
        Host::Name(name) => (name.as_str(), endpoint.port)
            .to_socket_addrs()
            .map(Iterator::collect)
            .map_err(|error| ConnectError::Io { endpoint: endpoint.to_string(), error }),
    }
}

/// The addresses `purpose` may connect to: a local price source only to local addresses. Refusals
/// are logged, since they mean a name points somewhere it shouldn't.
fn allowed_addresses(
    purpose: Purpose,
    endpoint: &HostPort,
    addresses: Vec<SocketAddr>,
) -> Result<Vec<SocketAddr>, ConnectError> {
    if purpose != Purpose::LocalPrice {
        return Ok(addresses);
    }
    let (local, outside): (Vec<_>, Vec<_>) = addresses.into_iter().partition(|a| addr::is_local(a.ip()));
    for address in &outside {
        crate::warn!("refused to connect to {address} for {purpose} ({endpoint}): not a local address");
    }
    if local.is_empty() {
        return Err(ConnectError::Refused {
            endpoint: endpoint.to_string(),
            reason: "doesn't resolve to a local address",
        });
    }
    Ok(local)
}

/// The first [`limits::CONNECT_ADDRESSES`] of the addresses `purpose` may connect to among
/// `resolved`: filtered first, so a local address after several others isn't cut off.
fn usable(purpose: Purpose, endpoint: &HostPort, resolved: Vec<SocketAddr>) -> Result<Vec<SocketAddr>, ConnectError> {
    let mut addresses = allowed_addresses(purpose, endpoint, resolved)?;
    addresses.truncate(limits::CONNECT_ADDRESSES);
    Ok(addresses)
}

/// Connects to `address` and sets the timeouts.
#[expect(
    clippy::disallowed_types,
    clippy::disallowed_methods,
    reason = "the connector is the one module that opens sockets"
)]
fn open(address: SocketAddr, connect_timeout: Duration, read_timeout: Duration) -> io::Result<TcpStream> {
    let stream = TcpStream::connect_timeout(&address, connect_timeout)?;
    stream.set_read_timeout(Some(read_timeout))?;
    stream.set_write_timeout(Some(read_timeout))?;
    Ok(stream)
}

/// The error for a name that resolved to no address at all.
fn no_address() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "the name resolved to no address")
}

/// Why a connection wasn't made.
#[derive(Debug)]
pub enum ConnectError {
    /// Nothing is configured for this purpose.
    NotConfigured(Purpose),
    /// The endpoint breaks a rule of its purpose.
    Refused {
        /// The endpoint, as `host:port`.
        endpoint: String,
        /// Which rule.
        reason: &'static str,
    },
    /// The lookup or the connection failed.
    Io {
        /// The endpoint, as `host:port`.
        endpoint: String,
        /// The operating system's error.
        error: io::Error,
    },
}

impl fmt::Display for ConnectError {
    /// One line naming the endpoint and the problem.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotConfigured(purpose) => write!(f, "no address is configured for {purpose}"),
            Self::Refused { endpoint, reason } => write!(f, "refused to connect to {endpoint}: it {reason}"),
            Self::Io { endpoint, error } => write!(f, "can't connect to {endpoint}: {error}"),
        }
    }
}

impl std::error::Error for ConnectError {
    /// The operating system's error, if that was the cause.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { error, .. } => Some(error),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::disallowed_types, reason = "the tests listen on loopback to be connected to")]

    use std::net::TcpListener;

    use super::*;
    use crate::net::addr::parse_host_port;

    /// Only configured purposes connect, and to the configured endpoint.
    #[test]
    fn connects_only_where_configured() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let connector = Connector::new(Endpoints {
            local_price: Some(parse_host_port(&format!("127.0.0.1:{port}")).unwrap()),
            ..Endpoints::default()
        });
        let stream = connector.connect(Purpose::LocalPrice).unwrap();
        assert_eq!(stream.peer_addr().unwrap().port(), port);
        assert!(matches!(connector.connect(Purpose::Rpc), Err(ConnectError::NotConfigured(Purpose::Rpc))));
        assert!(matches!(connector.connect(Purpose::TorProxy), Err(ConnectError::NotConfigured(_))));
    }

    /// `localhost` is the loopback addresses, never a lookup.
    #[test]
    fn localhost_is_loopback() {
        for name in ["localhost", "LOCALHOST"] {
            let addresses = resolve(&parse_host_port(&format!("{name}:8332")).unwrap()).unwrap();
            assert_eq!(addresses, ["127.0.0.1:8332".parse().unwrap(), "[::1]:8332".parse().unwrap()]);
        }
    }

    /// A local price source on a public address is refused before any connection is attempted.
    #[test]
    fn local_price_must_be_local() {
        let connector = Connector::new(Endpoints {
            local_price: Some(parse_host_port("203.0.113.7:80").unwrap()),
            ..Endpoints::default()
        });
        let error = connector.connect(Purpose::LocalPrice).err().unwrap();
        assert!(matches!(error, ConnectError::Refused { .. }), "{error}");
        assert!(error.to_string().contains("doesn't resolve to a local address"));
        // Nothing refused is kept: the name is looked up again next time.
        assert!(connector.resolved.lock().unwrap().is_empty());
    }

    /// Addresses are filtered before they are cut to the few tried: a local one after several
    /// public ones is still tried.
    #[test]
    fn filtered_before_cut() {
        let endpoint = parse_host_port("prices.lan:80").unwrap();
        let mut resolved: Vec<SocketAddr> =
            (1..=limits::CONNECT_ADDRESSES + 2).map(|n| format!("203.0.113.{n}:80").parse().unwrap()).collect();
        let private: SocketAddr = "10.0.0.5:80".parse().unwrap();
        resolved.push(private);
        assert_eq!(usable(Purpose::LocalPrice, &endpoint, resolved.clone()).unwrap(), vec![private]);
        assert_eq!(usable(Purpose::Rpc, &endpoint, resolved).unwrap().len(), limits::CONNECT_ADDRESSES);
    }

    /// Onion names are never looked up locally.
    #[test]
    fn onion_names_are_not_resolved() {
        let onion = "mempoolhqx4isw62xs7abwphsq7ldayuidyx2v2oethdhhj6mlo2r6ad.onion:80";
        let connector =
            Connector::new(Endpoints { rpc: Some(parse_host_port(onion).unwrap()), ..Endpoints::default() });
        let error = connector.connect(Purpose::Rpc).err().unwrap();
        assert!(error.to_string().contains("reachable only through the Tor proxy"), "{error}");
    }
}
