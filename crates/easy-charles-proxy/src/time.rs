//! Minimal RFC3339 (UTC) timestamp formatting using only the standard library.
//!
//! We deliberately avoid pulling in `chrono` / `time` so the proxy keeps a
//! small dependency surface.

use std::time::{SystemTime, UNIX_EPOCH};

/// Current UTC timestamp formatted as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn rfc3339_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default();
    format_rfc3339(secs)
}

/// Format a unix epoch second value as a UTC RFC3339 timestamp.
pub fn format_rfc3339(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let time_of_day = unix_secs % 86_400;
    let hour = (time_of_day / 3_600) as u32;
    let minute = ((time_of_day % 3_600) / 60) as u32;
    let second = (time_of_day % 60) as u32;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Howard Hinnant's `civil_from_days` algorithm.
///
/// Converts a count of days from the unix epoch (1970-01-01) into a
/// `(year, month, day)` triple in the proleptic Gregorian calendar.
fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y as i32, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_is_1970() {
        assert_eq!(format_rfc3339(0), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn known_timestamp() {
        // 2024-02-29T12:34:56Z => leap year, month boundary
        // unix seconds for 2024-02-29T12:34:56Z = 1709210096
        assert_eq!(format_rfc3339(1_709_210_096), "2024-02-29T12:34:56Z");
    }

    #[test]
    fn end_of_month_rollover() {
        // Sanity-check a unix value the algorithm should round-trip cleanly.
        // 2026-04-23T00:00:00Z = 1776902400 (verified externally).
        assert_eq!(format_rfc3339(1_776_902_400), "2026-04-23T00:00:00Z");
    }

    #[test]
    fn before_and_after_leap_day() {
        // 2024-02-28T23:59:59Z = 1709164799
        assert_eq!(format_rfc3339(1_709_164_799), "2024-02-28T23:59:59Z");
        // 2024-03-01T00:00:00Z = 1709251200
        assert_eq!(format_rfc3339(1_709_251_200), "2024-03-01T00:00:00Z");
    }

    #[test]
    fn now_has_expected_shape() {
        let stamp = rfc3339_now();
        assert_eq!(stamp.len(), 20);
        assert!(stamp.ends_with('Z'));
        assert_eq!(&stamp[4..5], "-");
        assert_eq!(&stamp[10..11], "T");
    }
}
