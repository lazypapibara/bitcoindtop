//! Text for numbers, sizes, durations and amounts, ported from the original's `formatting.py`.
//! Pure functions with no knowledge of the screen; the UI chooses which to use where.

use crate::price::Currency;

/// Binary size units, from KB up.
const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];

/// What a size or a rate that can't be one, negative or not a finite number, is shown as.
const NOT_A_SIZE: &str = "–";

/// A size in binary units: `0 B`, `1023 B`, `2 MB`, with `decimals` from KB up; terabytes always get
/// one decimal. `–` for a negative or non-finite number.
pub fn bytes(num: f64, decimals: usize) -> String {
    if !num.is_finite() || num < 0.0 {
        return NOT_A_SIZE.to_owned();
    }
    // Without the sign of -0.
    let num = num.abs();
    if num < 1024.0 {
        return format!("{num:.0} B");
    }
    let mut value = num;
    for unit in UNITS.iter().take(3) {
        value /= 1024.0;
        if value < 1024.0 {
            return format!("{value:.decimals$} {unit}");
        }
    }
    format!("{:.1} TB", value / 1024.0)
}

/// A transfer rate with one decimal from KB/s up: `312 B/s`, `1.2 MB/s`. `–` for a negative or
/// non-finite number.
pub fn rate(bytes_per_second: f64) -> String {
    if !bytes_per_second.is_finite() || bytes_per_second < 0.0 {
        return NOT_A_SIZE.to_owned();
    }
    let bytes_per_second = bytes_per_second.abs();
    if bytes_per_second < 1024.0 {
        return format!("{bytes_per_second:.0} B/s");
    }
    let mut value = bytes_per_second;
    for unit in ["KB", "MB"] {
        value /= 1024.0;
        if value < 1024.0 {
            return format!("{value:.1} {unit}/s");
        }
    }
    format!("{:.1} GB/s", value / 1024.0)
}

/// `text` fitted into `width` characters by eliding its middle with `…`, so both ends of an
/// address stay readable.
pub fn shorten_middle(text: &str, width: usize) -> String {
    let count = text.chars().count();
    if count <= width {
        return text.to_owned();
    }
    if width < 5 {
        return text.chars().take(width).collect();
    }
    let head = width / 2;
    let tail = width - 1 - head;
    let start: String = text.chars().take(head).collect();
    let end: String = text.chars().skip(count - tail).collect();
    format!("{start}…{end}")
}

/// A txid as its first and last four characters: `abcd...6789`.
pub fn txid(txid: &str) -> String {
    let count = txid.chars().count();
    if count < 8 {
        return txid.to_owned();
    }
    let start: String = txid.chars().take(4).collect();
    let end: String = txid.chars().skip(count - 4).collect();
    format!("{start}...{end}")
}

/// Time since the last block as `minutes:seconds`, or as a [`duration`] from an hour up (during the
/// initial sync).
pub fn time_since_block(seconds: u64) -> String {
    if seconds >= 3600 {
        return duration(seconds as f64);
    }
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// A block's age: `<1m`, `12m`, then a [`duration`] from an hour up.
pub fn age(seconds: f64) -> String {
    if seconds < 60.0 {
        return "<1m".to_owned();
    }
    if seconds < 3600.0 {
        return format!("{}m", whole_seconds(seconds) / 60);
    }
    duration(seconds)
}

/// A rough duration with the two largest units: `2d 3h`, `4h 05m`, `12m 30s`, `45s`.
pub fn duration(seconds: f64) -> String {
    let seconds = whole_seconds(seconds);
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    let (hours, rest) = (rest / 3600, rest % 3600);
    let (minutes, secs) = (rest / 60, rest % 60);
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {minutes:02}m")
    } else if minutes > 0 {
        format!("{minutes}m {secs:02}s")
    } else {
        format!("{secs}s")
    }
}

/// `seconds` cut to whole seconds, 0 for anything negative or not a number.
fn whole_seconds(seconds: f64) -> u64 {
    if seconds.is_finite() && seconds > 0.0 {
        // In range: the guard above, and `as` saturates at u64::MAX.
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "checked finite and positive; saturates"
        )]
        let whole = seconds as u64;
        whole
    } else {
        0
    }
}

/// An amount in `currency` with thousands separators: `$1,234,567`, `€0.42`, `1,234 CHF`.
pub fn fiat(amount: f64, currency: Currency, decimals: usize) -> String {
    let number = with_separators(&format!("{amount:.decimals$}"));
    match symbol(currency) {
        Some(symbol) => format!("{symbol}{number}"),
        None => format!("{number} {}", currency.code()),
    }
}

/// The column heading for amounts in `currency`: `US$` for dollars, the code otherwise.
pub fn fiat_label(currency: Currency) -> &'static str {
    match currency {
        Currency::Usd => "US$",
        other => other.code(),
    }
}

/// The symbol written before amounts in `currency`, if it has a short one.
fn symbol(currency: Currency) -> Option<&'static str> {
    match currency {
        Currency::Usd => Some("$"),
        Currency::Eur => Some("€"),
        Currency::Gbp => Some("£"),
        Currency::Jpy => Some("¥"),
        Currency::Cad => Some("C$"),
        Currency::Aud => Some("A$"),
        Currency::Chf => None,
    }
}

/// A count with commas between thousands: `1,234,567`.
pub fn count(n: u64) -> String {
    with_separators(&n.to_string())
}

/// `number` (as `-1234567.89`) with commas between thousands in its whole part.
fn with_separators(number: &str) -> String {
    let (sign, rest) = number.strip_prefix('-').map_or(("", number), |rest| ("-", rest));
    let (whole, fraction) = rest.split_once('.').map_or((rest, None), |(w, f)| (w, Some(f)));
    let mut grouped = String::with_capacity(whole.len() + whole.len() / 3);
    for (i, digit) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    match fraction {
        Some(fraction) => format!("{sign}{grouped}.{fraction}"),
        None => format!("{sign}{grouped}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The original's `test_format_bytes` and `test_format_bytes_with_decimals`.
    #[test]
    fn sizes() {
        for (num, expected) in [
            (0.0, "0 B"),
            (1023.0, "1023 B"),
            (1024.0, "1 KB"),
            (1536.0 * 1024.0, "2 MB"),
            (5.0 * 1024f64.powi(3), "5 GB"),
            (3.0 * 1024f64.powi(4), "3.0 TB"),
        ] {
            assert_eq!(bytes(num, 0), expected, "{num}");
        }
        assert_eq!((bytes(512.0, 1), bytes(8.1 * 1024f64.powi(3), 1)), ("512 B".into(), "8.1 GB".into()));
        for num in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            assert_eq!((bytes(num, 0), rate(num)), (NOT_A_SIZE.into(), NOT_A_SIZE.into()), "{num}");
        }
        assert_eq!((bytes(-0.0, 0), rate(-0.0)), ("0 B".into(), "0 B/s".into()));
    }

    /// The original's `test_format_rate`.
    #[test]
    fn rates() {
        for (value, expected) in [
            (0.0, "0 B/s"),
            (1023.0, "1023 B/s"),
            (1536.0, "1.5 KB/s"),
            (1.2 * 1024f64.powi(2), "1.2 MB/s"),
            (3.0 * 1024f64.powi(3), "3.0 GB/s"),
        ] {
            assert_eq!(rate(value), expected, "{value}");
        }
    }

    /// The original's `test_shorten_middle` and `test_format_txid`.
    #[test]
    fn shortening() {
        let address = "bc1q5th8w3yg2jjf5pvp439yue8nca39ql0hnxj54qvrdv0d8hxhf4pq44g9yt";
        assert_eq!(shorten_middle(address, 15), "bc1q5th…q44g9yt");
        assert_eq!(shorten_middle(address, 15).chars().count(), 15);
        assert_eq!(shorten_middle("short", 15), "short");
        assert_eq!(txid("abcdef0123456789"), "abcd...6789");
        assert_eq!(txid("short"), "short");
    }

    /// The original's `test_format_time_since_block`, `test_format_age` and `test_format_duration`.
    #[test]
    fn times() {
        assert_eq!(time_since_block(0), "0:00");
        assert_eq!(time_since_block(125), "2:05");
        assert_eq!(time_since_block(3599), "59:59");
        assert_eq!(time_since_block(3725), "1h 02m");
        assert_eq!(time_since_block(8_253_680 * 60), "5731d 17h");
        for (seconds, expected) in [(5.0, "<1m"), (59.9, "<1m"), (60.0, "1m"), (3599.0, "59m"), (3725.0, "1h 02m")] {
            assert_eq!(age(seconds), expected, "{seconds}");
        }
        for (seconds, expected) in [
            (0.0, "0s"),
            (45.9, "45s"),
            (750.0, "12m 30s"),
            (4.0 * 3600.0 + 300.0, "4h 05m"),
            (2.0 * 86400.0 + 3.0 * 3600.0 + 59.0 * 60.0, "2d 3h"),
            (-5.0, "0s"),
            (f64::NAN, "0s"),
        ] {
            assert_eq!(duration(seconds), expected, "{seconds}");
        }
    }

    /// The original's `test_format_fiat`, with bitcoindtop's currencies (SEK became CHF).
    #[test]
    fn amounts() {
        assert_eq!(fiat(1_234_567.4, Currency::Usd, 0), "$1,234,567");
        assert_eq!(fiat(0.425, Currency::Eur, 2), "€0.42");
        assert_eq!(fiat(1234.0, Currency::Chf, 0), "1,234 CHF");
        assert_eq!(fiat(-1234.5, Currency::Gbp, 1), "£-1,234.5");
        assert_eq!((fiat_label(Currency::Usd), fiat_label(Currency::Eur)), ("US$", "EUR"));
        assert_eq!(
            (count(0), count(999), count(1000), count(900_018)),
            ("0".into(), "999".into(), "1,000".into(), "900,018".into())
        );
    }
}
