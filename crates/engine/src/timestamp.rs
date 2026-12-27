//! Docker's RFC 3339 timestamps, as `SystemTime`.

use std::time::{Duration, SystemTime};

/// Parse a timestamp such as `2026-06-01T14:46:59+05:30` or
/// `2026-11-22T21:05:59.901446677Z`. `None` for anything else, including
/// Docker's "zero" time, `0001-01-01T00:00:00Z`, which means unset.
pub(crate) fn parse(text: &str) -> Option<SystemTime> {
    let text = text.trim();
    // The date and time take 19 characters; a fraction, then the offset,
    // follow.
    let (date_time, rest) = (text.get(..19)?, text.get(19..)?);
    let number = |range: std::ops::Range<usize>| date_time.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    if !matches!(date_time.as_bytes()[10], b'T' | b't' | b' ') || year < 1970 {
        return None;
    }

    let (fraction, offset) = match rest.strip_prefix('.') {
        Some(rest) => {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            (&rest[..digits], &rest[digits..])
        }
        None => ("", rest),
    };
    let offset_seconds = match offset {
        "Z" | "z" => 0,
        _ => {
            let sign = match offset.as_bytes().first()? {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let (hours, minutes) = offset.get(1..)?.split_once(':')?;
            sign * (hours.parse::<i64>().ok()? * 3_600 + minutes.parse::<i64>().ok()? * 60)
        }
    };
    let nanos: u32 = format!("{:0<9}", fraction.get(..9).unwrap_or(fraction))
        .parse()
        .ok()?;

    let seconds = days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second
        - offset_seconds;
    let seconds = u64::try_from(seconds).ok()?;
    Some(SystemTime::UNIX_EPOCH + Duration::new(seconds, nanos))
}

/// Days from 1970-01-01 to a date, by Howard Hinnant's algorithm.
pub(crate) fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: u64, nanos: u32) -> Option<SystemTime> {
        Some(SystemTime::UNIX_EPOCH + Duration::new(seconds, nanos))
    }

    #[test]
    fn parses_offsets_and_fractions() {
        assert_eq!(parse("1970-01-01T00:00:00Z"), at(0, 0));
        assert_eq!(parse("2023-11-14T22:13:20Z"), at(1_700_000_000, 0));
        assert_eq!(
            parse("2023-11-14T22:13:20.5Z"),
            at(1_700_000_000, 500_000_000)
        );
        assert_eq!(parse("2023-11-15T03:43:20+05:30"), at(1_700_000_000, 0));
        assert_eq!(
            parse("2023-11-14T17:13:20.000000001-05:00"),
            at(1_700_000_000, 1)
        );
    }

    #[test]
    fn rejects_unset_and_malformed_times() {
        assert_eq!(parse("0001-01-01T00:00:00Z"), None);
        assert_eq!(parse(""), None);
        assert_eq!(parse("2023-11-14"), None);
        assert_eq!(parse("2023-11-14T22:13:20"), None);
        assert_eq!(parse("2023-11-14T22:13:20+0530"), None);
    }
}
