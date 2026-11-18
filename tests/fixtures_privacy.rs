//! The recorded fixtures carry nothing that could identify a node or a person: every IPv4 address
//! is a loopback, private or documentation address, and no path names a real home directory. The
//! node's log is checked the same way.

#![expect(clippy::unwrap_used, reason = "the test fails on a fixture it can't read")]

use std::path::{Path, PathBuf};

/// Every file under `dir`, recursively.
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.push(path);
        }
    }
    found
}

/// Whether `ip` is loopback, private, link-local, unspecified or reserved for documentation.
fn harmless(ip: [u8; 4]) -> bool {
    matches!(
        ip,
        [0 | 10 | 127, ..]
            | [169, 254, ..]
            | [172, 16..=31, ..]
            | [192, 168, ..]
            | [192, 0, 2, _]
            | [198, 51, 100, _]
            | [203, 0, 113, _]
            | [255, 255, 255, 255]
    )
}

/// The dotted quads in `text`.
fn ipv4(text: &str) -> Vec<[u8; 4]> {
    text.split(|c: char| !c.is_ascii_digit() && c != '.')
        .filter_map(|token| {
            let parts: Vec<u8> = token.split('.').map(|part| part.parse().ok()).collect::<Option<_>>()?;
            <[u8; 4]>::try_from(parts).ok()
        })
        .collect()
}

#[test]
fn fixtures_hold_no_identifying_data() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut checked = 0;
    for path in files(&root) {
        // A fixture that can't be read fails the test rather than pass unchecked.
        let text = bitcoindtop::io::read_file_to_string(&path, 8 << 20).unwrap();
        for ip in ipv4(&text) {
            assert!(harmless(ip), "{}: {ip:?}", path.display());
        }
        for marker in ["/Users/", "C:\\\\Users"] {
            assert!(!text.contains(marker), "{}: {marker}", path.display());
        }
        for home in text.match_indices("/home/").map(|(i, _)| text.get(i..).unwrap_or_default()) {
            assert!(home.starts_with("/home/satoshi"), "{}: {}", path.display(), home.get(..30).unwrap_or(home));
        }
        checked += 1;
    }
    assert!(checked >= 25, "only {checked} fixtures checked");
}

#[test]
fn the_check_can_fail() {
    assert!(!harmless([8, 8, 8, 8]));
    assert_eq!(ipv4("peer 203.0.113.24:8333 and 1.2.3"), [[203, 0, 113, 24]]);
}
