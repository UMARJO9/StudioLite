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
        _ if diff < 60 => tr!("только что", "just now").into(),
        _ if minutes < 60 => trf!("{minutes} мин назад", "{minutes} min ago"),
        _ if hours < 24 => trf!("{hours} ч назад", "{hours} h ago"),
        1 => tr!("вчера", "yesterday").into(),
        2..14 => trf!("{days} дн назад", "{days} days ago"),
        14..60 => trf!("{} нед назад", "{} weeks ago", days / 7),
        60..365 => trf!("{} мес назад", "{} months ago", days / 30),
        _ => trf!("{} г назад", "{} y ago", days / 365),
    }
}

/// How many midnights have passed between two moments, both in unix seconds.
pub fn days_between(ts: i64, now: i64) -> i64 {
    let day = |ts: i64| (ts + local_offset(ts).unwrap_or(0)).div_euclid(86400);
    day(now) - day(ts)
}

/// `2 ч 13 мин`, for what is ahead. In seconds.
pub fn span(seconds: i64) -> String {
    // The last minute is a minute too.
    let minutes = (seconds + 59).div_euclid(60).max(1);
    let (days, hours) = (minutes / 1440, minutes / 60 % 24);
    match (days, hours, minutes % 60) {
        (0, 0, m) => trf!("{m} мин", "{m} min"),
        (0, h, 0) => trf!("{h} ч", "{h} h"),
        (0, h, m) => trf!("{h} ч {m} мин", "{h} h {m} min"),
        (d, 0, _) => trf!("{d} дн", "{d} d"),
        (d, h, _) => trf!("{d} дн {h} ч", "{d} d {h} h"),
    }
}

/// `в 18:40`, `завтра в 09:00` or `28.12 в 09:00`. Both in unix seconds.
pub fn moment(ts: i64, now: i64) -> String {
    let full = date_time(ts);
    let (date, time) = full.split_once(", ").unwrap_or(("", &full));
    // Without the year.
    let date = date.get(..date.len().saturating_sub(5)).unwrap_or(date);
    match days_between(now, ts) {
        0 => trf!("в {time}", "at {time}"),
        1 => trf!("завтра в {time}", "tomorrow at {time}"),
        _ => trf!("{} в {time}", "{} at {time}", date),
    }
}

pub fn duration(ms: u64) -> String {
    if ms < 1000 {
        return trf!("{ms} мс", "{ms} ms");
    }
    if ms < 60_000 {
        return trf!("{:.1} с", "{:.1} s", ms as f64 / 1000.0);
    }
    trf!("{} мин {} с", "{} min {} s", ms / 60_000, ms / 1000 % 60)
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// `24.12.2026, 09:05` or `24 Dec 2026, 09:05` in the computer's time zone.
pub fn date_time(ts: i64) -> String {
    let (ts, zone) = match local_offset(ts) {
        Some(offset) => (ts + offset, ""),
        None => (ts, " UTC"),
    };
    let (year, month, day) = civil(ts.div_euclid(86400));
    let time = ts.rem_euclid(86400);
    let (hours, minutes) = (time / 3600, time / 60 % 60);
    let date = if super::lang::english() {
        // Numbers alone are read differently in different countries.
        format!("{day} {} {year}", MONTHS[month as usize - 1])
    } else {
        format!("{day:02}.{month:02}.{year}")
    };
    format!("{date}, {hours:02}:{minutes:02}{zone}")
}

/// `09:05:12.345`, for moments that are close to each other.
pub fn clock(ms: i64) -> String {
    let ts = ms.div_euclid(1000);
    let time = (ts + local_offset(ts).unwrap_or(0)).rem_euclid(86400);
    let (hours, minutes, seconds) = (time / 3600, time / 60 % 60, time % 60);
    let rest = ms.rem_euclid(1000);
    format!("{hours:02}:{minutes:02}:{seconds:02}.{rest:03}")
}

/// `2026-12-24T09:05:12.345Z`, from milliseconds since 1970.
pub fn iso(ms: i64) -> String {
    let seconds = ms.div_euclid(1000);
    let (year, month, day) = civil(seconds.div_euclid(86400));
    let time = seconds.rem_euclid(86400);
    let (hours, minutes) = (time / 3600, time / 60 % 60);
    let rest = ms.rem_euclid(1000);
    format!(
        "{year:04}-{month:02}-{day:02}T{hours:02}:{minutes:02}:{:02}.{rest:03}Z",
        time % 60
    )
}

/// Reads what `iso` writes, also with another zone at the end. Milliseconds since 1970.
pub fn parse_iso(text: &str) -> Option<i64> {
    let (date, time) = text.trim().split_once(['T', 't', ' '])?;
    let mut date = date.split('-').map(|part| part.parse::<i64>().ok());
    let (year, month, day) = (date.next()??, date.next()??, date.next()??);
    // The zone begins at the first letter or sign after the digits.
    let end = time.find(['Z', 'z', '+', '-']).unwrap_or(time.len());
    let (clock, zone) = time.split_at(end);
    let mut parts = clock.split(':');
    let hours: i64 = parts.next()?.parse().ok()?;
    let minutes: i64 = parts.next()?.parse().ok()?;
    let seconds: f64 = parts.next().unwrap_or("0").parse().ok()?;
    let offset = match zone.trim_start_matches(['Z', 'z']) {
        "" => 0,
        zone => {
            let sign = if zone.starts_with('-') { -1 } else { 1 };
            let digits: String = zone.chars().filter(char::is_ascii_digit).collect();
            let (hours, minutes) = digits.split_at_checked(2)?;
            sign * (hours.parse::<i64>().ok()? * 60 + minutes.parse::<i64>().unwrap_or(0))
        }
    };
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || !seconds.is_finite() {
        return None;
    }
    let whole = days(year, month, day) * 86400 + hours * 3600 + (minutes - offset) * 60;
    Some(whole * 1000 + (seconds * 1000.0).round() as i64)
}

/// Days since 1970-01-01 from a Gregorian date (Howard Hinnant's `days_from_civil`).
fn days(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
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

#[cfg(windows)]
fn local_offset(ts: i64) -> Option<i64> {
    /// `SYSTEMTIME`
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SystemTimeToTzSpecificLocalTime(
            zone: *const std::ffi::c_void,
            universal: *const SystemTime,
            local: *mut SystemTime,
        ) -> i32;
    }
    let (year, month, day) = civil(ts.div_euclid(86400));
    let time = ts.rem_euclid(86400);
    let universal = SystemTime {
        year: year.try_into().ok()?,
        month: month as u16,
        day: day as u16,
        hour: (time / 3600) as u16,
        minute: (time / 60 % 60) as u16,
        second: (time % 60) as u16,
        ..Default::default()
    };
    let mut local = SystemTime::default();
    // SAFETY: both structures are valid for the duration of the call; without a zone it takes
    // the one the computer is in.
    let done = unsafe { SystemTimeToTzSpecificLocalTime(std::ptr::null(), &universal, &mut local) };
    if done == 0 {
        return None;
    }
    let date = days(local.year.into(), local.month.into(), local.day.into());
    let clock =
        i64::from(local.hour) * 3600 + i64::from(local.minute) * 60 + i64::from(local.second);
    Some(date * 86400 + clock - ts)
}

#[cfg(not(any(unix, windows)))]
fn local_offset(_ts: i64) -> Option<i64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::lang::{self, Lang};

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
    fn formats_what_is_ahead() {
        let cases = [
            (5, "1 мин"),
            (59 * 60, "59 мин"),
            (3600, "1 ч"),
            (7980, "2 ч 13 мин"),
            (86400, "1 дн"),
            (3 * 86400 + 4 * 3600 + 60, "3 дн 4 ч"),
        ];
        for (seconds, expected) in cases {
            assert_eq!(span(seconds), expected);
        }
        let noon = 1_798_200_000;
        assert!(moment(noon, noon).starts_with("в "));
        assert!(moment(noon + 86400, noon).starts_with("завтра в "));
        assert!(moment(noon + 5 * 86400, noon).starts_with("30.12 в "));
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
        for day in [-1, 0, 59, 11_016, 11_017, 20_811, 20_819] {
            let (year, month, date) = civil(day);
            assert_eq!(days(year, month, date), day);
        }
        // The zone of the computer is known, whatever it is.
        assert!(!date_time(0).ends_with("UTC"));
        let moment = 1_798_103_112_345;
        assert_eq!(iso(moment), "2026-12-24T09:05:12.345Z");
        assert_eq!(parse_iso(&iso(moment)), Some(moment));
        assert_eq!(parse_iso("2026-12-24T12:05:12.345+03:00"), Some(moment));
        assert_eq!(parse_iso("2000-02-29T00:00:00Z"), Some(11_016 * 86_400_000));
        assert_eq!(parse_iso("1969-12-31T23:59:59Z"), Some(-1000));
        assert_eq!(
            (parse_iso("вчера"), parse_iso("2026-13-01T00:00:00Z")),
            (None, None)
        );
    }

    #[test]
    fn speaks_english() {
        lang::set(Lang::English);
        assert_eq!(relative(0, 3 * 86400), "3 days ago");
        assert_eq!(span(7980), "2 h 13 min");
        let noon = 1_798_200_000;
        assert!(date_time(noon).starts_with("25 Dec 2026, "));
        assert!(moment(noon, noon).starts_with("at "));
        assert!(moment(noon + 5 * 86400, noon).starts_with("30 Dec at "));
    }
}
