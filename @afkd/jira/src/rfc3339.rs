//! The times Jira writes, read and written without a dependency.
//!
//! Jira writes `2026-12-23T10:00:00.000+0000`, an offset with no `:`; afkd reads RFC 3339.
//! Only the second is kept: a claim is judged over an hour and afkd shows whole seconds.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The time `text` names, `YYYY-MM-DDTHH:MM:SS` with an optional fraction, then `Z` or an
/// offset written `+HHMM` or `+HH:MM`. `None` for anything else, or a time before 1970.
pub(crate) fn parse(text: &str) -> Option<SystemTime> {
    let (date, rest) = text.split_once('T')?;
    let mut date = date.splitn(3, '-').map(|part| part.parse::<i64>().ok());
    let (year, month, day) = (date.next()??, date.next()??, date.next()??);
    let zone_at = rest.find(['Z', '+', '-'])?;
    let (clock, zone) = rest.split_at(zone_at);
    let clock = clock.split_once('.').map_or(clock, |(whole, _)| whole);
    let mut clock = clock.splitn(3, ':').map(|part| part.parse::<i64>().ok());
    let (hour, minute, second) = (clock.next()??, clock.next()??, clock.next()??);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // A second of 60 is a leap second.
    if hour > 23 || minute > 59 || !(0..=60).contains(&second) {
        return None;
    }
    let seconds = days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second
        - offset(zone)?;
    Some(UNIX_EPOCH + Duration::from_secs(u64::try_from(seconds).ok()?))
}

/// The seconds `zone` is ahead of UTC: `Z`, `+HHMM` or `+HH:MM`, or their `-` forms.
fn offset(zone: &str) -> Option<i64> {
    if zone == "Z" {
        return Some(0);
    }
    let sign = if zone.starts_with('-') { -1 } else { 1 };
    let digits = zone.get(1..)?.replace(':', "");
    if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let value: i64 = digits.parse().ok()?;
    Some(sign * (value / 100 * 3600 + value % 100 * 60))
}

/// `at` as RFC 3339 in UTC, to the second.
pub(crate) fn format(at: SystemTime) -> String {
    let seconds = at
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let of_day = seconds % 86_400;
    format!(
        "{}T{:02}:{:02}:{:02}Z",
        date(seconds as i64),
        of_day / 3600,
        of_day / 60 % 60,
        of_day % 60
    )
}

/// The day in UTC that is `seconds` after 1970, or before it when negative, as `YYYY-MM-DD`.
pub(crate) fn date(seconds: i64) -> String {
    let (year, month, day) = civil_from_days(seconds.div_euclid(86_400));
    format!("{year:04}-{month:02}-{day:02}")
}

/// Days since 1970-01-01 of a date of the proleptic Gregorian calendar (Howard Hinnant's
/// `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date `days` after 1970-01-01, the inverse of [`days_from_civil`].
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each spelling of a time, Jira's offset with no `:` among them, is read and sent as
    /// that moment in RFC 3339 in UTC.
    #[test]
    fn a_jira_time_is_read_and_sent_as_rfc_3339() {
        for (written, expected) in [
            ("2026-12-23T10:30:05.123+0000", "2026-12-23T10:30:05Z"),
            ("2026-12-23T11:30:05.000+0100", "2026-12-23T10:30:05Z"),
            ("2026-12-23T05:00:05+0000", "2026-12-23T05:00:05Z"),
            ("2026-12-23T10:30:05Z", "2026-12-23T10:30:05Z"),
            ("2026-12-23T03:00:05-0730", "2026-12-23T10:30:05Z"),
            ("2026-12-23T12:30:05+02:00", "2026-12-23T10:30:05Z"),
            ("1970-01-01T00:00:00+0000", "1970-01-01T00:00:00Z"),
            ("2028-02-29T23:59:59+0000", "2028-02-29T23:59:59Z"),
        ] {
            let at = parse(written).unwrap_or_else(|| panic!("{written}"));
            assert_eq!(format(at), expected, "{written}");
        }
    }

    #[test]
    fn what_is_no_time_reads_as_none() {
        for written in [
            "",
            "2026-12-23",
            "2026-12-23T10:30:05",
            "2026-13-01T00:00:00Z",
            "2026-12-23T24:00:00Z",
            "2026-12-23T10:30:99Z",
            "2026-12-23T10:30:05+00",
            "2026-12-23T10:30Z",
            "1969-12-31T23:59:59Z",
            "監視T10:30:05Z",
        ] {
            assert_eq!(parse(written), None, "{written}");
        }
    }
}
