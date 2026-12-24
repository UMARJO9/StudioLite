//! Dates and durations as shown in the interface.

use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// `ts` and `now` in unix seconds.
pub fn relative(ts: i64, now: i64) -> String {
    let diff = (now - ts).max(0);
    let (minutes, hours, days) = (diff / 60, diff / 3600, diff / 86400);
    match days {
        _ if diff < 60 => "только что".into(),
        _ if minutes < 60 => format!("{minutes} мин назад"),
        _ if hours < 24 => format!("{hours} ч назад"),
        1 => "вчера".into(),
        2..14 => format!("{days} дн назад"),
        14..60 => format!("{} нед назад", days / 7),
        60..365 => format!("{} мес назад", days / 30),
        _ => format!("{} г назад", days / 365),
    }
}

pub fn duration(ms: u64) -> String {
    if ms < 1000 {
        return format!("{ms} мс");
    }
    if ms < 60_000 {
        return format!("{:.1} с", ms as f64 / 1000.0);
    }
    format!("{} мин {} с", ms / 60_000, ms / 1000 % 60)
}

/// `24.12.2026, 09:05` in the computer's time zone.
pub fn date_time(ts: i64) -> String {
    let (ts, zone) = match local_offset(ts) {
        Some(offset) => (ts + offset, ""),
        None => (ts, " UTC"),
    };
    let (year, month, day) = civil(ts.div_euclid(86400));
    let time = ts.rem_euclid(86400);
    format!(
        "{day:02}.{month:02}.{year}, {:02}:{:02}{zone}",
        time / 3600,
        time / 60 % 60
    )
}

/// `09:05:12.345`, for moments that are close to each other.
pub fn clock(ms: i64) -> String {
    let ts = ms.div_euclid(1000);
    let time = (ts + local_offset(ts).unwrap_or(0)).rem_euclid(86400);
    let (hours, minutes, seconds) = (time / 3600, time / 60 % 60, time % 60);
    let rest = ms.rem_euclid(1000);
    format!("{hours:02}:{minutes:02}:{seconds:02}.{rest:03}")
}

/// Days since 1970-01-01 to a Gregorian date (Howard Hinnant's `civil_from_days`).
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        yoe + era * 400 + i64::from(month <= 2),
        month,
        doy - (153 * mp + 2) / 5 + 1,
    )
}

#[cfg(unix)]
fn local_offset(ts: i64) -> Option<i64> {
    let time = ts as libc::time_t;
    let mut tm = unsafe { std::mem::zeroed::<libc::tm>() };
    // SAFETY: both pointers are valid for the duration of the call.
    let ok = unsafe { !libc::localtime_r(&time, &mut tm).is_null() };
    ok.then_some(tm.tm_gmtoff as i64)
}

/// Windows has no simple call for this without another dependency; UTC is shown instead.
#[cfg(not(unix))]
fn local_offset(_ts: i64) -> Option<i64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_relative_time() {
        let cases = [
            (5, "только что"),
            (120, "2 мин назад"),
            (7200, "2 ч назад"),
            (90_000, "вчера"),
            (5 * 86400, "5 дн назад"),
            (20 * 86400, "2 нед назад"),
            (100 * 86400, "3 мес назад"),
            (800 * 86400, "2 г назад"),
        ];
        for (ago, expected) in cases {
            assert_eq!(relative(1_000_000_000 - ago, 1_000_000_000), expected);
        }
        assert_eq!(relative(10, 5), "только что");
    }

    #[test]
    fn formats_durations_and_dates() {
        assert!(clock(1_000_000_000_042).ends_with(":40.042"));
        assert_eq!(duration(999), "999 мс");
        assert_eq!(duration(12_340), "12.3 с");
        assert_eq!(duration(125_000), "2 мин 5 с");
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(11_016), (2000, 2, 29));
        assert_eq!(civil(20_811), (2026, 12, 24));
    }
}
