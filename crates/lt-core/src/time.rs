//! UTC timestamp formatting without a date/time dependency.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Formats a time as ISO 8601 UTC with milliseconds, for example
/// `2026-12-15T09:30:00.250Z`. Times before 1970 are clamped to the epoch.
///
/// The calendar conversion is the `civil_from_days` algorithm of H. Hinnant,
/// "chrono-Compatible Low-Level Date Algorithms" (2013), valid for the
/// proleptic Gregorian calendar.
pub fn format_utc(time: SystemTime) -> String {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO);
    let secs = since.as_secs();
    let millis = since.subsec_millis();
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Parses the format written by [`format_utc`]: `YYYY-MM-DDTHH:MM:SS[.fff…]Z`.
/// Returns `None` for anything else, or for dates before 1970.
pub fn parse_utc(text: &str) -> Option<SystemTime> {
    let s = text.trim().strip_suffix('Z')?;
    let (date, time) = s.split_once('T')?;
    let mut d = date.splitn(3, '-');
    let y: i64 = d.next()?.parse().ok()?;
    let m: u32 = d.next()?.parse().ok()?;
    let day: u32 = d.next()?.parse().ok()?;
    let (hms, frac) = match time.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (time, None),
    };
    let mut t = hms.splitn(3, ':');
    let hh: u64 = t.next()?.parse().ok()?;
    let mm: u64 = t.next()?.parse().ok()?;
    let ss: u64 = t.next()?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    let nanos = match frac {
        Some(f) if !f.is_empty() && f.len() <= 9 && f.bytes().all(|b| b.is_ascii_digit()) => {
            f.parse::<u32>().ok()? * 10u32.pow(9 - f.len() as u32)
        }
        Some(_) => return None,
        None => 0,
    };
    let days = days_from_civil(y, m, day);
    if days < 0 {
        return None;
    }
    let secs = days as u64 * 86_400 + hh * 3600 + mm * 60 + ss;
    Some(UNIX_EPOCH + Duration::new(secs, nanos))
}

/// (year, month, day) to days since 1970-01-01 (Hinnant, `days_from_civil`).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Days since 1970-01-01 to (year, month, day).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: u64, millis: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs) + Duration::from_millis(millis)
    }

    #[test]
    fn known_dates() {
        assert_eq!(format_utc(at(0, 0)), "1970-01-01T00:00:00.000Z");
        assert_eq!(format_utc(at(951_782_400, 0)), "2000-02-29T00:00:00.000Z");
        assert_eq!(format_utc(at(1_767_225_600, 0)), "2026-01-01T00:00:00.000Z");
        assert_eq!(
            format_utc(at(1_767_225_600 + 86_399, 999)),
            "2026-01-01T23:59:59.999Z"
        );
        // 2100 is not a leap year: 2100-02-28 is followed by 2100-03-01.
        assert_eq!(format_utc(at(4_107_456_000, 0)), "2100-02-28T00:00:00.000Z");
        assert_eq!(format_utc(at(4_107_542_400, 0)), "2100-03-01T00:00:00.000Z");
    }

    #[test]
    fn parse_round_trips_format() {
        for (s, ms) in [
            (0, 0),
            (951_782_400, 5),
            (1_767_225_600 + 86_399, 999),
            (4_107_542_400, 250),
        ] {
            let t = at(s, ms);
            assert_eq!(parse_utc(&format_utc(t)), Some(t));
        }
        assert_eq!(
            parse_utc("2026-12-15T09:30:00Z"),
            Some(at(1_797_327_000, 0))
        );
    }

    #[test]
    fn parse_rejects_garbage() {
        for bad in [
            "",
            "2026-12-15",
            "2026-13-01T00:00:00Z",
            "2026-12-15T24:00:00Z",
            "2026-12-15T09:30:00",
            "2026-12-15T09:30:00.Z",
            "1969-12-31T23:59:59Z",
        ] {
            assert_eq!(parse_utc(bad), None, "{bad}");
        }
    }
}
