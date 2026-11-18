//! The process-wide logger under `--hide-addresses`, and the configured credentials masked for the
//! whole session. A test of its own, because the flag and the logger are set once per
//! process.

mod common;

use bitcoindtop::log::{self, Level, Settings};
use bitcoindtop::net::connector::{Connector, Endpoints};
use bitcoindtop::rpc::{Auth, Client};
use bitcoindtop::secret::Secret;
use common::TempDir;

#[test]
fn hidden_addresses_and_lasting_credentials() {
    let dir = TempDir::new("log-hidden");
    let path = dir.path().join("bitcoindtop.log");
    log::hide_addresses();
    log::init(&Settings { level: Level::Trace, path: path.clone(), own_dir: None }).unwrap();

    // Addresses are masked in the file and in the in-app log.
    let onion = "abcdefghijklmnopqrstuvwxyz234567abcdefghijklmnopqrstuvwx.onion";
    bitcoindtop::warn!("peer 198.51.100.7:8333 and {onion} misbehaved");
    bitcoindtop::trace!(r#"getpeerinfo response: [{{"addr":"203.0.113.9:40001","addrbind":"192.0.2.1:8333"}}]"#);

    // The configured password, as the client registers it, stays masked after many cookies.
    let password = "configured-pw-5d1e";
    let client = Client::new(
        Connector::new(Endpoints::default()),
        "127.0.0.1:8332".to_owned(),
        Auth {
            password: Some(("satoshi".to_owned(), Secret::new(password.to_owned()))),
            cookie: dir.path().join(".cookie"),
            local: true,
        },
    );
    for i in 0..200 {
        log::register_secret(&Secret::new(format!("__cookie__:{i:064x}")));
    }
    bitcoindtop::warn!("leaked {password}");
    drop(client);

    assert_eq!(log::finish(), None);
    let text = common::read(&path);
    let recent: Vec<String> = log::recent::recent().into_iter().map(|r| r.message).collect();
    for shown in std::iter::once(text.as_str()).chain(recent.iter().map(String::as_str)) {
        for leak in ["198.51.100.7", ".onion", "203.0.113.9", "192.0.2.1", password] {
            assert!(!shown.contains(leak), "{leak} in {shown}");
        }
    }
    assert!(text.contains("misbehaved") && text.contains("getpeerinfo response"), "{text}");
    assert_eq!(recent.len(), 2, "{recent:?}");
}
