//! The mining pool named in a block's coinbase, ported from the original's `miner_tag`.
//!
//! Pools write a tag such as `/F2Pool/` or `Mined by AntPool` between binary fields of the coinbase
//! input script. Known names are matched first, then a `/slash-delimited/` tag, then the longest run
//! of readable text. The result is plain printable ASCII of at most [`MAX_TAG_CHARS`] characters, so
//! nothing from the coinbase can act on the terminal.

/// Pool names as they appear in coinbase tags, checked in order, with the name to show.
const KNOWN_POOLS: [(&str, &str); 21] = [
    ("Foundry USA", "Foundry USA"),
    ("AntPool", "AntPool"),
    ("F2Pool", "F2Pool"),
    ("ViaBTC", "ViaBTC"),
    ("MARA", "MARA Pool"),
    ("SpiderPool", "SpiderPool"),
    ("Binance", "Binance Pool"),
    ("Luxor", "Luxor"),
    ("SECPOOL", "SECPOOL"),
    ("OCEAN", "OCEAN"),
    ("Braiins", "Braiins"),
    ("slush", "Braiins"),
    ("btccom", "BTC.com"),
    ("BTC.com", "BTC.com"),
    ("Poolin", "Poolin"),
    ("SBICrypto", "SBI Crypto"),
    ("EMCD", "EMCD"),
    ("WhitePool", "WhitePool"),
    ("NiceHash", "NiceHash"),
    ("ULTIMUS", "ULTIMUSPOOL"),
    ("KuCoin", "KuCoin Pool"),
];

/// The longest tag shown for an unknown pool.
pub const MAX_TAG_CHARS: usize = 16;

/// The shortest run of printable characters that counts as text.
const MIN_RUN: usize = 4;

/// The most hexadecimal digits of a coinbase script looked at: consensus allows 100 bytes.
const SCRIPT_HEX_DIGITS: usize = 200;

/// The pool that mined a block, from its coinbase script in hexadecimal; `?` if nothing readable.
/// Past consensus's 100 bytes the script is cut, so a long one costs no more than a valid one.
pub fn miner(coinbase_hex: &str) -> String {
    // A cut inside a character leaves text that isn't hexadecimal anyway.
    let Some(hex) = coinbase_hex.get(..coinbase_hex.len().min(SCRIPT_HEX_DIGITS)) else { return "?".to_owned() };
    let Some(raw) = decode_hex(hex) else { return "?".to_owned() };
    let runs: Vec<String> = raw
        .split(|byte| !(0x20..=0x7e).contains(byte))
        .filter(|run| run.len() >= MIN_RUN)
        .map(|run| String::from_utf8_lossy(run).trim().to_owned())
        .collect();
    let text = runs.join(" ");
    if let Some((_, name)) = KNOWN_POOLS.iter().find(|(needle, _)| text.contains(needle)) {
        return (*name).to_owned();
    }
    if let Some(tag) = slash_tag(&text) {
        return tag.split('#').next().unwrap_or_default().trim().chars().take(MAX_TAG_CHARS).collect();
    }
    let longest = runs.iter().max_by_key(|run| run.len()).map_or("", String::as_str);
    let tag: String = longest.chars().take(MAX_TAG_CHARS).collect();
    if tag.is_empty() { "?".to_owned() } else { tag }
}

/// The first `/tag/` with at least three characters and no slash inside.
fn slash_tag(text: &str) -> Option<&str> {
    let mut parts = text.split('/');
    parts.next();
    let candidates: Vec<&str> = parts.collect();
    // Every part between two slashes, except the last, which has no closing slash.
    candidates.iter().take(candidates.len().saturating_sub(1)).copied().find(|part| part.chars().count() >= 3)
}

/// The bytes of a hexadecimal string, or `None` if it isn't one.
fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    hex.as_bytes()
        .chunks(2)
        .map(|pair| std::str::from_utf8(pair).ok().and_then(|pair| u8::from_str_radix(pair, 16).ok()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A script longer than consensus allows is read up to its 100th byte: a tag past it is lost,
    /// one before it found.
    #[test]
    fn long_scripts_cut() {
        let tag = |at: usize| format!("{}{}", "00".repeat(at), tag_hex(&[b"/Pool/"]));
        assert_eq!(miner(&tag(90)), "Pool");
        assert_eq!(miner(&format!("{}{}", tag(0), "00".repeat(5000))), "Pool");
        assert_eq!(miner(&tag(100)), "?");
        assert_eq!(miner(&format!("{}é", "0".repeat(199))), "?");
    }

    /// Hexadecimal of the concatenated `parts`.
    fn tag_hex(parts: &[&[u8]]) -> String {
        parts.concat().iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The original's `test_real_coinbases`: coinbases of mainnet blocks 971267–971274.
    #[test]
    fn real_coinbases() {
        for (pool, coinbase) in [
            (
                "F2Pool",
                "0305d20e2cfabe6d6d2343e7f86cd932cc70ff31c29327addb35bec10f9735cb65e24ee1743c66c45710000000f09f909f092f4632506f6f6c2f6500000000000000000000000000000000000000000000000000000000000000000000000500e3b403a8",
            ),
            (
                "MARA Pool",
                "0309d20e04e15ace6a7c204d415241204d61646520696e2055534120f09f87baf09f87b8207c763035148fdd6bf30000000000ffffffff",
            ),
            (
                "AntPool",
                "0304d20e194d696e656420627920416e74506f6f6c207800720113e0dca3fabe6d6dc17cfa5c58e843987bfe41039e782a063828ffdd4db4542d1931ecd4892d56f4100000000000000000011e40b5feba6ac29c787b",
            ),
            (
                "BTC.com",
                "0303d20e0e627463636f6d7d00420412b9edbffabe6d6d6b416a8ac23f34b673d918c97bee0e34bcb701a8519ec8d8449ada149356747510000000000000000000a2f1ab65000000000000",
            ),
            (
                "Foundry USA",
                "0307d20e049dc577592f466f756e6472792055534120506f6f6c202364726f70676f6c642f160a76560000177ad4040100",
            ),
        ] {
            assert_eq!(miner(coinbase), pool);
        }
    }

    /// `test_unknown_pool_slash_tag`, `test_unknown_pool_falls_back_to_longest_text` and
    /// `test_nothing_readable`.
    #[test]
    fn unknown_pools() {
        assert_eq!(miner(&tag_hex(&[b"\x03\x01\x02\x03", b"\x10/SomeNewPool #42/\x00"])), "SomeNewPool");
        assert_eq!(miner(&tag_hex(&[b"\x03abc\x00", b"hello miner\x00\xff"])), "hello miner");
        assert_eq!(miner(&tag_hex(&[b"\x03\x01\x02\x03\xff"])), "?");
        assert_eq!(miner("not hex"), "?");
    }

    /// Escape sequences can't come through: only printable ASCII is ever kept.
    #[test]
    fn only_printable_text() {
        let tag = miner(&tag_hex(&[b"\x1b[2J/Evil\x1b]0;title\x07Pool/"]));
        assert!(tag.chars().all(|c| (' '..='~').contains(&c)), "{tag:?}");
    }
}
