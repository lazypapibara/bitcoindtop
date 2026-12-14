//! The BTC price, fetched privately.
//!
//! The price comes either from mempool.space's onion service through the Tor proxy, or from the
//! user's own mempool instance on the local network or behind an onion address (`--price-url`).
//! There is never a fallback to the clear web: with no Tor proxy and no local source, the price is
//! off and the reason is shown. Requests carry nothing that identifies the installation, and
//! the Tor circuit is bitcoindtop's own through random SOCKS credentials.
//!
//! This module decides the [`Route`] from the options, fetches and checks the prices, and keeps the
//! last good price with its age. Running the fetch every few minutes in the background is the
//! collector's job, using [`next_refresh`] for the spacing.

// Code reading outside input: no unchecked arithmetic.
#![deny(clippy::arithmetic_side_effects)]

use std::fmt;
use std::io::BufReader;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use crate::limits;
use crate::net::addr::{self, Host, HostPort};
use crate::net::connector::{Connect, ConnectError, Endpoints, Purpose};
use crate::net::deadline::Deadline;
use crate::net::http::{self, HttpError, Method, Request};
use crate::net::socks::{self, Credentials, SocksError};
use crate::sanitize;

/// mempool.space's onion service, as published in mempool's own configuration
/// (`backend/src/config.ts`, `MEMPOOL_ONION`).
pub const MEMPOOL_ONION: &str = "mempoolhqx4isw62xs7abwphsq7ldayuidyx2v2oethdhhj6mlo2r6ad.onion";

/// The API path that returns the price in every currency.
const PRICES_PATH: &str = "/api/v1/prices";

/// How often the price is fetched, before the random spread, in milliseconds.
const REFRESH_MS: u64 = 300_000;

/// How often the price is fetched, before the random spread.
pub const REFRESH: Duration = Duration::from_millis(REFRESH_MS);

/// The currencies the source quotes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Currency {
    /// US dollar, the default.
    #[default]
    Usd,
    /// Euro.
    Eur,
    /// Pound sterling.
    Gbp,
    /// Canadian dollar.
    Cad,
    /// Swiss franc.
    Chf,
    /// Australian dollar.
    Aud,
    /// Japanese yen.
    Jpy,
}

impl Currency {
    /// Every currency, in the source's order.
    pub const ALL: [Self; 7] = [Self::Usd, Self::Eur, Self::Gbp, Self::Cad, Self::Chf, Self::Aud, Self::Jpy];

    /// The ISO 4217 code, as the source names it.
    pub fn code(self) -> &'static str {
        match self {
            Self::Usd => "USD",
            Self::Eur => "EUR",
            Self::Gbp => "GBP",
            Self::Cad => "CAD",
            Self::Chf => "CHF",
            Self::Aud => "AUD",
            Self::Jpy => "JPY",
        }
    }

    /// The currency with code `code`, in any case; `None` for one the source doesn't quote.
    pub fn parse(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|currency| currency.code().eq_ignore_ascii_case(code))
    }
}

impl fmt::Display for Currency {
    /// The ISO code.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// The price options from the command line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// `--no-price`.
    pub disabled: bool,
    /// `--tor-proxy`: the Tor SOCKS proxy. It can also come from the node.
    pub tor_proxy: Option<HostPort>,
    /// `--price-url`: the user's own source.
    pub url: Option<PriceUrl>,
    /// `--currency`, USD by default.
    pub currency: Currency,
}

impl Default for Options {
    /// The price from mempool.space in US dollars, if a Tor proxy is known.
    fn default() -> Self {
        Self { disabled: false, tor_proxy: None, url: None, currency: Currency::Usd }
    }
}

/// A self-hosted price source given with `--price-url`: `http://` on a loopback, private or onion
/// address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PriceUrl {
    /// The host.
    pub host: Host,
    /// The port, 80 if not given.
    pub port: u16,
    /// The full path of the prices endpoint.
    pub path: String,
}

/// Reads a `--price-url`. Accepts `http://` URLs whose host is a loopback or private address,
/// `localhost` or a version 3 onion address, with an optional port and base path; the prices path is
/// added unless the URL already ends with it. Refuses anything else, including user names, queries
/// and fragments, with the reason.
pub fn parse_price_url(text: &str) -> Result<PriceUrl, &'static str> {
    let scheme = text.get(..7).filter(|s| s.eq_ignore_ascii_case("http://")).ok_or("must start with http://")?;
    let rest = text.get(scheme.len()..).unwrap_or_default();
    if rest.contains(['@', '?', '#']) || !rest.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("may not contain a user name, a query, a fragment, spaces or control characters");
    }
    let (authority, path) = rest.find('/').map_or((rest, ""), |slash| rest.split_at(slash));
    let (host, port) = if let Some(inner) = authority.strip_prefix('[') {
        let (ip, after) = inner.split_once(']').ok_or("has an unclosed [ in its host")?;
        let ip: std::net::Ipv6Addr = ip.parse().map_err(|_| "has an invalid IPv6 address")?;
        // After the bracket only a port may follow.
        let port = if after.is_empty() {
            None
        } else {
            Some(after.strip_prefix(':').ok_or("has text after its IPv6 address")?)
        };
        (Host::Ip(IpAddr::V6(ip)), port)
    } else {
        let (host, port) = authority.split_once(':').map_or((authority, None), |(h, p)| (h, Some(p)));
        (addr::parse_host(host).map_err(|_| "has an invalid host")?, port)
    };
    let port = match port {
        None => 80,
        Some(port) => port.parse().ok().filter(|&p| p != 0).ok_or("has an invalid port")?,
    };
    let allowed = match &host {
        Host::Ip(ip) => addr::is_local(*ip),
        Host::Name(name) => name == "localhost" || addr::is_onion(name),
    };
    if !allowed {
        return Err("is not on a loopback, private or .onion address");
    }
    let base = path.trim_end_matches('/');
    let path = if base.ends_with(PRICES_PATH) { base.to_owned() } else { format!("{base}{PRICES_PATH}") };
    Ok(PriceUrl { host, port, path })
}

/// Why the price is off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OffReason {
    /// `--no-price`.
    Disabled,
    /// The source is an onion service and no Tor proxy is known.
    NoTorProxy,
}

impl fmt::Display for OffReason {
    /// The text shown in the Bitcoin panel after `price off: `.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Disabled => "turned off",
            Self::NoTorProxy => "no Tor proxy",
        })
    }
}

/// Where the price comes from, decided once at startup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// Nowhere, for this reason.
    Off(OffReason),
    /// From an onion service through the Tor proxy.
    Tor {
        /// The Tor SOCKS proxy.
        proxy: HostPort,
        /// The onion host.
        host: String,
        /// Its port.
        port: u16,
        /// The prices path.
        path: String,
    },
    /// From a source on the local network.
    Local {
        /// Its address.
        endpoint: HostPort,
        /// The prices path.
        path: String,
    },
}

/// Whether the Tor proxy a node reports may be used for the price: only on a local address, or on
/// the node's own host. A node that is broken, hostile or impersonated over plain RPC could otherwise
/// send bitcoindtop's price requests, and the onion name they ask for, to any host it likes.
/// A proxy given with `--tor-proxy` is the user's choice and isn't checked.
pub fn node_proxy_acceptable(proxy: &HostPort, rpc_host: &Host) -> bool {
    addr::is_local_host(&proxy.host) || proxy.host == *rpc_host
}

impl Route {
    /// Decides the route from the options.
    pub fn from_options(options: &Options) -> Self {
        if options.disabled {
            return Self::Off(OffReason::Disabled);
        }
        let (host, port, path) = match &options.url {
            Some(url) => (url.host.clone(), url.port, url.path.clone()),
            None => (Host::Name(MEMPOOL_ONION.to_owned()), 80, PRICES_PATH.to_owned()),
        };
        match host {
            Host::Name(name) if addr::is_onion(&name) => match &options.tor_proxy {
                Some(proxy) => Self::Tor { proxy: proxy.clone(), host: name, port, path },
                None => Self::Off(OffReason::NoTorProxy),
            },
            host => Self::Local { endpoint: HostPort { host, port }, path },
        }
    }

    /// The endpoints the connector needs for this route.
    pub fn endpoints(&self) -> Endpoints {
        match self {
            Self::Off(_) => Endpoints::default(),
            Self::Tor { proxy, .. } => Endpoints { tor_proxy: Some(proxy.clone()), ..Endpoints::default() },
            Self::Local { endpoint, .. } => Endpoints { local_price: Some(endpoint.clone()), ..Endpoints::default() },
        }
    }
}

impl fmt::Display for Route {
    /// One line for the startup record.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Off(reason) => write!(f, "price off: {reason}"),
            Self::Tor { proxy, host, port, path } if host == MEMPOOL_ONION && *port == 80 && path == PRICES_PATH => {
                write!(f, "price from mempool.space's onion service through the Tor proxy at {proxy}")
            }
            Self::Tor { proxy, host, port, path } => {
                write!(f, "price from http://{host}:{port}{path} through the Tor proxy at {proxy}")
            }
            Self::Local { endpoint, path } => write!(f, "price from http://{endpoint}{path}"),
        }
    }
}

/// Prices in every quoted currency at one moment.
#[derive(Clone, Debug, PartialEq)]
pub struct Prices {
    /// When the source computed them, in seconds since 1970.
    pub time: u64,
    /// The price of one bitcoin in each currency the source quoted.
    quotes: Vec<(Currency, f64)>,
}

impl Prices {
    /// The price of one bitcoin in `currency`, if the source quoted it.
    pub fn get(&self, currency: Currency) -> Option<f64> {
        self.quotes.iter().find(|(c, _)| *c == currency).map(|(_, price)| *price)
    }
}

/// Reads the source's answer, such as `{"time":1793779504,"USD":78179,"EUR":69559,…}`.
///
/// Requires `time` and at least one known currency; other keys are ignored. A price must be a
/// finite number; zero or less means the source has no price for that currency, as for a currency
/// it doesn't quote. A string, a huge or a negative time are errors.
pub fn parse_prices(body: &[u8]) -> Result<Prices, PriceError> {
    let object: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(body).map_err(|_| PriceError::Malformed("not a JSON object"))?;
    let time = object.get("time").and_then(serde_json::Value::as_u64).ok_or(PriceError::Malformed("no valid time"))?;
    let mut quotes = Vec::new();
    for currency in Currency::ALL {
        let Some(value) = object.get(currency.code()) else { continue };
        let price =
            value.as_f64().filter(|p| p.is_finite()).ok_or(PriceError::Malformed("a price that isn't a number"))?;
        if price > 0.0 {
            quotes.push((currency, price));
        }
    }
    if quotes.is_empty() {
        return Err(PriceError::Malformed("no price in a known currency"));
    }
    Ok(Prices { time, quotes })
}

/// Fetches the prices along `route`, through `connector`, with `credentials` for the Tor proxy.
pub fn fetch<C: Connect>(connector: &C, route: &Route, credentials: &Credentials) -> Result<Prices, PriceError> {
    match route {
        Route::Off(reason) => Err(PriceError::Off(*reason)),
        Route::Tor { host, port, path, .. } => {
            let stream = connector.connect(Purpose::TorProxy)?;
            let mut stream = Deadline::new(stream, limits::REQUEST_DEADLINE_TOR, limits::READ_TIMEOUT_TOR);
            socks::connect(&mut stream, host, *port, credentials)?;
            let host_header = if *port == 80 { host.clone() } else { format!("{host}:{port}") };
            get(&mut stream, &host_header, path)
        }
        Route::Local { endpoint, path } => {
            let stream = connector.connect(Purpose::LocalPrice)?;
            let mut stream = Deadline::new(stream, limits::REQUEST_DEADLINE_LOCAL, limits::READ_TIMEOUT_FAST);
            get(&mut stream, &endpoint.to_string(), path)
        }
    }
}

/// Sends the GET request on `stream` and reads and checks the answer.
fn get(stream: &mut (impl std::io::Read + std::io::Write), host: &str, path: &str) -> Result<Prices, PriceError> {
    let request = Request { method: Method::Get, host, path, headers: &[("Accept", "application/json")], body: b"" };
    http::write_request(stream, &request)?;
    let mut input = BufReader::new(stream);
    let head = http::read_head(&mut input)?;
    if head.status != 200 {
        return Err(PriceError::Http(HttpError::Status(head.status)));
    }
    let body = http::read_body(&head, &mut input, limits::PRICE_BODY_BYTES)?;
    parse_prices(&body)
}

/// The wait before the next fetch: [`REFRESH`] with a spread of ±20 % from `random`, so requests
/// don't come at a fixed rhythm that could tell one installation from another.
pub fn next_refresh(random: u64) -> Duration {
    let spread = REFRESH_MS / 5;
    let window = spread.saturating_mul(2).saturating_add(1);
    Duration::from_millis(REFRESH_MS.saturating_sub(spread).saturating_add(random.checked_rem(window).unwrap_or(0)))
}

/// The last good price and the last error, so a failed fetch keeps the old price on screen with its
/// age.
#[derive(Debug, Default)]
pub struct State {
    /// The last prices fetched and when.
    last: Option<(Prices, Instant)>,
    /// Why the last fetch failed, if it did; cleared by a success.
    error: Option<String>,
}

impl State {
    /// Records the outcome of a fetch at `now`.
    pub fn record<E: fmt::Display>(&mut self, result: Result<Prices, E>, now: Instant) {
        match result {
            Ok(prices) => {
                self.last = Some((prices, now));
                self.error = None;
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    /// The last price in `currency` and how old it is at `now`.
    pub fn latest(&self, currency: Currency, now: Instant) -> Option<(f64, Duration)> {
        let (prices, at) = self.last.as_ref()?;
        Some((prices.get(currency)?, now.saturating_duration_since(*at)))
    }

    /// Why the last fetch failed, if it did.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

/// Why the price couldn't be fetched.
#[derive(Debug)]
pub enum PriceError {
    /// The price is off.
    Off(OffReason),
    /// The connection couldn't be made.
    Connect(ConnectError),
    /// The Tor proxy didn't connect.
    Socks(SocksError),
    /// The HTTP exchange failed.
    Http(HttpError),
    /// The answer isn't a valid price list.
    Malformed(&'static str),
}

impl From<ConnectError> for PriceError {
    /// Wraps a connection error.
    fn from(error: ConnectError) -> Self {
        Self::Connect(error)
    }
}

impl From<SocksError> for PriceError {
    /// Wraps a proxy error.
    fn from(error: SocksError) -> Self {
        Self::Socks(error)
    }
}

impl From<HttpError> for PriceError {
    /// Wraps an HTTP error.
    fn from(error: HttpError) -> Self {
        Self::Http(error)
    }
}

impl fmt::Display for PriceError {
    /// One line naming the problem, safe to show.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Off(reason) => write!(f, "price off: {reason}"),
            Self::Connect(error) => write!(f, "{error}"),
            Self::Socks(error) => write!(f, "{error}"),
            Self::Http(error) => write!(f, "{}", sanitize::for_message(&error.to_string())),
            Self::Malformed(what) => write!(f, "invalid price data: {what}"),
        }
    }
}

impl std::error::Error for PriceError {
    /// The underlying error.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Connect(error) => Some(error),
            Self::Socks(error) => Some(error),
            Self::Http(error) => Some(error),
            Self::Off(_) | Self::Malformed(_) => None,
        }
    }
}

#[cfg(test)]
mod node_proxy_tests {
    use super::*;

    /// A node's proxy is taken on a local address or the node's own host, and refused elsewhere.
    #[test]
    fn only_local_or_the_nodes_host() {
        let rpc = addr::parse_host("node.lan").unwrap();
        let proxy = |text: &str| addr::parse_host_port(text).unwrap();
        assert!(node_proxy_acceptable(&proxy("127.0.0.1:9050"), &rpc));
        assert!(node_proxy_acceptable(&proxy("192.168.1.20:9050"), &rpc));
        assert!(node_proxy_acceptable(&proxy("localhost:9050"), &rpc));
        assert!(node_proxy_acceptable(&proxy("node.lan:9050"), &rpc));
        assert!(!node_proxy_acceptable(&proxy("203.0.113.9:9050"), &rpc));
        assert!(!node_proxy_acceptable(&proxy("proxy.example.com:9050"), &rpc));
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::io::{self, Cursor, Read, Write};

    use super::*;
    use crate::net::addr::parse_host_port;
    use crate::net::connector::Stream;
    use crate::secret::Secret;

    /// The source's real answer, as recorded.
    const ANSWER: &str = r#"{"time":1793779504,"USD":78179,"EUR":69559,"GBP":58149,"CAD":109011,"CHF":63768,"AUD":111669,"JPY":12335082}"#;

    /// A fake connection: answers with fixed bytes and records what it is sent.
    struct FakeStream {
        /// What the other side answers.
        replies: Cursor<Vec<u8>>,
        /// What it was sent, shared with the test.
        sent: std::rc::Rc<RefCell<Vec<u8>>>,
    }

    impl Read for FakeStream {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.replies.read(buffer)
        }
    }

    impl Write for FakeStream {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            self.sent.borrow_mut().extend_from_slice(buffer);
            Ok(buffer.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Stream for FakeStream {
        fn set_read_timeout(&self, _: Option<Duration>) -> io::Result<()> {
            Ok(())
        }

        fn set_write_timeout(&self, _: Option<Duration>) -> io::Result<()> {
            Ok(())
        }
    }

    /// A fake connector: records which purposes were asked for and hands out one fake stream.
    struct FakeConnector {
        /// What the stream answers.
        replies: Vec<u8>,
        /// Everything sent on it.
        sent: std::rc::Rc<RefCell<Vec<u8>>>,
        /// The purposes asked for.
        asked: RefCell<Vec<Purpose>>,
    }

    impl FakeConnector {
        /// A connector whose connection answers `replies`.
        fn new(replies: Vec<u8>) -> Self {
            Self { replies, sent: std::rc::Rc::default(), asked: RefCell::default() }
        }
    }

    impl Connect for FakeConnector {
        type Stream = FakeStream;
        fn connect(&self, purpose: Purpose) -> Result<FakeStream, ConnectError> {
            self.asked.borrow_mut().push(purpose);
            Ok(FakeStream { replies: Cursor::new(self.replies.clone()), sent: self.sent.clone() })
        }
    }

    /// Fixed credentials.
    fn credentials() -> Credentials {
        Credentials { username: "u".repeat(32), password: Secret::new("p".repeat(32)) }
    }

    /// An HTTP answer with `body`.
    fn http_answer(body: &str) -> Vec<u8> {
        format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len())
            .into_bytes()
    }

    /// The real answer parses, in every currency.
    #[test]
    fn parses_the_answer() {
        let prices = parse_prices(ANSWER.as_bytes()).unwrap();
        assert_eq!(prices.time, 1_793_779_504);
        assert_eq!(prices.get(Currency::Usd), Some(78_179.0));
        assert_eq!(prices.get(Currency::Jpy), Some(12_335_082.0));
    }

    /// Bad answers are refused; unquoted currencies are simply missing.
    #[test]
    fn checks_the_answer() {
        for bad in
            [&b"[]"[..], b"{}", b"{\"time\":1}", b"{\"time\":-1,\"USD\":1}", b"{\"time\":1,\"USD\":\"1\"}", b"not json"]
        {
            assert!(parse_prices(bad).is_err(), "{}", String::from_utf8_lossy(bad));
        }
        let partial = parse_prices(br#"{"time":1,"USD":5,"EUR":0,"XYZ":7}"#).unwrap();
        assert_eq!((partial.get(Currency::Usd), partial.get(Currency::Eur)), (Some(5.0), None));
    }

    /// Currency codes in any case; nothing else.
    #[test]
    fn currencies() {
        assert_eq!(Currency::parse("eur"), Some(Currency::Eur));
        assert_eq!(Currency::parse("BTC"), None);
    }

    /// Accepted and refused `--price-url` values.
    #[test]
    fn price_urls() {
        let url = parse_price_url("http://10.0.0.5:8080/mempool/").unwrap();
        assert_eq!(
            url,
            PriceUrl { host: Host::Ip("10.0.0.5".parse().unwrap()), port: 8080, path: "/mempool/api/v1/prices".into() }
        );
        assert_eq!(parse_price_url("HTTP://localhost").unwrap().path, PRICES_PATH);
        assert_eq!(parse_price_url("http://[::1]:3006/api/v1/prices").unwrap().port, 3006);
        let onion = format!("http://{MEMPOOL_ONION}");
        assert_eq!(parse_price_url(&onion).unwrap().host, Host::Name(MEMPOOL_ONION.into()));
        for bad in [
            "https://localhost",
            "http://mempool.space",
            "http://203.0.113.9",
            "http://user@localhost",
            "http://localhost/?x=1",
            "http://localhost:0",
            "http://localhost:99999",
            "http://[::1",
            "http://[::1]junk",
            "http://[::1]junk:80",
            "http://local host",
            "ftp://localhost",
            "http://node.lan",
        ] {
            assert!(parse_price_url(bad).is_err(), "{bad} accepted");
        }
    }

    /// The route follows the options, and never falls back to the clear web.
    #[test]
    fn routes() {
        let proxy = parse_host_port("127.0.0.1:9050").unwrap();
        assert_eq!(Route::from_options(&Options::default()), Route::Off(OffReason::NoTorProxy));
        let with_proxy = Options { tor_proxy: Some(proxy.clone()), ..Options::default() };
        let route = Route::from_options(&with_proxy);
        assert!(matches!(&route, Route::Tor { host, port: 80, .. } if host == MEMPOOL_ONION));
        assert_eq!(route.endpoints(), Endpoints { tor_proxy: Some(proxy.clone()), ..Endpoints::default() });
        assert!(route.to_string().contains("mempool.space's onion service"));
        let disabled = Options { disabled: true, ..with_proxy.clone() };
        assert_eq!(Route::from_options(&disabled), Route::Off(OffReason::Disabled));
        let local = Options { url: Some(parse_price_url("http://10.0.0.5:3006").unwrap()), ..Options::default() };
        assert!(matches!(Route::from_options(&local), Route::Local { .. }));
    }

    /// Through Tor: the proxy handshake, then a GET that says nothing about the installation.
    #[test]
    fn fetches_through_tor() {
        let replies = [&[5, 2, 1, 0, 5, 0, 0, 1, 0, 0, 0, 0, 0, 0][..], &http_answer(ANSWER)].concat();
        let connector = FakeConnector::new(replies);
        let route = Route::from_options(&Options {
            tor_proxy: Some(parse_host_port("127.0.0.1:9050").unwrap()),
            ..Options::default()
        });
        let prices = fetch(&connector, &route, &credentials()).unwrap();
        assert_eq!(prices.get(Currency::Eur), Some(69_559.0));
        assert_eq!(*connector.asked.borrow(), vec![Purpose::TorProxy]);
        let sent = connector.sent.borrow();
        let request = String::from_utf8_lossy(&sent);
        let http = request.split_once("GET ").unwrap().1;
        assert_eq!(
            http,
            format!(
                "/api/v1/prices HTTP/1.1\r\nHost: {MEMPOOL_ONION}\r\nUser-Agent: bitcoindtop\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
            )
        );
    }

    /// A local source is reached directly; errors are reported, and the off route connects nowhere.
    #[test]
    fn local_and_failures() {
        let connector = FakeConnector::new(http_answer(ANSWER));
        let route = Route::from_options(&Options {
            url: Some(parse_price_url("http://10.0.0.5:3006").unwrap()),
            ..Options::default()
        });
        fetch(&connector, &route, &credentials()).unwrap();
        assert_eq!(*connector.asked.borrow(), vec![Purpose::LocalPrice]);

        let not_found = FakeConnector::new(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec());
        assert!(matches!(fetch(&not_found, &route, &credentials()), Err(PriceError::Http(HttpError::Status(404)))));

        let off = FakeConnector::new(Vec::new());
        assert!(matches!(fetch(&off, &Route::Off(OffReason::NoTorProxy), &credentials()), Err(PriceError::Off(_))));
        assert!(off.asked.borrow().is_empty());
    }

    /// A failed fetch keeps the last price, with its age, and the reason.
    #[test]
    fn state_keeps_the_last_price() {
        let start = Instant::now();
        let mut state = State::default();
        assert_eq!(state.latest(Currency::Usd, start), None);
        state.record(parse_prices(ANSWER.as_bytes()), start);
        state.record(Err(PriceError::Malformed("test")), start + Duration::from_secs(300));
        assert_eq!(
            state.latest(Currency::Usd, start + Duration::from_secs(400)),
            Some((78_179.0, Duration::from_secs(400)))
        );
        assert_eq!(state.error(), Some("invalid price data: test"));
    }

    /// The refresh spacing stays within 240–360 s.
    #[test]
    fn refresh_spread() {
        assert_eq!(next_refresh(0), Duration::from_secs(240));
        assert_eq!(next_refresh(120_000), Duration::from_secs(360));
        assert_eq!(next_refresh(120_001), Duration::from_secs(240));
        for random in [1, 12_345, u64::MAX] {
            let wait = next_refresh(random);
            assert!(wait >= Duration::from_secs(240) && wait <= Duration::from_secs(360));
        }
    }
}
