//! The text of a record: its timestamp and its one line.
//!
//! Times are written in UTC with millisecond precision, as ISO 8601 with a `Z`, such as
//! `2026-11-03T22:41:07.123Z`. UTC needs no time zone database, so there is nothing to parse and no
//! system call to make, and records from the node and from another machine line up without
//! conversion. The calendar arithmetic is in [`crate::time`].

use std::time::{SystemTime, UNIX_EPOCH};

use super::Level;

/// Seconds in a day.
const SECONDS_PER_DAY: u64 = 86_400;

/// `time` as `YYYY-MM-DDThh:mm:ss.mmmZ`. A time before 1970, which only a badly set clock gives,
/// is written as the start of 1970.
pub(super) fn timestamp(time: SystemTime) -> String {
    let since_epoch = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let seconds = since_epoch.as_secs();
    let (year, month, day) = crate::time::civil_from_days(seconds / SECONDS_PER_DAY);
    let of_day = seconds % SECONDS_PER_DAY;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        of_day / 3600,
        of_day % 3600 / 60,
        of_day % 60,
        since_epoch.subsec_millis()
    )
}

/// One record as written to the file, ending with a newline. Every part must already be sanitised.
pub(super) fn record(time: &str, level: Level, thread: &str, target: &str, message: &str) -> String {
    format!("{time} {} [{thread}] {target}: {message}\n", level.label())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// The timestamp of `seconds` and `millis` after the epoch.
    fn at(seconds: u64, millis: u64) -> String {
        timestamp(UNIX_EPOCH + Duration::from_secs(seconds) + Duration::from_millis(millis))
    }

    /// Known dates, including leap days and the turn of centuries.
    #[test]
    fn timestamps() {
        assert_eq!(at(0, 0), "1970-01-01T00:00:00.000Z");
        assert_eq!(at(951_782_400, 5), "2000-02-29T00:00:00.005Z");
        assert_eq!(at(1_709_208_000, 999), "2024-02-29T12:00:00.999Z");
        assert_eq!(at(4_107_542_399, 0), "2100-02-28T23:59:59.000Z");
        assert_eq!(at(4_107_542_400, 0), "2100-03-01T00:00:00.000Z");
        assert_eq!(at(1_793_745_667, 123), "2026-11-03T22:41:07.123Z");
    }

    /// A time before the epoch is written as the epoch.
    #[test]
    fn before_epoch() {
        assert_eq!(timestamp(UNIX_EPOCH - Duration::from_secs(10)), "1970-01-01T00:00:00.000Z");
    }

    /// A record is one line with every part in order.
    #[test]
    fn record_line() {
        assert_eq!(
            record("2026-11-03T22:41:07.123Z", Level::Warning, "collector", "bitcoindtop::collector", "failed"),
            "2026-11-03T22:41:07.123Z WARN [collector] bitcoindtop::collector: failed\n"
        );
    }
}
