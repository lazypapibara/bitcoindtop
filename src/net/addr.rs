//! Hosts, ports and which addresses count as local.
//!
//! An address is *local* when traffic to it stays on this machine or the local network: loopback,
//! the private IPv4 ranges, IPv6 link-local and unique local addresses. Some ranges are left out
//! though they look local: the shared range of carrier-grade NAT, 100.64.0.0/10, which an internet
//! provider shares among its customers and overlay networks such as Tailscale reuse; link-local
//! 169.254.0.0/16, where cloud hosts answer with their metadata services; and fd00:ec2::/32 and
//! fd20:ce::/32, where AWS and Google Cloud answer with theirs over IPv6. A price source must be
//! local or an onion service; an RPC host that isn't local needs `--allow-remote-rpc`, since
//! its credentials would cross other networks unencrypted.
//!
//! A host name's final dot, as in `localhost.`, is dropped when it is read, so a name has one form
//! wherever it is compared.

// Code reading outside input: no unchecked arithmetic.
#![deny(clippy::arithmetic_side_effects)]

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::sanitize;

/// A host as given by the user: an IP address or a name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Host {
    /// An IPv4 or IPv6 address.
    Ip(IpAddr),
    /// A host name, checked to contain only letters, digits, hyphens and dots.
    Name(String),
}

impl fmt::Display for Host {
    /// The host as it would be written in a URL: IPv6 addresses in brackets.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ip(IpAddr::V6(ip)) => write!(f, "[{ip}]"),
            Self::Ip(ip) => write!(f, "{ip}"),
            Self::Name(name) => f.write_str(name),
        }
    }
}

/// A host and a port, such as `127.0.0.1:9050`, `[::1]:9050` or `localhost:9050`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostPort {
    /// The host.
    pub host: Host,
    /// The port.
    pub port: u16,
}

impl fmt::Display for HostPort {
    /// `host:port`, with IPv6 addresses in brackets.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.host, self.port)
    }
}

/// Why a host or `host:port` was rejected.
#[derive(Debug, PartialEq, Eq)]
pub struct AddrError {
    /// What was given.
    pub given: String,
    /// What is wrong with it.
    pub problem: &'static str,
}

impl fmt::Display for AddrError {
    /// The value, with control characters made visible, and the problem.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "'{}' {}", sanitize::for_message(&self.given), self.problem)
    }
}

impl std::error::Error for AddrError {}

/// Reads `host:port`; the port is required. IPv6 addresses go in brackets.
pub fn parse_host_port(text: &str) -> Result<HostPort, AddrError> {
    let error = |problem| AddrError { given: text.to_owned(), problem };
    let (host, port) = if let Some(rest) = text.strip_prefix('[') {
        let (ip, port) = rest.split_once("]:").ok_or_else(|| error("is not host:port"))?;
        let ip: Ipv6Addr = ip.parse().map_err(|_| error("has an invalid IPv6 address"))?;
        (Host::Ip(IpAddr::V6(ip)), port)
    } else {
        let (host, port) = text.rsplit_once(':').ok_or_else(|| error("is not host:port"))?;
        (parse_host(host).map_err(|e| error(e.problem))?, port)
    };
    let port: u16 = port.parse().map_err(|_| error("has an invalid port"))?;
    if port == 0 {
        return Err(error("has port 0"));
    }
    Ok(HostPort { host, port })
}

/// Reads a host without a port: an IPv4 address, or a host name. IPv6 addresses come only in brackets,
/// through [`parse_host_port`] or a URL.
pub fn parse_host(text: &str) -> Result<Host, AddrError> {
    if let Ok(ip) = text.parse::<Ipv4Addr>() {
        return Ok(Host::Ip(IpAddr::V4(ip)));
    }
    if is_valid_name(text) {
        let name = text.strip_suffix('.').unwrap_or(text);
        return Ok(Host::Name(name.to_ascii_lowercase()));
    }
    Err(AddrError { given: text.to_owned(), problem: "is not an IP address or a host name" })
}

/// Whether `name` is a syntactically valid host name: dot-separated labels of letters, digits and
/// hyphens, each 1–63 characters and not starting or ending with a hyphen, 253 characters at most.
pub fn is_valid_name(name: &str) -> bool {
    let name = name.strip_suffix('.').unwrap_or(name);
    !name.is_empty()
        && name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// Whether `name` is a version 3 onion service address: 56 base32 characters and `.onion`, with or
/// without a final dot. Version 2 addresses have been retired by Tor and are refused.
pub fn is_onion(name: &str) -> bool {
    let name = name.strip_suffix('.').unwrap_or(name);
    let Some(label) = name.to_ascii_lowercase().strip_suffix(".onion").map(str::to_owned) else {
        return false;
    };
    label.len() == 56 && label.bytes().all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
}

/// The first two groups of the unique local /32 prefixes where cloud hosts answer with their own
/// services, the metadata among them: AWS's fd00:ec2::/32 and Google Cloud's fd20:ce::/32.
const CLOUD_ULA: [(u16, u16); 2] = [(0xfd00, 0x0ec2), (0xfd20, 0x00ce)];

/// Whether traffic to `ip` stays on this machine or the local network (see the module comment).
pub fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_local_v4(ip),
        IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
            Some(v4) => is_local_v4(v4),
            None => {
                let [first, second, ..] = ip.segments();
                ip.is_loopback()
                    // Unique local, fc00::/7, but for the cloud services' fd00:ec2::/32 (AWS's
                    // metadata, DNS and clock) and fd20:ce::/32 (Google Cloud's metadata): a local
                    // network's prefix, chosen at random, is almost never one of them.
                    || (first & 0xfe00 == 0xfc00 && !CLOUD_ULA.contains(&(first, second)))
                    // Link-local, fe80::/10, kept though IPv4's 169.254.0.0/16 isn't: the cloud
                    // metadata services that answer there have no address in it, and a host on
                    // the local network may have no other.
                    || first & 0xffc0 == 0xfe80
            }
        },
    }
}

/// [`is_local`] for IPv4: loopback and the private ranges, not the shared or link-local ones.
fn is_local_v4(ip: Ipv4Addr) -> bool {
    ip.is_loopback() || ip.is_private()
}

/// Whether `host` is local: a local IP address, or the name `localhost`. Other names would need a
/// lookup to know, so they don't count.
pub fn is_local_host(host: &Host) -> bool {
    match host {
        Host::Ip(ip) => is_local(*ip),
        Host::Name(name) => name == "localhost",
    }
}

/// Whether `host` is this machine: a loopback address, IPv4 too when written as IPv6
/// (`::ffff:127.0.0.1`), or the name `localhost`.
pub fn is_loopback_host(host: &Host) -> bool {
    match host {
        Host::Ip(IpAddr::V4(ip)) => ip.is_loopback(),
        Host::Ip(IpAddr::V6(ip)) => ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback()),
        Host::Name(name) => name == "localhost",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `host:port` in its three forms, and what is refused.
    #[test]
    fn host_port() {
        assert_eq!(
            parse_host_port("127.0.0.1:9050"),
            Ok(HostPort { host: Host::Ip("127.0.0.1".parse().unwrap()), port: 9050 })
        );
        assert_eq!(parse_host_port("[::1]:9050").unwrap().to_string(), "[::1]:9050");
        assert_eq!(parse_host_port("LocalHost:9050").unwrap().host, Host::Name("localhost".into()));
        for bad in
            ["127.0.0.1", "127.0.0.1:", "127.0.0.1:0", "127.0.0.1:65536", "::1:9050", "[::1]9050", "a b:1", ":80"]
        {
            assert!(parse_host_port(bad).is_err(), "{bad} accepted");
        }
    }

    /// Host names follow the usual rules.
    #[test]
    fn names() {
        for good in ["localhost", "node.lan", "a-b.example.", "x"] {
            assert!(is_valid_name(good), "{good}");
        }
        for bad in ["", "-a.lan", "a-.lan", "a..b", "a_b", "é.lan", &"a".repeat(64), "a b"] {
            assert!(!is_valid_name(bad), "{bad}");
        }
    }

    /// Only version 3 onion addresses are accepted.
    #[test]
    fn onions() {
        assert!(is_onion("mempoolhqx4isw62xs7abwphsq7ldayuidyx2v2oethdhhj6mlo2r6ad.onion"));
        assert!(is_onion("MEMPOOLHQX4ISW62XS7ABWPHSQ7LDAYUIDYX2V2OETHDHHJ6MLO2R6AD.ONION"));
        assert!(!is_onion("expyuzz4wqqyqhjn.onion"));
        assert!(!is_onion("mempoolhqx4isw62xs7abwphsq7ldayuidyx2v2oethdhhj6mlo2r6a1.onion"));
        assert!(!is_onion("example.com"));
    }

    /// Which addresses are local.
    #[test]
    fn local_addresses() {
        for local in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.0.1",
            "::1",
            "fd12:3456::1",
            "fd00:ec3::1",
            "fd01:ec2::1",
            "fd20:cf::1",
            "fd21:ce::1",
            "fe80::1",
            "::ffff:10.0.0.1",
        ] {
            assert!(is_local(local.parse().unwrap()), "{local}");
        }
        // Carrier-grade NAT, IPv4 link-local and the IPv6 prefixes of AWS's and Google Cloud's
        // services, where cloud metadata services answer, are not.
        for public in [
            "203.0.113.5",
            "198.51.100.1",
            "172.32.0.1",
            "100.128.0.1",
            "8.8.8.8",
            "2001:db8::1",
            "::ffff:203.0.113.5",
            "100.64.0.1",
            "100.127.255.254",
            "169.254.169.254",
            "fd00:ec2::254",
            "fd00:ec2::123",
            "fd00:ec2:ffff::1",
            "fd20:ce::254",
            "fd20:ce:1::1",
            "::ffff:100.64.0.1",
        ] {
            assert!(!is_local(public.parse().unwrap()), "{public}");
        }
        assert!(is_local_host(&Host::Name("localhost".into())));
        assert!(!is_local_host(&Host::Name("node.lan".into())));
    }

    /// A final dot is dropped when a name is read, so `localhost.` is `localhost` everywhere; an
    /// onion name keeps being one with it.
    #[test]
    fn final_dot() {
        assert_eq!(parse_host("localhost."), Ok(Host::Name("localhost".into())));
        assert_eq!(parse_host("LocalHost.").map(|host| is_local_host(&host)), Ok(true));
        assert_eq!(parse_host_port("localhost.:8332").unwrap().to_string(), "localhost:8332");
        assert!(parse_host(".").is_err() && parse_host("a..").is_err());
        let onion = "mempoolhqx4isw62xs7abwphsq7ldayuidyx2v2oethdhhj6mlo2r6ad.onion";
        assert!(is_onion(&format!("{onion}.")));
        assert_eq!(parse_host(&format!("{onion}.")), Ok(Host::Name(onion.into())));
    }

    /// This machine: loopback in each form, and `localhost`.
    #[test]
    fn loopback_hosts() {
        for this in ["127.0.0.1", "127.1.2.3", "::1", "::ffff:127.0.0.1"] {
            assert!(is_loopback_host(&Host::Ip(this.parse().unwrap())), "{this}");
        }
        assert!(is_loopback_host(&parse_host("localhost.").unwrap()));
        for other in ["10.0.0.1", "::ffff:10.0.0.1", "fe80::1"] {
            assert!(!is_loopback_host(&Host::Ip(other.parse().unwrap())), "{other}");
        }
        assert!(!is_loopback_host(&Host::Name("node.lan".into())));
    }
}
