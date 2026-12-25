//! Recording dates: reading them from container metadata, and choosing the
//! date that orders the clips.

use std::time::SystemTime;

use chrono::{DateTime, Datelike, LocalResult, NaiveDate, NaiveDateTime, TimeZone, Utc};

/// Containers store 0 (1904 or 1970) when the camera clock was never set:
/// dates before this year are ignored.
const EARLIEST_PLAUSIBLE_YEAR: i32 = 1971;

/// Date-times without a time zone, as written by cameras and some containers
/// (ffmpeg rewrites AVI dates as `2025-09-05 12:42:32`).
const NAIVE_FORMATS: &[&str] = &[
    "%Y-%m-%d %H:%M:%S%.f",
    "%Y-%m-%dT%H:%M:%S%.f",
    "%Y:%m:%d %H:%M:%S%.f",
    "%a %b %d %H:%M:%S %Y",
    "%a %b %e %H:%M:%S %Y",
];

/// Where a clip's date comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DateSource {
    /// Written by the camera in the video file: the recording date.
    Metadata,
    /// The file's modification time (when the file has no recording date).
    FileModified,
}

/// The date used to order clips.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordingDate {
    pub time: DateTime<Utc>,
    pub source: DateSource,
}

impl RecordingDate {
    /// Prefers the recording date from the metadata, then the file's modification time.
    pub fn resolve(metadata: Option<DateTime<Utc>>, modified: Option<SystemTime>) -> Option<Self> {
        metadata
            .map(|time| Self {
                time,
                source: DateSource::Metadata,
            })
            .or_else(|| {
                modified.map(|time| Self {
                    time: time.into(),
                    source: DateSource::FileModified,
                })
            })
    }
}

/// Reads a date from container metadata. Dates without a time zone are taken
/// in `local` time, as cameras record them.
pub fn parse_metadata_date<Tz: TimeZone>(text: &str, local: &Tz) -> Option<DateTime<Utc>> {
    let text = text.trim();
    let with_zone = || {
        DateTime::parse_from_rfc3339(text)
            .or_else(|_| DateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f%z"))
            .or_else(|_| DateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f%z"))
            .ok()
            .map(|time| time.with_timezone(&Utc))
    };
    let naive = || parse_naive(text).map(|time| from_local(time, local));
    with_zone()
        .or_else(naive)
        .filter(|time| time.year() >= EARLIEST_PLAUSIBLE_YEAR)
}

fn parse_naive(text: &str) -> Option<NaiveDateTime> {
    NAIVE_FORMATS
        .iter()
        .find_map(|format| NaiveDateTime::parse_from_str(text, format).ok())
        .or_else(|| {
            NaiveDate::parse_from_str(text, "%Y-%m-%d")
                .ok()?
                .and_hms_opt(0, 0, 0)
        })
}

fn from_local<Tz: TimeZone>(time: NaiveDateTime, local: &Tz) -> DateTime<Utc> {
    match local.from_local_datetime(&time) {
        LocalResult::Single(time) | LocalResult::Ambiguous(time, _) => time.with_timezone(&Utc),
        // A time skipped by a daylight-saving change: close enough as UTC.
        LocalResult::None => Utc.from_utc_datetime(&time),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    fn utc(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn paris_summer() -> FixedOffset {
        FixedOffset::east_opt(2 * 3600).unwrap()
    }

    #[test]
    fn reads_utc_and_offset_dates() {
        let local = paris_summer();
        assert_eq!(
            parse_metadata_date("2019-07-14T18:32:10.000000Z", &local),
            Some(utc("2019-07-14T18:32:10Z"))
        );
        assert_eq!(
            parse_metadata_date("2019-07-14T18:32:10+0200", &local),
            Some(utc("2019-07-14T16:32:10Z"))
        );
        assert_eq!(
            parse_metadata_date("2019-07-14T18:32:10-04:00", &local),
            Some(utc("2019-07-14T22:32:10Z"))
        );
    }

    #[test]
    fn takes_dates_without_zone_in_local_time() {
        let local = paris_summer();
        // As written by Canon cameras in AVI files.
        assert_eq!(
            parse_metadata_date("2025-09-05 12:42:32", &local),
            Some(utc("2025-09-05T10:42:32Z"))
        );
        assert_eq!(
            parse_metadata_date("2025-09-05T12:42:32.5", &local),
            Some(utc("2025-09-05T10:42:32.5Z"))
        );
        assert_eq!(
            parse_metadata_date("2005:01:02 03:04:05", &Utc),
            Some(utc("2005-01-02T03:04:05Z"))
        );
        assert_eq!(
            parse_metadata_date("Mon Sep 05 12:42:32 2005", &Utc),
            Some(utc("2005-09-05T12:42:32Z"))
        );
        assert_eq!(
            parse_metadata_date("2003-06-21", &Utc),
            Some(utc("2003-06-21T00:00:00Z"))
        );
    }

    #[test]
    fn ignores_unset_camera_clocks_and_garbage() {
        assert_eq!(
            parse_metadata_date("1904-01-01T00:00:00.000000Z", &Utc),
            None
        );
        assert_eq!(parse_metadata_date("1970-01-01 00:00:00", &Utc), None);
        assert_eq!(parse_metadata_date("2003", &Utc), None);
        assert_eq!(parse_metadata_date("yesterday", &Utc), None);
        assert_eq!(parse_metadata_date("", &Utc), None);
    }

    #[test]
    fn prefers_metadata_over_file_time() {
        let recorded = utc("2001-01-01T00:00:00Z");
        let modified = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        assert_eq!(
            RecordingDate::resolve(Some(recorded), Some(modified)),
            Some(RecordingDate {
                time: recorded,
                source: DateSource::Metadata
            })
        );
        let from_file = RecordingDate::resolve(None, Some(modified)).unwrap();
        assert_eq!(from_file.source, DateSource::FileModified);
        assert_eq!(from_file.time.timestamp(), 1_700_000_000);
        assert_eq!(RecordingDate::resolve(None, None), None);
    }
}
