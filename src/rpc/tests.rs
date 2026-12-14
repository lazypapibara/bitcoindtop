//! Tests of the RPC client against a fake node, including the cases of the original's
//! `test_rpc.py`.

#![expect(clippy::panic_in_result_fn, reason = "the fake node fails the test on a bad request")]

use std::cell::{Cell, RefCell};
use std::io::{self, Read, Write};
use std::path::Path;
use std::rc::Rc;

use serde_json::{Value, json};

use super::*;
use crate::net::connector::Stream;
use crate::test_util::TempDir;

/// What the fake node does with a request it accepts: the reply body for the request's JSON.
type Behaviour = fn(&Value) -> Value;

/// A fake node: accepts only `accepted` as credentials (`user:password`), answers with `behaviour`,
/// and counts the requests.
struct FakeNode {
    /// The credentials it accepts.
    accepted: RefCell<String>,
    /// How it answers.
    behaviour: Behaviour,
    /// Requests received.
    calls: Cell<u32>,
    /// The raw text of the last request.
    last_request: RefCell<Vec<u8>>,
}

/// Echoes each request with `"ok"`, or the method's error for `uptime` with param `"fail"`.
fn answer_ok(request: &Value) -> Value {
    let answer = |call: &Value| {
        if call["params"] == json!(["fail"]) {
            json!({"jsonrpc": "2.0", "id": call["id"], "result": null, "error": {"code": -8, "message": "bad \u{1b}[2J param"}})
        } else {
            json!({"jsonrpc": "2.0", "id": call["id"], "result": "ok", "error": null})
        }
    };
    match request {
        Value::Array(calls) => Value::Array(calls.iter().rev().map(answer).collect()),
        call => answer(call),
    }
}

impl FakeNode {
    /// A node accepting `accepted` and answering with `behaviour`.
    fn new(accepted: &str, behaviour: Behaviour) -> Rc<Self> {
        Rc::new(Self {
            accepted: RefCell::new(accepted.into()),
            behaviour,
            calls: Cell::new(0),
            last_request: RefCell::default(),
        })
    }

    /// The HTTP response to the raw `request`.
    fn respond(&self, request: &[u8]) -> Vec<u8> {
        self.calls.set(self.calls.get() + 1);
        *self.last_request.borrow_mut() = request.to_vec();
        let text = String::from_utf8_lossy(request);
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        let expected = format!("Authorization: Basic {}", *base64::encode(self.accepted.borrow().as_bytes()));
        if !head.lines().any(|line| line == expected) {
            return b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n".to_vec();
        }
        let reply = serde_json::to_string(&(self.behaviour)(&serde_json::from_str(body).unwrap())).unwrap();
        format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{reply}", reply.len())
            .into_bytes()
    }
}

/// A connection to the fake node: the response is made when the request has been written.
struct FakeStream {
    /// The node.
    node: Rc<FakeNode>,
    /// The request written so far.
    sent: Vec<u8>,
    /// The response, once made.
    response: Option<io::Cursor<Vec<u8>>>,
}

impl Read for FakeStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.response.is_none() {
            self.response = Some(io::Cursor::new(self.node.respond(&self.sent)));
        }
        self.response.as_mut().unwrap().read(buffer)
    }
}

impl Write for FakeStream {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.sent.extend_from_slice(buffer);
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

/// Connects to the fake node; anything but RPC is a test failure.
struct FakeConnector(Rc<FakeNode>);

impl Connect for FakeConnector {
    type Stream = FakeStream;
    fn connect(&self, purpose: Purpose) -> Result<FakeStream, ConnectError> {
        assert_eq!(purpose, Purpose::Rpc);
        Ok(FakeStream { node: self.0.clone(), sent: Vec::new(), response: None })
    }
}

/// Writes the cookie file.
#[expect(clippy::disallowed_methods, reason = "the test plays the node writing its cookie")]
fn write_cookie(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

/// A client of `node` with `password`, and the cookie in `dir`.
fn client(node: &Rc<FakeNode>, dir: &TempDir, password: Option<(&str, &str)>) -> Client<FakeConnector> {
    client_at(node, dir, password, true)
}

/// A client of `node` with `password` and the cookie in `dir`, its node on this machine or not.
fn client_at(node: &Rc<FakeNode>, dir: &TempDir, password: Option<(&str, &str)>, local: bool) -> Client<FakeConnector> {
    let auth = Auth {
        password: password.map(|(user, password)| (user.to_owned(), Secret::new(password.to_owned()))),
        cookie: dir.path().join(".cookie"),
        local,
    };
    Client::new(FakeConnector(node.clone()), "127.0.0.1:8332".to_owned(), auth)
}

/// A method off the allowlist is refused without any request.
#[test]
fn unlisted_methods_send_nothing() {
    let dir = TempDir::new("rpc-allow");
    let node = FakeNode::new("u:p", answer_ok);
    let client = client(&node, &dir, Some(("u", "p")));
    for method in ["stop", "sendrawtransaction", "setban", "invalidateblock", "dumpprivkey", "GETBLOCK"] {
        assert!(matches!(client.call(method, json!([])), Err(RpcError::NotAllowed(_))), "{method}");
    }
    assert!(matches!(client.batch(&[("uptime", json!([])), ("stop", json!([]))]), Err(RpcError::NotAllowed(_))));
    assert_eq!(node.calls.get(), 0);
}

/// The allowlist is sorted and read-only by name, and the whitelist lines name every method.
#[test]
fn allowlist() {
    let mut sorted = ALLOWED_METHODS;
    sorted.sort_unstable();
    assert_eq!(sorted, ALLOWED_METHODS);
    assert!(
        ALLOWED_METHODS
            .iter()
            .all(|m| m.starts_with("get") || ["estimatesmartfee", "listbanned", "uptime"].contains(m))
    );
    let lines = whitelist_lines("bitcoindtop");
    assert!(lines.starts_with("rpcwhitelist=bitcoindtop:estimatesmartfee,getaddrmaninfo,"));
    assert!(lines.ends_with(",uptime\nrpcwhitelistdefault=0\n"));
}

/// The README shows exactly the lines the code generates, each pair in a code block of its own, so
/// they can't drift and the block can't swallow the text after it.
#[test]
fn readme_has_the_whitelist() {
    let readme = include_str!("../../README.md");
    for lines in [whitelist_lines("bitcoindtop"), whitelist_lines_in_use("bitcoindtop")] {
        assert!(readme.contains(&format!("```ini\n{lines}```\n")), "README.md lacks, or doesn't fence:\n{lines}");
    }
}

/// The methods not called yet are all allowed ones, and the shorter line keeps the other 16.
#[test]
fn methods_not_called_yet() {
    assert!(NOT_CALLED_YET.iter().all(|m| ALLOWED_METHODS.contains(m)));
    let line = whitelist_lines_in_use("bitcoindtop");
    assert_eq!(line.matches(',').count() + 1, ALLOWED_METHODS.len() - NOT_CALLED_YET.len());
    assert!(NOT_CALLED_YET.iter().all(|m| !line.contains(&format!("{m},")) && !line.contains(&format!("{m}\n"))));
}

/// The request is JSON-RPC 2.0 with the password's header, and the result comes back.
#[test]
fn call_with_password() {
    let dir = TempDir::new("rpc-call");
    let node = FakeNode::new("alice:pw", answer_ok);
    let client = client(&node, &dir, Some(("alice", "pw")));
    assert_eq!(client.call("uptime", json!([])).unwrap(), json!("ok"));
    let request = String::from_utf8(node.last_request.borrow().clone()).unwrap();
    assert!(request.starts_with("POST / HTTP/1.1\r\nHost: 127.0.0.1:8332\r\n"), "{request}");
    assert!(request.contains("Content-Type: application/json\r\n"));
    assert!(request.ends_with(r#"{"id":1,"jsonrpc":"2.0","method":"uptime","params":[]}"#), "{request}");
}

/// A batch matches answers to calls by id, whatever their order, and one error doesn't fail the rest;
/// the node's message is made safe to show.
#[test]
fn batches() {
    let dir = TempDir::new("rpc-batch");
    let node = FakeNode::new("u:p", answer_ok);
    let client = client(&node, &dir, Some(("u", "p")));
    let results =
        client.batch(&[("uptime", json!([])), ("uptime", json!(["fail"])), ("getbestblockhash", json!([]))]).unwrap();
    assert_eq!(node.calls.get(), 1);
    assert_eq!(results.len(), 3);
    assert_eq!(results[0].as_ref().unwrap(), &json!("ok"));
    let error = results[1].as_ref().unwrap_err();
    assert_eq!(error.to_string(), "the node answered error -8: bad \\u{1b}[2J param");
    assert_eq!(results[2].as_ref().unwrap(), &json!("ok"));
    assert!(client.batch(&[]).unwrap().is_empty());
    assert_eq!(node.calls.get(), 1);
}

/// A batch refused whole, with one error object instead of an array, fails with the node's error,
/// read straight into types as from a generic batch.
#[test]
fn batch_refused_whole() {
    let dir = TempDir::new("rpc-batch-refused");
    let node = FakeNode::new(
        "u:p",
        |_| json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32600, "message": "batch too large"}}),
    );
    let client = client(&node, &dir, Some(("u", "p")));
    for error in [
        client.request_batch(&[types::Uptime, types::Uptime]).unwrap_err(),
        client.batch(&[("uptime", json!([]))]).unwrap_err(),
    ] {
        assert!(matches!(&error, RpcError::Node { code: -32600, message } if message == "batch too large"), "{error}");
    }
}

/// A new cookie after the node restarts is picked up: one retry, then used directly
/// (`test_new_cookie_after_bitcoind_restart_is_picked_up`).
#[test]
fn new_cookie_after_restart() {
    let dir = TempDir::new("rpc-restart");
    write_cookie(&dir.path().join(".cookie"), "__cookie__:first");
    let node = FakeNode::new("__cookie__:first", answer_ok);
    let client = client(&node, &dir, None);
    client.call("uptime", json!([])).unwrap();
    write_cookie(&dir.path().join(".cookie"), "__cookie__:second");
    *node.accepted.borrow_mut() = "__cookie__:second".into();
    client.call("uptime", json!([])).unwrap();
    client.call("uptime", json!([])).unwrap();
    assert_eq!(node.calls.get(), 4);
}

/// A cookie written after startup is found (`test_cookie_created_after_startup_is_picked_up`).
#[test]
fn cookie_created_later() {
    let dir = TempDir::new("rpc-late");
    let node = FakeNode::new("__cookie__:late", answer_ok);
    let client = client(&node, &dir, None);
    write_cookie(&dir.path().join(".cookie"), "__cookie__:late\n");
    client.call("uptime", json!([])).unwrap();
}

/// A refused password is an error, even on this machine with a cookie the node would take: the
/// cookie has every right on the node, and the user is the one `rpcwhitelist` limits.
#[test]
fn password_never_falls_back_to_cookie() {
    let dir = TempDir::new("rpc-fallback");
    write_cookie(&dir.path().join(".cookie"), "__cookie__:abc");
    let node = FakeNode::new("__cookie__:abc", answer_ok);
    let client = client(&node, &dir, Some(("alice", "wrong")));
    let error = client.call("uptime", json!([])).unwrap_err();
    assert!(matches!(error, RpcError::Unauthorized { cookie_used: false, password: true, .. }), "{error:?}");
    assert!(error.to_string().contains("refused the user and password"), "{error}");
    assert_eq!(node.calls.get(), 1);
    let last = String::from_utf8_lossy(&node.last_request.borrow()).into_owned();
    assert!(!last.contains("X19jb29raWVfXzphYmM"), "{last}");
}

/// The cookie never leaves this machine: a node elsewhere gets no cookie, neither at first nor after
/// a refused password, and the refusal is reported.
#[test]
fn cookie_stays_local() {
    let dir = TempDir::new("rpc-remote");
    write_cookie(&dir.path().join(".cookie"), "__cookie__:abc");
    let node = FakeNode::new("__cookie__:abc", answer_ok);
    let client = client_at(&node, &dir, Some(("alice", "wrong")), false);
    let error = client.call("uptime", json!([])).unwrap_err();
    assert!(matches!(error, RpcError::Unauthorized { cookie_used: false, password: true, .. }));
    assert_eq!(node.calls.get(), 1);
    let client = client_at(&node, &dir, None, false);
    let error = client.call("uptime", json!([])).unwrap_err();
    assert!(matches!(error, RpcError::Unauthorized { cookie_used: false, password: false, .. }));
    assert!(error.to_string().contains("--rpc-user and BITCOIN_RPC_PASSWORD"), "{error}");
    let last = String::from_utf8_lossy(&node.last_request.borrow()).into_owned();
    assert!(!last.contains("X19jb29raWVfXzphYmM") && !last.contains("Authorization"), "{last}");
}

/// An unchanged refused cookie isn't retried, and the error says where it is
/// (`test_unchanged_rejected_cookie_is_not_retried`).
#[test]
fn unchanged_cookie_not_retried() {
    let dir = TempDir::new("rpc-stale");
    write_cookie(&dir.path().join(".cookie"), "__cookie__:stale");
    let node = FakeNode::new("__cookie__:other", answer_ok);
    let client = client(&node, &dir, None);
    let error = client.call("uptime", json!([])).unwrap_err();
    assert!(matches!(error, RpcError::Unauthorized { cookie_found: true, .. }));
    assert!(error.to_string().contains("refused the credentials"), "{error}");
    assert_eq!(node.calls.get(), 1);
}

/// Responses that aren't JSON-RPC objects are errors (`test_non_json_body_raises_rpc_error`,
/// `test_non_object_json_raises_rpc_error`), and so is a mismatched id.
#[test]
fn malformed_responses() {
    assert!(matches!(parse_reply(b"<html>proxy error</html>", 1), Err(RpcError::Malformed("the response isn't JSON"))));
    assert!(matches!(parse_reply(b"[1, 2]", 1), Err(RpcError::Malformed(_))));
    assert!(matches!(parse_reply(br#"{"id": 2, "result": 1}"#, 1), Err(RpcError::Malformed(_))));
    assert!(matches!(parse_reply(br#"{"id": 1}"#, 1), Err(RpcError::Malformed(_))));
    assert_eq!(parse_reply(br#"{"id": 1, "result": null, "error": null}"#, 1).unwrap(), Value::Null);
    let batch = parse_batch(br#"[{"id": 1, "result": 5}]"#, &[1, 2]).unwrap();
    assert!(matches!(batch[1], Err(RpcError::Malformed("missing from the batch's response"))));
    assert!(matches!(
        parse_batch(br#"{"id": null, "error": {"code": -32700, "message": "Parse error"}}"#, &[1]),
        Err(RpcError::Node { code: -32700, .. })
    ));
}

/// Credentials never reach the log, and errors never show them.
#[test]
fn credentials_are_registered_secrets() {
    let dir = TempDir::new("rpc-secrets");
    let node = FakeNode::new("u:p", answer_ok);
    let client = client(&node, &dir, Some(("rpcuser", "unique-rpc-password-7c1")));
    let header = client.lock_auth().header.clone().unwrap();
    assert_eq!(format!("{header:?} {header}"), "*** ***");
    let error = client.call("uptime", json!([])).unwrap_err();
    assert!(!error.to_string().contains("unique-rpc-password-7c1"));
}

/// A configured password is masked in the log exactly, even with a user name holding a `:`, which
/// the settings refuse but the client takes as given.
#[test]
fn password_masked_whatever_the_user() {
    let dir = TempDir::new("rpc-mask");
    let node = FakeNode::new("u:p", answer_ok);
    let _client = client(&node, &dir, Some(("alice:bob", "unique-rpc-password-3e9")));
    let masked = crate::log::mask("the password unique-rpc-password-3e9 alone");
    assert!(!masked.contains("unique-rpc-password-3e9"), "{masked}");
}

/// The `result` of the recorded response to `method`.
fn recorded(method: &str) -> Value {
    let text = match method {
        "getnetworkinfo" => include_str!("../../tests/fixtures/core/getnetworkinfo.json"),
        "getblockchaininfo" => include_str!("../../tests/fixtures/core/getblockchaininfo.json"),
        _ => return Value::Null,
    };
    serde_json::from_str::<Value>(text).unwrap()["result"].clone()
}

/// Answers `getnetworkinfo` and `getblockchaininfo` with the recorded responses.
fn answer_node(request: &Value) -> Value {
    let answer = |call: &Value| {
        let result = recorded(call["method"].as_str().unwrap_or_default());
        json!({"jsonrpc": "2.0", "id": call["id"], "result": result, "error": null})
    };
    match request {
        Value::Array(calls) => Value::Array(calls.iter().map(answer).collect()),
        call => answer(call),
    }
}

/// Answers `getnetworkinfo` as a 30.2 node.
fn answer_old_node(request: &Value) -> Value {
    let calls = request.as_array().unwrap();
    Value::Array(calls.iter().map(|call| json!({"id": call["id"], "result": {"version": 300200, "chain": "main", "blocks": 1}, "error": null})).collect())
}

/// The startup check reads both calls in one request and finds the version, the chain and the proxy;
/// an old node gets the version message.
#[test]
fn startup_check() {
    let dir = TempDir::new("rpc-startup");
    let node = FakeNode::new("u:p", answer_node);
    let status = info::check_node(&client(&node, &dir, Some(("u", "p")))).unwrap();
    assert_eq!(node.calls.get(), 1);
    assert_eq!(status.version, 310_000);
    assert_eq!(status.chain, "main");
    assert!(status.to_string().starts_with("Bitcoin Core 31.0.0 on main, at block "));
    assert_eq!(status.tor_proxy.unwrap().to_string(), "127.0.0.1:9050");

    let old = FakeNode::new("u:p", answer_old_node);
    let error = info::check_node(&client(&old, &dir, Some(("u", "p")))).unwrap_err();
    assert!(matches!(error, info::StartupError::TooOld(_)));
    assert!(error.to_string().contains("30.2.0"));
}

/// Answers as a node would, with 4 MiB of padding in `getnetworkinfo`.
fn answer_bloated(request: &Value) -> Value {
    let mut answer = answer_node(request);
    answer[0]["result"]["padding"] = Value::Array(vec![json!(0); 2 * 1024 * 1024]);
    answer
}

/// A startup answer far larger than a real one is refused at its size, not read into memory.
#[test]
fn startup_bounded() {
    let dir = TempDir::new("rpc-startup-bounded");
    let node = FakeNode::new("u:p", answer_bloated);
    let error = info::check_node(&client(&node, &dir, Some(("u", "p")))).unwrap_err();
    assert!(matches!(error, info::StartupError::Rpc(RpcError::Http(_))), "{error}");
}

/// Typed calls read their answers straight into the types, singly and in a batch.
#[test]
fn typed_requests() {
    let dir = TempDir::new("rpc-typed");
    let node = FakeNode::new("u:p", answer_node);
    let client = client(&node, &dir, Some(("u", "p")));
    let info = client.request(&types::GetNetworkInfo).unwrap();
    assert_eq!(info.version, 310_000);
    let chains = client.request_batch(&[types::GetBlockchainInfo, types::GetBlockchainInfo]).unwrap();
    assert!(chains.iter().all(|chain| chain.as_ref().unwrap().chain == "main"));
    assert_eq!(node.calls.get(), 2);
    // An answer of the wrong shape names the method.
    let error = client.request(&types::Uptime).unwrap_err();
    assert!(matches!(error, RpcError::Decode { method: "uptime", .. }), "{error}");
}

/// The peers asked alone and the startup batch get smaller bodies than other answers, a block
/// template a larger one.
#[test]
fn body_limits() {
    assert_eq!(body_limit(&["getpeerinfo"]), limits::PEERS_BODY_BYTES);
    assert_eq!(body_limit(&["getpeerinfo", "getnetworkinfo"]), limits::RPC_BODY_BYTES);
    assert_eq!(body_limit(&["getblocktemplate"]), limits::TEMPLATE_BODY_BYTES);
    assert_eq!(body_limit(&["getblockchaininfo"]), limits::RPC_BODY_BYTES);
    assert_eq!(body_limit(&info::STARTUP_METHODS), limits::STARTUP_BODY_BYTES);
}
