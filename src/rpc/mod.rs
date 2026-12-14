//! The JSON-RPC client for Bitcoin Core.
//!
//! - **Read-only by construction:** a method not in [`ALLOWED_METHODS`] is refused before
//!   anything is sent. The same list makes the `rpcwhitelist` line the README recommends, so the
//!   two can't drift.
//! - **Batches:** many calls in one request, each answered or failed on its own.
//! - **Authentication:** a user and password if given, otherwise the cookie. A refused password is
//!   an error: the cookie, which has every right on the node, never stands in for a user that
//!   `rpcwhitelist` limits. Without a password, on a 401 the cookie is read again and the call retried
//!   once with it if it changed, so a node restart (new cookie) or a cookie created after startup is
//!   picked up. Credentials live in [`Secret`]s and are registered with the logger.
//! - **Records:** each exchange is logged at DEBUG with its method, size, status and duration,
//!   never its payload; slow ones at WARN; the payload, cut to 4 KiB, only at TRACE.
//!
//! The client works through a [`Connect`], so tests run it against fakes. [`Client::request`] sends a
//! typed call from [`types`] and reads its answer into the call's response type.

mod base64;
pub mod info;
pub mod sim;
pub mod types;

use std::fmt;
use std::io::BufReader;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use types::Call;

use zeroize::Zeroizing;

use crate::limits;
use crate::net::connector::{Connect, ConnectError, Purpose};
use crate::net::deadline::Deadline;
use crate::net::http::{self, HttpError, Method, Request};
use crate::node::cookie;
use crate::sanitize;
use crate::secret::Secret;

/// Every method bitcoindtop may call, all of them read-only, in alphabetical order; anything else
/// is refused before it is sent.
pub const ALLOWED_METHODS: [&str; 21] = [
    "estimatesmartfee",
    "getaddrmaninfo",
    "getbestblockhash",
    "getblock",
    "getblockchaininfo",
    "getblockhash",
    "getblockheader",
    "getblockstats",
    "getblocktemplate",
    "getchaintips",
    "getindexinfo",
    "getmempoolfeeratediagram",
    "getmempoolinfo",
    "getmininginfo",
    "getnettotals",
    "getnetworkinfo",
    "getpeerinfo",
    "getprivatebroadcastinfo",
    "getrpcinfo",
    "listbanned",
    "uptime",
];

/// Methods that can take long on a small host, given the long read timeout.
const HEAVY_METHODS: [&str; 2] = ["getblocktemplate", "getmempoolfeeratediagram"];

/// A call slower than this is logged at WARN.
const SLOW_CALL: Duration = Duration::from_secs(2);

/// How much of a payload a TRACE record shows.
const TRACE_PAYLOAD_BYTES: usize = 4 * 1024;

/// Whether `method` may be called.
pub fn is_allowed(method: &str) -> bool {
    ALLOWED_METHODS.contains(&method)
}

/// Allowed methods that nothing calls on a real node: the tip's hash comes with
/// `getblockchaininfo`. A user can leave them out of `rpcwhitelist`.
pub const NOT_CALLED_YET: [&str; 1] = ["getbestblockhash"];

/// The two `bitcoin.conf` lines that restrict the RPC user `user` to the allowed methods.
pub fn whitelist_lines(user: &str) -> String {
    format!("rpcwhitelist={user}:{}\nrpcwhitelistdefault=0\n", ALLOWED_METHODS.join(","))
}

/// The same lines with only the methods called today, without [`NOT_CALLED_YET`].
pub fn whitelist_lines_in_use(user: &str) -> String {
    let used: Vec<&str> = ALLOWED_METHODS.into_iter().filter(|m| !NOT_CALLED_YET.contains(m)).collect();
    format!("rpcwhitelist={user}:{}\nrpcwhitelistdefault=0\n", used.join(","))
}

/// How the client authenticates.
#[derive(Debug)]
pub struct Auth {
    /// A user and password: when given, the only credentials sent.
    pub password: Option<(String, Secret)>,
    /// The cookie file, read when there is no password.
    pub cookie: PathBuf,
    /// Whether the RPC host is this machine. The cookie belongs to the node on this machine, so it
    /// is never sent anywhere else.
    pub local: bool,
}

/// The `Authorization` header in use, and where a fresh one may come from.
struct AuthState {
    /// The header value currently sent, `Basic …`; `None` when there are no credentials yet.
    header: Option<Secret>,
    /// The cookie file.
    cookie: PathBuf,
    /// Whether the header holds a configured user and password.
    password: bool,
    /// Whether the cookie may be sent: only to a node on this machine, and only without a password.
    cookie_allowed: bool,
}

/// Something that answers typed calls: the real [`Client`] or the [`sim::SimulatedNode`].
/// The collector and `--demo` work on this, so they run the same against either.
pub trait Rpc {
    /// Sends `call` and reads its answer.
    fn request<R: Call>(&self, call: &R) -> Result<R::Response, RpcError>;

    /// Sends every call of `calls` together and reads each answer.
    fn request_batch<R: Call>(&self, calls: &[R]) -> Result<Vec<Result<R::Response, RpcError>>, RpcError>;
}

impl<C: Connect> Rpc for Client<C> {
    /// See [`Client::request`].
    fn request<R: Call>(&self, call: &R) -> Result<R::Response, RpcError> {
        Client::request(self, call)
    }

    /// See [`Client::request_batch`].
    fn request_batch<R: Call>(&self, calls: &[R]) -> Result<Vec<Result<R::Response, RpcError>>, RpcError> {
        Client::request_batch(self, calls)
    }
}

/// A JSON-RPC client for one node.
pub struct Client<C: Connect> {
    /// Opens the connections, to [`Purpose::Rpc`] only.
    connector: C,
    /// The `Host` header: the RPC endpoint as `host:port`.
    host: String,
    /// The credentials, behind a lock so several threads can share the client.
    auth: Mutex<AuthState>,
    /// The id of the next request.
    next_id: AtomicU64,
}

impl<C: Connect> Client<C> {
    /// A client for the node at `host` (as `host:port`, for the `Host` header) reached through
    /// `connector`, authenticating with `auth`.
    pub fn new(connector: C, host: String, auth: Auth) -> Self {
        let password = auth.password.is_some();
        let cookie_allowed = auth.local && !password;
        let header = match auth.password {
            Some((user, password)) => Some(basic_header(&user, password.expose(), true)),
            None if cookie_allowed => read_cookie_header(&auth.cookie),
            None => None,
        };
        Self {
            connector,
            host,
            auth: Mutex::new(AuthState { header, cookie: auth.cookie, password, cookie_allowed }),
            next_id: AtomicU64::new(1),
        }
    }

    /// Calls `method` with `params` (a JSON array) and returns its result.
    pub fn call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        if !is_allowed(method) {
            return Err(RpcError::NotAllowed(method.to_owned()));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let response = self.exchange(&body, method, &[method])?;
        parse_reply(&response, id)
    }

    /// Sends the typed `call` and reads its answer into the call's response type.
    ///
    /// The result is read straight from the response's bytes into the type, without a generic JSON
    /// tree in between.
    pub fn request<R: Call>(&self, call: &R) -> Result<R::Response, RpcError> {
        if !is_allowed(R::METHOD) {
            return Err(RpcError::NotAllowed(R::METHOD.to_owned()));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let body = json!({"jsonrpc": "2.0", "id": id, "method": R::METHOD, "params": call.params()});
        let response = self.exchange(&body, R::METHOD, &[R::METHOD])?;
        let reply: Reply<'_> = serde_json::from_slice(&response)
            .map_err(|_| RpcError::Malformed("the response isn't a JSON-RPC object"))?;
        if reply.id != Some(id) {
            return Err(RpcError::Malformed("the response's id doesn't match the request"));
        }
        read_reply::<R::Response>(reply, R::METHOD)
    }

    /// Sends every call of `calls` in one batch and reads each answer into the response type,
    /// straight from the response's bytes.
    pub fn request_batch<R: Call>(&self, calls: &[R]) -> Result<Vec<Result<R::Response, RpcError>>, RpcError> {
        if !is_allowed(R::METHOD) {
            return Err(RpcError::NotAllowed(R::METHOD.to_owned()));
        }
        if calls.is_empty() {
            return Ok(Vec::new());
        }
        let first = self.next_id.fetch_add(calls.len() as u64, Ordering::Relaxed);
        let body: Vec<Value> = (first..)
            .zip(calls)
            .map(|(id, call)| json!({"jsonrpc": "2.0", "id": id, "method": R::METHOD, "params": call.params()}))
            .collect();
        let label = format!("batch of {} ({})", calls.len(), R::METHOD);
        let response = self.exchange(&Value::Array(body), &label, &[R::METHOD])?;
        let replies: Vec<Reply<'_>> = match serde_json::from_slice(&response) {
            Ok(replies) => replies,
            // A whole-batch failure comes back as a single error object, the node's error.
            Err(_) => {
                return Err(match serde_json::from_slice::<Reply<'_>>(&response) {
                    Ok(Reply { error: Some(error), .. }) => {
                        RpcError::Node { code: error.code, message: error.message.chars().take(500).collect() }
                    }
                    _ => RpcError::Malformed("the response to a batch isn't an array of JSON-RPC objects"),
                });
            }
        };
        let mut results: Vec<Option<Result<R::Response, RpcError>>> = calls.iter().map(|_| None).collect();
        for reply in replies {
            let slot = reply.id.and_then(|id| id.checked_sub(first)).and_then(|i| usize::try_from(i).ok());
            if let Some(slot) = slot.and_then(|i| results.get_mut(i)) {
                *slot = Some(read_reply::<R::Response>(reply, R::METHOD));
            }
        }
        Ok(results
            .into_iter()
            .map(|r| r.unwrap_or(Err(RpcError::Malformed("missing from the batch's response"))))
            .collect())
    }

    /// Calls every `(method, params)` in one request. The outer error is for the request as a
    /// whole; each call has its own result, so one failing doesn't fail the others.
    pub fn batch(&self, calls: &[(&str, Value)]) -> Result<Vec<Result<Value, RpcError>>, RpcError> {
        if let Some((method, _)) = calls.iter().find(|(method, _)| !is_allowed(method)) {
            return Err(RpcError::NotAllowed((*method).to_owned()));
        }
        if calls.is_empty() {
            return Ok(Vec::new());
        }
        let first = self.next_id.fetch_add(calls.len() as u64, Ordering::Relaxed);
        let ids: Vec<u64> = (0..calls.len() as u64).map(|i| first.saturating_add(i)).collect();
        let body: Vec<Value> = calls
            .iter()
            .zip(&ids)
            .map(|((method, params), id)| json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .collect();
        let methods: Vec<&str> = calls.iter().map(|(method, _)| *method).collect();
        let label = format!("batch of {} ({})", calls.len(), methods.first().copied().unwrap_or_default());
        let response = self.exchange(&Value::Array(body), &label, &methods)?;
        parse_batch(&response, &ids)
    }

    /// Sends `body`, which calls `methods`, retrying once with a fresh cookie after a 401, and returns
    /// the response body, read whole up to the methods' [`body_limit`].
    fn exchange(&self, body: &Value, label: &str, methods: &[&str]) -> Result<Vec<u8>, RpcError> {
        let limit = body_limit(methods);
        self.exchange_with(body, label, timeout_for(methods), &mut |input| {
            let response = http::read_body_from(input, limit).map_err(RpcError::Http)?;
            crate::debug!("{label}: {} bytes", response.len());
            if crate::log::enabled(crate::log::Level::Trace) {
                let shown = response.get(..TRACE_PAYLOAD_BYTES).unwrap_or(&response);
                crate::trace!("{label} response: {}", String::from_utf8_lossy(shown));
            }
            Ok(response)
        })
    }

    /// Sends `body`, retrying once with a fresh cookie after a 401, and hands the body of the answer
    /// to `consume`, which reads it in its own way and within its own limit.
    fn exchange_with<T>(
        &self,
        body: &Value,
        label: &str,
        timeout: Duration,
        consume: &mut dyn FnMut(&mut dyn std::io::Read) -> Result<T, RpcError>,
    ) -> Result<T, RpcError> {
        let body = serde_json::to_vec(body).map_err(|_| RpcError::Malformed("the request couldn't be encoded"))?;
        let mut header = self.lock_auth().header.clone();
        for attempt in 0..2 {
            match self.post(&body, header.as_ref(), label, timeout, consume)? {
                Answer::Read(value) => return Ok(value),
                Answer::Status(401) if attempt == 0 => {
                    let mut auth = self.lock_auth();
                    if !auth.cookie_allowed {
                        return Err(unauthorized(&auth));
                    }
                    let fresh = read_cookie_header(&auth.cookie);
                    if fresh.is_none() || fresh == header {
                        return Err(unauthorized(&auth));
                    }
                    crate::debug!("{label}: refused; retrying with the cookie read again");
                    auth.header.clone_from(&fresh);
                    header = fresh;
                }
                Answer::Status(403) => return Err(RpcError::Forbidden(label.to_owned())),
                Answer::Status(_) => return Err(unauthorized(&self.lock_auth())),
            }
        }
        Err(unauthorized(&self.lock_auth()))
    }

    /// One HTTP exchange: connects, sends `body`, reads the status and logs it. A refusal (401,
    /// 403) is returned as its status, its body discarded; any other answer, errors included, which
    /// Bitcoin Core sends as JSON, is handed to `consume`.
    fn post<T>(
        &self,
        body: &[u8],
        header: Option<&Secret>,
        label: &str,
        timeout: Duration,
        consume: &mut dyn FnMut(&mut dyn std::io::Read) -> Result<T, RpcError>,
    ) -> Result<Answer<T>, RpcError> {
        let start = Instant::now();
        let stream = self.connector.connect(Purpose::Rpc)?;
        let mut stream = Deadline::new(stream, limits::REQUEST_DEADLINE_RPC, timeout);
        let mut headers = vec![("Content-Type", "application/json")];
        if let Some(header) = header {
            headers.push(("Authorization", header.expose()));
        }
        let request = Request { method: Method::Post, host: &self.host, path: "/", headers: &headers, body };
        http::write_request(&mut stream, &request)?;
        let mut input = BufReader::new(&mut stream);
        let head = http::read_head(&mut input)?;
        if matches!(head.status, 401 | 403) {
            crate::debug!("{label}: HTTP {} in {} ms", head.status, start.elapsed().as_millis());
            return Ok(Answer::Status(head.status));
        }
        // The consumer applies the call's own limit; nothing is read whole past this one.
        let mut reader = http::body_reader(&head, &mut input, limits::IN_MEMORY_BYTES)?;
        let value = consume(&mut reader)?;
        let elapsed = start.elapsed();
        crate::debug!("{label}: HTTP {} in {} ms", head.status, elapsed.as_millis());
        if elapsed > SLOW_CALL {
            crate::warn!("{label} took {} ms", elapsed.as_millis());
        }
        Ok(Answer::Read(value))
    }

    /// The credentials, carrying on if another thread panicked while holding them.
    fn lock_auth(&self) -> std::sync::MutexGuard<'_, AuthState> {
        self.auth.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What one exchange gave: the body read by the caller, or a refusal's status.
enum Answer<T> {
    /// The body, as the caller read it.
    Read(T),
    /// 401 or 403.
    Status(u16),
}

/// A JSON-RPC reply, its result kept as raw JSON text until it is read into its type.
#[derive(Deserialize)]
struct Reply<'a> {
    /// The request's id, echoed.
    id: Option<u64>,
    /// The result; `None` for JSON `null` or when missing.
    #[serde(borrow)]
    result: Option<&'a RawValue>,
    /// The error, if the call failed.
    error: Option<ErrorObject>,
}

/// A JSON-RPC error object.
#[derive(Deserialize)]
struct ErrorObject {
    /// Bitcoin Core's error code.
    #[serde(default)]
    code: i64,
    /// Its message.
    #[serde(default)]
    message: String,
}

/// The result of `reply` read into `T`, or its error.
fn read_reply<T: DeserializeOwned>(reply: Reply<'_>, method: &'static str) -> Result<T, RpcError> {
    if let Some(error) = reply.error {
        return Err(RpcError::Node { code: error.code, message: error.message.chars().take(500).collect() });
    }
    let raw = reply.result.map_or("null", RawValue::get);
    serde_json::from_str(raw)
        .map_err(|error| RpcError::Decode { method, error: error.to_string().chars().take(300).collect() })
}

/// Reads `value`, the answer to a call of `R`, into its response type. A wrong shape is an error
/// naming the method and the problem.
pub fn decode<R: Call>(value: Value) -> Result<R::Response, RpcError> {
    serde_json::from_value(value)
        .map_err(|error| RpcError::Decode { method: R::METHOD, error: error.to_string().chars().take(300).collect() })
}

/// The most bytes of the answer to a request with `methods` read whole: more for a block template,
/// which carries every transaction in hex, less for the peers alone.
fn body_limit(methods: &[&str]) -> u64 {
    if methods.contains(&types::GetBlockTemplate::METHOD) {
        limits::TEMPLATE_BODY_BYTES
    } else if methods == info::STARTUP_METHODS {
        limits::STARTUP_BODY_BYTES
    } else if methods == [types::GetPeerInfo::METHOD] {
        limits::PEERS_BODY_BYTES
    } else {
        limits::RPC_BODY_BYTES
    }
}

/// The read timeout for a request with `methods`: long if any of them is heavy.
fn timeout_for(methods: &[&str]) -> Duration {
    if methods.iter().any(|method| HEAVY_METHODS.contains(method)) {
        limits::READ_TIMEOUT_HEAVY
    } else {
        limits::READ_TIMEOUT_FAST
    }
}

/// The scheme before the credentials in the `Authorization` header.
const BASIC: &str = "Basic ";

/// `Basic …` for `user` and `password`, registered with the logger with its parts, the password
/// exactly as given: for the whole session if `lasting`, as configured credentials are, otherwise as
/// a cookie's.
fn basic_header(user: &str, password: &str, lasting: bool) -> Secret {
    let register = if lasting { crate::log::register_lasting_secret } else { crate::log::register_secret };
    // Each built at its final size in a buffer wiped when dropped: a `format!` grows its string as
    // it writes, leaving unwiped copies of the part written so far.
    let mut credentials =
        Zeroizing::new(String::with_capacity(user.len().saturating_add(password.len()).saturating_add(1)));
    credentials.push_str(user);
    credentials.push(':');
    credentials.push_str(password);
    let token = base64::encode(credentials.as_bytes());
    let mut header = Zeroizing::new(String::with_capacity(token.len().saturating_add(BASIC.len())));
    header.push_str(BASIC);
    header.push_str(&token);
    // Moved, not copied, into the secret; the empty string left behind has nothing to wipe.
    let header = Secret::new(std::mem::take(&mut *header));
    register(&header);
    register(&Secret::new(token.as_str().to_owned()));
    register(&Secret::new(password.to_owned()));
    header
}

/// The header for the cookie at `path`, if it can be read; a failure is logged at DEBUG, since a
/// missing cookie is normal before the node first starts.
fn read_cookie_header(path: &std::path::Path) -> Option<Secret> {
    match cookie::read(path) {
        // Checked as `user:password` when read; Core's user, `__cookie__`, has no `:`.
        Ok(cookie) => cookie.expose().split_once(':').map(|(user, password)| basic_header(user, password, false)),
        Err(error) => {
            crate::debug!("no usable cookie: {}", crate::log::chain(&error));
            None
        }
    }
}

/// The error for refused credentials, saying where the cookie was looked for.
fn unauthorized(auth: &AuthState) -> RpcError {
    RpcError::Unauthorized {
        cookie: auth.cookie.clone(),
        cookie_found: auth.cookie.is_file(),
        cookie_used: auth.cookie_allowed,
        password: auth.password,
    }
}

/// The result of a single call from its response `body`. Public for the fuzz targets.
pub fn parse_reply(body: &[u8], id: u64) -> Result<Value, RpcError> {
    let reply: Value = serde_json::from_slice(body).map_err(|_| RpcError::Malformed("the response isn't JSON"))?;
    if !reply.is_object() {
        return Err(RpcError::Malformed("the response isn't a JSON-RPC object"));
    }
    if reply.get("id").and_then(Value::as_u64) != Some(id) {
        return Err(RpcError::Malformed("the response's id doesn't match the request"));
    }
    result_of(reply)
}

/// The results of a batch from its response `body`, in the order of `ids`. Public for the fuzz
/// targets.
pub fn parse_batch(body: &[u8], ids: &[u64]) -> Result<Vec<Result<Value, RpcError>>, RpcError> {
    let reply: Value = serde_json::from_slice(body).map_err(|_| RpcError::Malformed("the response isn't JSON"))?;
    let Value::Array(items) = reply else {
        // A whole-batch failure comes back as a single error object.
        return Err(match result_of(reply) {
            Err(error) => error,
            Ok(_) => RpcError::Malformed("the response to a batch isn't an array"),
        });
    };
    let mut results: Vec<Option<Result<Value, RpcError>>> = ids.iter().map(|_| None).collect();
    for item in items {
        let position =
            item.get("id").and_then(Value::as_u64).and_then(|id| ids.iter().position(|&wanted| wanted == id));
        if let Some(slot) = position.and_then(|i| results.get_mut(i)) {
            *slot = Some(result_of(item));
        }
    }
    Ok(results
        .into_iter()
        .map(|r| r.unwrap_or(Err(RpcError::Malformed("missing from the batch's response"))))
        .collect())
}

/// The `result` of a JSON-RPC reply object, or its `error`.
fn result_of(mut reply: Value) -> Result<Value, RpcError> {
    match reply.get("error") {
        None | Some(Value::Null) => {}
        Some(error) => {
            let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
            let message = error.get("message").and_then(Value::as_str).unwrap_or("no message");
            let message: String = message.chars().take(500).collect();
            return Err(RpcError::Node { code, message });
        }
    }
    match reply.get_mut("result") {
        Some(result) => Ok(result.take()),
        None => Err(RpcError::Malformed("the response has neither a result nor an error")),
    }
}

/// Why a call failed.
#[derive(Debug)]
pub enum RpcError {
    /// The method isn't on the allowlist; nothing was sent.
    NotAllowed(String),
    /// The node couldn't be reached.
    Connect(ConnectError),
    /// The HTTP exchange failed.
    Http(HttpError),
    /// The node refused the credentials, even after reading the cookie again.
    Unauthorized {
        /// Where the cookie was looked for.
        cookie: PathBuf,
        /// Whether it was there.
        cookie_found: bool,
        /// Whether it could be used: only for a node on this machine, without a password.
        cookie_used: bool,
        /// Whether a configured user and password were refused.
        password: bool,
    },
    /// The node refused the method for this user (`rpcwhitelist`).
    Forbidden(String),
    /// The node answered with an error.
    Node {
        /// Bitcoin Core's error code.
        code: i64,
        /// Its message, at most 500 characters.
        message: String,
    },
    /// The response isn't valid JSON-RPC.
    Malformed(&'static str),
    /// The result doesn't have the shape bitcoindtop expects for the method.
    Decode {
        /// The method.
        method: &'static str,
        /// What was wrong, as serde_json says it.
        error: String,
    },
}

impl From<ConnectError> for RpcError {
    /// Wraps a connection error.
    fn from(error: ConnectError) -> Self {
        Self::Connect(error)
    }
}

impl From<HttpError> for RpcError {
    /// Wraps an HTTP error.
    fn from(error: HttpError) -> Self {
        Self::Http(error)
    }
}

impl fmt::Display for RpcError {
    /// One line naming the problem, with anything from the node made safe to show.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAllowed(method) => {
                write!(
                    f,
                    "refused to call '{}': not one of bitcoindtop's read-only methods",
                    sanitize::for_message(method)
                )
            }
            Self::Connect(error) => write!(f, "{error}"),
            Self::Http(error) => write!(f, "{error}"),
            Self::Unauthorized { password: true, .. } => write!(
                f,
                "the node refused the user and password: check rpcuser and rpcpassword or rpcauth; the \
                 cookie isn't tried in their place, since it has every right on the node"
            ),
            Self::Unauthorized { cookie_used: false, .. } => write!(
                f,
                "the node refused the credentials: check rpcuser and rpcpassword or rpcauth; the cookie is \
                 only used for a node on this machine, so a node elsewhere needs --rpc-user and \
                 BITCOIN_RPC_PASSWORD"
            ),
            Self::Unauthorized { cookie, cookie_found, .. } => {
                let cookie = sanitize::for_message(&cookie.to_string_lossy()).into_owned();
                let note = if *cookie_found {
                    format!("the cookie at {cookie}")
                } else {
                    format!("a cookie at {cookie} (not found)")
                };
                write!(f, "the node refused the credentials: check rpcuser and rpcpassword, rpcauth, or {note}")
            }
            Self::Forbidden(label) => write!(
                f,
                "the node doesn't allow {} for this RPC user: check its rpcwhitelist",
                sanitize::for_message(label)
            ),
            Self::Node { code, message } => {
                write!(f, "the node answered error {code}: {}", sanitize::for_message(message))
            }
            Self::Malformed(what) => write!(f, "invalid response from the node: {what}"),
            Self::Decode { method, error } => {
                write!(f, "unexpected answer to {method}: {}", sanitize::for_message(error))
            }
        }
    }
}

impl std::error::Error for RpcError {
    /// The connection or HTTP error, if that was the cause.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Connect(error) => Some(error),
            Self::Http(error) => Some(error),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;
