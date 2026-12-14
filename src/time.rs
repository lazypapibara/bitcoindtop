//! Calendar dates from Unix time, in UTC, without a time zone database.

/// Seconds in a day.
pub const SECONDS_PER_DAY: u64 = 86_400;

/// The year, month (1–12) and day (1–31) of the day `days` after 1970-01-01.
///
/// Counts in 400-year eras of 146,097 days, with years starting on 1 March so the leap day falls
/// at the end; see <https://howardhinnant.github.io/date_algorithms.html#civil_from_days>.
pub fn civil_from_days(days: u64) -> (u64, u64, u64) {
    // Shift the epoch from 1970-01-01 to 0000-03-01; saturating, so no input can overflow: the
    // arithmetic below stays far inside a u64 for any `z`.
    let z = days.saturating_add(719_468);
    let era = z / 146_097;
    let day_of_era = z % 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    // Months counted from March: 0 is March, 11 is February.
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 { month_from_march + 3 } else { month_from_march - 9 };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

/// The days from 1970-01-01 to `year`-`month`-`day`, for dates from 1970 to 9999 that exist; the
/// inverse of [`civil_from_days`]. Read from outside text (the node's log), so checked and
/// overflow-free.
pub fn days_from_civil(year: u64, month: u64, day: u64) -> Option<u64> {
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) || day == 0 {
        return None;
    }
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let length = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if day > length {
        return None;
    }
    // Years from 1 March, so the leap day falls at the end (as in civil_from_days).
    let year = if month <= 2 { year - 1 } else { year };
    let era = year / 400;
    let year_of_era = year % 400;
    let month_from_march = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month_from_march + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    (era * 146_097 + day_of_era).checked_sub(719_468)
}

/// The session clock: time since its first use, the same for every thread. Readings are timed
/// and scheduled on it, so the node's and the host's readers keep one pace and the graphs place
/// every reading in time.
pub fn session() -> std::time::Duration {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed()
}

/// The first time after `now` that is a whole multiple of `every` on the session clock: readers
/// wake on these, so readings at the same interval come together. `every` of zero gives `now`.
pub fn next_tick(now: std::time::Duration, every: std::time::Duration) -> std::time::Duration {
    let every = every.as_nanos();
    if every == 0 {
        return now;
    }
    let next = (now.as_nanos() / every).saturating_add(1).saturating_mul(every);
    std::time::Duration::from_nanos(u64::try_from(next).unwrap_or(u64::MAX))
}

/// Seconds since 1970 now, by the system clock; 0 if the clock is before 1970.
pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The date of `seconds` since 1970 as `YYYY-MM-DD`, in UTC.
pub fn date(seconds: u64) -> String {
    let (year, month, day) = civil_from_days(seconds / SECONDS_PER_DAY);
    format!("{year:04}-{month:02}-{day:02}")
}

/// The month and day of `seconds` since 1970 as `MM-DD`, in UTC.
pub fn month_day(seconds: u64) -> String {
    let (_, month, day) = civil_from_days(seconds / SECONDS_PER_DAY);
    format!("{month:02}-{day:02}")
}

/// Whether two times, in seconds since 1970, fall on the same day in UTC.
pub fn same_day(a: u64, b: u64) -> bool {
    a / SECONDS_PER_DAY == b / SECONDS_PER_DAY
}

/// The time of day of `seconds` since 1970 as `HH:MM:SS`, in UTC.
pub fn clock(seconds: u64) -> String {
    let in_day = seconds % SECONDS_PER_DAY;
    format!("{:02}:{:02}:{:02}", in_day / 3600, in_day % 3600 / 60, in_day % 60)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    /// Ticks fall on whole multiples of the interval, always after now.
    #[test]
    fn ticks() {
        let s = Duration::from_secs;
        assert_eq!(next_tick(s(0), s(2)), s(2));
        assert_eq!(next_tick(Duration::from_millis(3900), s(2)), s(4));
        assert_eq!(next_tick(s(4), s(2)), s(6));
        assert_eq!(next_tick(s(7), s(10)), s(10));
        assert_eq!(next_tick(s(7), Duration::ZERO), s(7));
        assert!(session() <= session());
    }

    use super::*;

    /// Any day count gives a date, the largest too, without overflowing.
    #[test]
    fn civil_from_any_days() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_000), (2024, 10, 4));
        let (year, month, day) = civil_from_days(u64::MAX);
        assert!(year > 1970 && (1..=12).contains(&month) && (1..=31).contains(&day));
    }

    /// The time of day.
    #[test]
    fn clocks() {
        assert_eq!(clock(0), "00:00:00");
        assert_eq!(clock(86_399), "23:59:59");
        assert_eq!(clock(1_800_000_000), "08:00:00");
    }

    /// The month and day, and which times share a day: midnight UTC starts the next one.
    #[test]
    fn days() {
        assert_eq!(month_day(0), "01-01");
        assert_eq!(month_day(1_800_000_000), "01-15");
        let midnight = 1_800_000_000 - 8 * 3600 + SECONDS_PER_DAY;
        assert!(same_day(1_800_000_000, midnight - 1));
        assert!(!same_day(1_800_000_000, midnight));
        assert!(!same_day(midnight - 1, midnight));
    }

    /// Every day for 500 years follows the one before it: no gaps, no repeats.
    #[test]
    fn days_are_consecutive() {
        let mut previous = civil_from_days(0);
        for days in 1..(500 * 366) {
            let current = civil_from_days(days);
            let next_day = (previous.0, previous.1, previous.2 + 1);
            let next_month = (previous.0, previous.1 + 1, 1);
            let next_year = (previous.0 + 1, 1, 1);
            assert!(current == next_day || current == next_month || current == next_year, "{previous:?} → {current:?}");
            previous = current;
        }
    }

    /// Days from dates are the inverse of dates from days, and impossible dates are refused.
    #[test]
    fn days_from_dates() {
        for days in (0..2_900_000).step_by(997) {
            let (year, month, day) = civil_from_days(days);
            assert_eq!(days_from_civil(year, month, day), Some(days), "{year}-{month}-{day}");
        }
        assert_eq!(days_from_civil(2000, 2, 29), Some(11_016));
        assert_eq!(days_from_civil(1900 + 100, 2, 30), None);
        assert_eq!(days_from_civil(2026, 2, 29), None);
        assert_eq!(days_from_civil(1969, 12, 31), None);
        assert_eq!(days_from_civil(2026, 13, 1), None);
        assert_eq!(days_from_civil(u64::MAX, 1, 1), None);
    }

    /// Dates of known days.
    #[test]
    fn dates() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(951_782_400), "2000-02-29");
        assert_eq!(date(1_767_225_600 + 10 * SECONDS_PER_DAY), "2026-01-11");
    }
}
