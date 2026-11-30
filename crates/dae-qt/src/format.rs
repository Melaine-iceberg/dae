//! Delegate text, computed on the model side.
//!
//! QML gets finished strings rather than raw numbers, so a visible row costs
//! one `data()` call per role instead of a JavaScript format in every delegate.

use std::sync::atomic::{AtomicBool, Ordering};

/// How byte counts are labelled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SizeUnits {
    /// Powers of 1024, labelled `KiB`/`MiB`. This is what the divisor does, and
    /// an explorer that divides by 1024 while printing "KB" is lying by 2.4%.
    #[default]
    Binary,
    /// Powers of 1000, labelled `KB`/`MB` — the units drive vendors, phone
    /// storage screens and most upload forms use.
    Decimal,
}

/// Process-wide because `size()` is called from `data()` on every visible row;
/// threading a units argument through the models would add a branch to the
/// hottest text path for a value that changes once a session.
static DECIMAL_UNITS: AtomicBool = AtomicBool::new(false);

pub fn set_size_units(units: SizeUnits) {
    DECIMAL_UNITS.store(units == SizeUnits::Decimal, Ordering::Relaxed);
}

pub fn size_units() -> SizeUnits {
    if DECIMAL_UNITS.load(Ordering::Relaxed) {
        SizeUnits::Decimal
    } else {
        SizeUnits::Binary
    }
}

/// Human-readable byte count in the process-wide units.
pub fn size(bytes: u64) -> String {
    size_with(bytes, size_units())
}

/// Pure formatter, for tests and for callers that must not follow the setting.
pub fn size_with(bytes: u64, units: SizeUnits) -> String {
    let (base, labels): (f64, [&str; 5]) = match units {
        SizeUnits::Binary => (1024.0, ["B", "KiB", "MiB", "GiB", "TiB"]),
        SizeUnits::Decimal => (1000.0, ["B", "KB", "MB", "GB", "TB"]),
    };
    if bytes < base as u64 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= base && unit + 1 < labels.len() {
        value /= base;
        unit += 1;
    }
    format!("{value:.1} {}", labels[unit])
}

/// `YYYY-MM-DD HH:MM` in the user's local time zone. A file stamped 17:08
/// must read 17:08 in the inspector, the properties sheet and the trash, not
/// the UTC wall clock the model used to print while the listing formatted the
/// same stamp with JavaScript's local `Date`.
pub fn timestamp(epoch_millis: u64) -> String {
    format_timestamp(&chrono::Local, epoch_millis)
}

/// The formatter behind [`timestamp`], with the zone injected so tests do not
/// depend on the machine's TZ.
fn format_timestamp<Tz: chrono::TimeZone>(zone: &Tz, epoch_millis: u64) -> String
where
    Tz::Offset: std::fmt::Display,
{
    match datetime_in(zone, epoch_millis) {
        Some(moment) => moment.format("%Y-%m-%d %H:%M").to_string(),
        None => "-".to_owned(),
    }
}

fn datetime_in<Tz: chrono::TimeZone>(
    zone: &Tz,
    epoch_millis: u64,
) -> Option<chrono::DateTime<Tz>>
where
    Tz::Offset: std::fmt::Display,
{
    if epoch_millis == 0 {
        return None;
    }
    let millis = i64::try_from(epoch_millis).ok()?;
    let utc = chrono::DateTime::from_timestamp_millis(millis)?;
    Some(utc.with_timezone(zone))
}

/// A compact label for an overview row: "今天", "昨天", "N 天前", or the
/// calendar date once it falls outside the last week. Stamps are milliseconds
/// since the Unix epoch, matching `recents.json`.
pub fn day_label(epoch_millis: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0);
    day_label_at(&chrono::Local, now, epoch_millis)
}

fn day_label_at<Tz: chrono::TimeZone>(
    zone: &Tz,
    now_millis: u64,
    epoch_millis: u64,
) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let Some(now) = datetime_in(zone, now_millis) else {
        return "-".to_owned();
    };
    let Some(then) = datetime_in(zone, epoch_millis) else {
        return "-".to_owned();
    };
    let days = now
        .date_naive()
        .signed_duration_since(then.date_naive())
        .num_days();
    match days {
        0 => "Today".to_owned(),
        1 => "Yesterday".to_owned(),
        days @ 2..=6 => format!("{days} days ago"),
        _ => then.format("%Y-%m-%d").to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zone(hours: i32) -> chrono::FixedOffset {
        chrono::FixedOffset::east_opt(hours * 3_600).expect("valid zone")
    }

    #[test]
    fn formats_a_known_epoch_in_the_given_zone() {
        // 2026-10-25T00:00:00Z
        assert_eq!(
            format_timestamp(&zone(0), 1_792_886_400_000),
            "2026-10-25 00:00"
        );
        assert_eq!(
            format_timestamp(&zone(8), 1_792_886_400_000),
            "2026-10-25 08:00"
        );
        assert_eq!(format_timestamp(&zone(8), 0), "-");
    }

    #[test]
    fn formats_binary_sizes_with_binary_labels() {
        assert_eq!(size_with(0, SizeUnits::Binary), "0 B");
        assert_eq!(size_with(1023, SizeUnits::Binary), "1023 B");
        assert_eq!(size_with(1024, SizeUnits::Binary), "1.0 KiB");
        assert_eq!(size_with(1024 * 1024 * 3 / 2, SizeUnits::Binary), "1.5 MiB");
    }

    #[test]
    fn formats_decimal_sizes_with_si_labels() {
        assert_eq!(size_with(999, SizeUnits::Decimal), "999 B");
        assert_eq!(size_with(1000, SizeUnits::Decimal), "1.0 KB");
        // 1 GiB is 1.07 GB: the point of the switch is that the number moves.
        assert_eq!(size_with(1024 * 1024 * 1024, SizeUnits::Decimal), "1.1 GB");
    }

    #[test]
    fn the_process_wide_units_follow_the_setter() {
        set_size_units(SizeUnits::Decimal);
        assert_eq!(size_units(), SizeUnits::Decimal);
        assert_eq!(size(1000), "1.0 KB");
        set_size_units(SizeUnits::Binary);
        assert_eq!(size_units(), SizeUnits::Binary);
        assert_eq!(size(1024), "1.0 KiB");
    }

    #[test]
    fn labels_recent_days_and_falls_back_to_a_date() {
        let utc = zone(0);
        let now = 1_792_958_400_000; // 2026-10-25T20:00:00Z
        let day = 86_400_000;

        assert_eq!(day_label_at(&utc, now, now - 10 * 3_600_000), "Today");
        assert_eq!(day_label_at(&utc, now, now - day), "Yesterday");
        assert_eq!(day_label_at(&utc, now, now - 3 * day), "3 days ago");
        assert_eq!(day_label_at(&utc, now, now - 30 * day), "2026-09-25");
        assert_eq!(day_label_at(&utc, now, 0), "-");
    }

    #[test]
    fn day_labels_follow_the_local_calendar_not_utc() {
        // 2026-10-25T20:00:00Z is already 2026-10-26 04:00 in +08:00, while
        // five hours earlier is 2026-10-25 23:00 there. The same two stamps
        // fall on one UTC date, which is what the old whole-day math used.
        let utc = zone(0);
        let east = zone(8);
        let now = 1_792_958_400_000;
        let earlier = now - 5 * 3_600_000;
        assert_eq!(day_label_at(&utc, now, earlier), "Today");
        assert_eq!(day_label_at(&east, now, earlier), "Yesterday");
    }
}
