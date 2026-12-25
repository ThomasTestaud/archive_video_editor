//! Time positions written by humans: `7s`, `3.4s`, `3m45s`, `1h02m03.5s`,
//! `3:45`, `01:02:03.500`, or a plain number of seconds.

use std::fmt::Write as _;
use std::time::Duration;

/// A time value that could not be understood.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid time `{0}` (examples: 7s, 3.4s, 3m45s, 1h02m03s, 01:02:03.5)")]
pub struct TimecodeError(pub String);

/// Parses a time position.
pub fn parse(text: &str) -> Result<Duration, TimecodeError> {
    let text = text.trim();
    let parsed = if text.contains(':') {
        parse_clock(text)
    } else if text.ends_with(|c: char| c.is_ascii_alphabetic()) {
        parse_units(text)
    } else {
        parse_decimal(text)
    };
    parsed.ok_or_else(|| TimecodeError(text.to_string()))
}

/// Formats a position for the project file: `0s`, `3.4s`, `3m45s`, `1h02m03.5s`
/// (rounded to the millisecond).
pub fn format_compact(time: Duration) -> String {
    let total_ms = (time.as_nanos() + 500_000) / 1_000_000;
    let hours = total_ms / 3_600_000;
    let minutes = total_ms / 60_000 % 60;
    let seconds = total_ms / 1000 % 60;
    let millis = total_ms % 1000;

    let mut out = String::new();
    // Writing to a String cannot fail.
    let _ = if hours > 0 {
        write!(out, "{hours}h{minutes:02}m{seconds:02}")
    } else if minutes > 0 {
        write!(out, "{minutes}m{seconds:02}")
    } else {
        write!(out, "{seconds}")
    };
    if millis > 0 {
        let fraction = format!("{millis:03}");
        out.push('.');
        out.push_str(fraction.trim_end_matches('0'));
    }
    out.push('s');
    out
}

/// Formats a position for display: `MM:SS.cc`, or `H:MM:SS.cc` past one hour
/// (truncated to the hundredth of a second, like a running clock).
pub fn format_clock(time: Duration) -> String {
    let total_cs = time.as_millis() / 10;
    let hours = total_cs / 360_000;
    let minutes = total_cs / 6000 % 60;
    let seconds = total_cs / 100 % 60;
    let hundredths = total_cs % 100;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}.{hundredths:02}")
    } else {
        format!("{minutes:02}:{seconds:02}.{hundredths:02}")
    }
}

/// `12`, `12.5`, `.5` (no sign, no exponent). Digits past the nanosecond are ignored.
fn parse_decimal(text: &str) -> Option<Duration> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let all_digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if (whole.is_empty() && fraction.is_empty()) || !all_digits(whole) || !all_digits(fraction) {
        return None;
    }
    let seconds = if whole.is_empty() {
        0
    } else {
        whole.parse().ok()?
    };
    let nanos = fraction
        .bytes()
        .chain(std::iter::repeat(b'0'))
        .take(9)
        .fold(0u32, |acc, digit| acc * 10 + u32::from(digit - b'0'));
    Some(Duration::new(seconds, nanos))
}

/// `1h2m3.5s`, `3m`, `45s`: units in decreasing order, each at most once.
fn parse_units(text: &str) -> Option<Duration> {
    let mut total = Duration::ZERO;
    let mut rest = text;
    let mut previous_rank = u8::MAX;
    while !rest.is_empty() {
        let unit_at = rest.find(|c: char| c.is_ascii_alphabetic())?;
        let (number, tail) = rest.split_at(unit_at);
        let (rank, seconds_per_unit) = match tail.as_bytes()[0].to_ascii_lowercase() {
            b'h' => (3, 3600),
            b'm' => (2, 60),
            b's' => (1, 1),
            _ => return None,
        };
        if rank >= previous_rank {
            return None;
        }
        previous_rank = rank;
        total = total.checked_add(parse_decimal(number)?.checked_mul(seconds_per_unit)?)?;
        rest = &tail[1..];
    }
    Some(total)
}

/// `3:45`, `03:45.5`, `1:02:03.250`. The first field is unbounded, the next ones are below 60.
fn parse_clock(text: &str) -> Option<Duration> {
    let fields: Vec<&str> = text.split(':').collect();
    let (seconds, leading) = fields.split_last()?;
    let seconds = parse_decimal(seconds)?;
    if seconds >= Duration::from_secs(60) {
        return None;
    }
    let whole = |field: &str| -> Option<u64> {
        if field.is_empty() || !field.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        field.parse().ok()
    };
    let leading_seconds = match leading {
        [minutes] => whole(minutes)?.checked_mul(60)?,
        [hours, minutes] => {
            let minutes = whole(minutes)?;
            if minutes >= 60 {
                return None;
            }
            whole(hours)?.checked_mul(3600)?.checked_add(minutes * 60)?
        }
        _ => return None,
    };
    Duration::from_secs(leading_seconds).checked_add(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(millis: u64) -> Duration {
        Duration::from_millis(millis)
    }

    #[test]
    fn parses_the_formats_of_the_project_file() {
        assert_eq!(parse("7s"), Ok(ms(7000)));
        assert_eq!(parse("3.40s"), Ok(ms(3400)));
        assert_eq!(parse("3m45s"), Ok(ms(225_000)));
        assert_eq!(parse("4m24s"), Ok(ms(264_000)));
        assert_eq!(parse("1h02m03.5s"), Ok(ms(3_723_500)));
        assert_eq!(parse("2m"), Ok(ms(120_000)));
        assert_eq!(parse("1H30M"), Ok(ms(5_400_000)));
        assert_eq!(parse("1.5m"), Ok(ms(90_000)));
    }

    #[test]
    fn parses_clock_notation_and_plain_seconds() {
        assert_eq!(parse("3:45"), Ok(ms(225_000)));
        assert_eq!(parse("03:45.25"), Ok(ms(225_250)));
        assert_eq!(parse("1:02:03.5"), Ok(ms(3_723_500)));
        assert_eq!(parse("75:00"), Ok(ms(4_500_000)));
        assert_eq!(parse("12.5"), Ok(ms(12_500)));
        assert_eq!(parse(".5"), Ok(ms(500)));
        assert_eq!(
            parse(" 64.932684 "),
            Ok(Duration::from_nanos(64_932_684_000))
        );
    }

    #[test]
    fn keeps_nanosecond_precision_without_floating_point() {
        assert_eq!(parse("0.123456789s"), Ok(Duration::from_nanos(123_456_789)));
        assert_eq!(parse("0.1234567891"), Ok(Duration::from_nanos(123_456_789)));
    }

    #[test]
    fn rejects_malformed_values() {
        for bad in [
            "",
            "s",
            "abc",
            "-3s",
            "3x",
            "3s4m",
            "1m1m",
            "1:2:3:4",
            "1:60",
            "1:60:00",
            "1::2",
            ":30",
            "1.2.3",
            "1e3",
            "3 m",
            "99999999999999999999s",
        ] {
            assert!(parse(bad).is_err(), "`{bad}` should be rejected");
        }
    }

    #[test]
    fn error_message_quotes_the_value() {
        assert!(parse("oops").unwrap_err().to_string().contains("`oops`"));
    }

    #[test]
    fn formats_compactly_for_files() {
        assert_eq!(format_compact(Duration::ZERO), "0s");
        assert_eq!(format_compact(ms(3400)), "3.4s");
        assert_eq!(format_compact(ms(225_000)), "3m45s");
        assert_eq!(format_compact(ms(64_933)), "1m04.933s");
        assert_eq!(format_compact(ms(3_723_500)), "1h02m03.5s");
        assert_eq!(format_compact(ms(3_600_000)), "1h00m00s");
        assert_eq!(
            format_compact(Duration::from_nanos(64_932_684_000)),
            "1m04.933s",
            "rounded to the millisecond"
        );
        assert_eq!(
            format_compact(Duration::from_nanos(59_999_600_000)),
            "1m00s",
            "rounding carries over"
        );
    }

    #[test]
    fn compact_format_round_trips() {
        for millis in [
            0, 1, 999, 1000, 59_999, 60_000, 61_001, 3_599_999, 3_600_000, 86_400_123,
        ] {
            let time = ms(millis);
            assert_eq!(parse(&format_compact(time)), Ok(time), "{millis} ms");
        }
    }

    #[test]
    fn formats_clock_for_display() {
        assert_eq!(format_clock(Duration::ZERO), "00:00.00");
        assert_eq!(format_clock(ms(225_257)), "03:45.25");
        assert_eq!(
            format_clock(ms(3_999)),
            "00:03.99",
            "truncated, not rounded"
        );
        assert_eq!(format_clock(ms(3_723_500)), "1:02:03.50");
    }
}
