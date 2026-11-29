//! ISO-8601 date/time formatting matching `Qt::ISODate`.

use chrono::{DateTime, Local, Utc};

/// Formats a local timestamp as `YYYY-MM-DDTHH:MM:SS` (no offset or subseconds),
/// matching `QDateTime::currentDateTime().toString(Qt::ISODate)`.
pub fn format_local_iso(dt: DateTime<Local>) -> String {
    dt.format("%Y-%m-%dT%H:%M:%S").to_string()
}

/// Formats a UTC timestamp as `YYYY-MM-DDTHH:MM:SSZ`,
/// matching `QDateTime::currentDateTimeUtc().toString(Qt::ISODate)`.
pub fn format_utc_iso(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// Returns the current local time formatted with `Qt::ISODate`.
pub fn now_local_iso() -> String {
    format_local_iso(Local::now())
}

/// Returns the current UTC time formatted with `Qt::ISODate`.
pub fn now_utc_iso() -> String {
    format_utc_iso(Utc::now())
}

/// Returns the current local time formatted as `YYYYMMDD-HHMMSS`.
pub fn now_compact_stamp() -> String {
    Local::now().format("%Y%m%d-%H%M%S").to_string()
}

/// Returns the current Unix timestamp in seconds.
pub fn now_epoch_secs() -> i64 {
    Utc::now().timestamp()
}

/// Returns the current Unix timestamp in milliseconds.
pub fn now_epoch_millis() -> i64 {
    Utc::now().timestamp_millis()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn formats_utc_iso_without_subseconds() {
        let dt = Utc.with_ymd_and_hms(2026, 11, 17, 18, 2, 56).unwrap();
        assert_eq!(format_utc_iso(dt), "2026-11-17T18:02:56Z");
    }

    #[test]
    fn formats_local_iso_without_offset_or_subseconds() {
        let dt = Local
            .with_ymd_and_hms(2026, 11, 17, 18, 2, 56)
            .single()
            .expect("valid local date");
        assert_eq!(format_local_iso(dt), "2026-11-17T18:02:56");
    }

    #[test]
    fn now_iso_stamps_have_qt_iso_shape() {
        let iso_re = regex::Regex::new(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}").expect("regex");
        let local = now_local_iso();
        let utc = now_utc_iso();
        assert_eq!(local.len(), 19);
        assert_eq!(utc.len(), 20);
        assert!(iso_re.is_match(&local), "unexpected local ISO: {local}");
        assert!(iso_re.is_match(&utc), "unexpected UTC ISO: {utc}");
        assert!(utc.ends_with('Z'));
    }

    #[test]
    fn compact_stamp_and_epoch_values_track_the_same_clock() {
        let stamp = now_compact_stamp();
        assert_eq!(stamp.len(), 15);
        assert_eq!(stamp.as_bytes()[8], b'-');
        assert!(stamp.chars().all(|c| c.is_ascii_digit() || c == '-'));

        let before_millis = Utc::now().timestamp_millis();
        let millis = now_epoch_millis();
        let secs = now_epoch_secs();
        let after_secs = Utc::now().timestamp();
        assert!(millis >= before_millis);
        assert!(secs >= before_millis / 1000 && secs <= after_secs);
    }
}
