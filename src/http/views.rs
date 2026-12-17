use crate::model::photo::Photo;
use crate::tasks::server_time_zone;
use crate::utils::media::is_video;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use time::{Month, OffsetDateTime, UtcOffset};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhotoTileView {
    pub id: i64,
    pub is_video: bool,
    pub deletable: bool,
    pub owner: String,
    pub thumb_hash_b64: String,
    pub aria_label: String,
    pub created_at_unix: i64,
}

impl PhotoTileView {
    pub fn from_photo(photo: &Photo, deletable: bool) -> Self {
        let is_video = is_video(&photo.name);
        let kind = if is_video { "Video" } else { "Photo" };

        Self {
            id: photo.id,
            is_video,
            deletable,
            owner: photo.user_id.clone().unwrap_or_default(),
            thumb_hash_b64: photo
                .thumb_hash
                .as_ref()
                .map(|hash| STANDARD.encode(hash))
                .unwrap_or_default(),
            aria_label: format!(
                "{kind}, {}",
                format_date(photo.created_at, DateStyle::Accessible)
            ),
            created_at_unix: photo.created_at.unix_timestamp(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateStyle {
    MonthHeader,
    MonthWithYear,
    Long,
    Accessible,
    Day,
}

/// `date` in the server's `TZ`, which every date on the web is shown in
pub fn server_time(date: OffsetDateTime) -> OffsetDateTime {
    let offset = jiff::Timestamp::from_second(date.unix_timestamp())
        .ok()
        .and_then(|timestamp| {
            UtcOffset::from_whole_seconds(server_time_zone().to_offset(timestamp).seconds()).ok()
        })
        .unwrap_or(UtcOffset::UTC);
    date.to_offset(offset)
}

/// The IANA name of the server's `TZ`, for the web's JS. Empty for a POSIX rule, which `Intl` can't read
pub fn time_zone_name() -> &'static str {
    server_time_zone().iana_name().unwrap_or_default()
}

pub fn current_year() -> i32 {
    server_time(OffsetDateTime::now_utc()).year()
}

pub fn format_date(date: OffsetDateTime, style: DateStyle) -> String {
    format_date_in_year(server_time(date), style, current_year())
}

/// Formats `date` as it is, without converting it to the server's time zone
pub fn format_date_in_year(date: OffsetDateTime, style: DateStyle, current_year: i32) -> String {
    let month = date.month();
    let (hour, minute) = (date.hour(), date.minute());

    match style {
        DateStyle::MonthHeader if date.year() == current_year => month.to_string(),
        DateStyle::MonthHeader | DateStyle::MonthWithYear => format!("{month} {}", date.year()),
        DateStyle::Long => format!(
            "{}, {} {month} {} · {hour:02}:{minute:02}",
            date.weekday(),
            date.day(),
            date.year()
        ),
        DateStyle::Accessible => format!(
            "{} {} {} {hour:02}:{minute:02}",
            date.day(),
            short_month(month),
            date.year()
        ),
        DateStyle::Day => format!("{} {} {}", date.day(), short_month(month), date.year()),
    }
}

fn short_month(month: Month) -> &'static str {
    match month {
        Month::January => "Jan",
        Month::February => "Feb",
        Month::March => "Mar",
        Month::April => "Apr",
        Month::May => "May",
        Month::June => "Jun",
        Month::July => "Jul",
        Month::August => "Aug",
        Month::September => "Sep",
        Month::October => "Oct",
        Month::November => "Nov",
        Month::December => "Dec",
    }
}

/// Formats a size with 1024-based units like the Android app: `"512 B"`, `"1.2 MB"`, `"15 GB"`.
/// Must stay in sync with `formatBytes` in `assets/js/core/format.js`.
pub fn format_bytes(bytes: i64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];

    if bytes.abs() < 1024 {
        return format!("{bytes} B");
    }

    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value.abs() >= 1023.5 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }

    // Values that would round up to 10 or 1024 are shown with the precision of the next step
    if value.abs() < 9.95 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.0} {}", UNITS[unit])
    }
}

/// `"1 photo"` / `"3 photos"`. Must stay in sync with `plural` in `assets/js/core/format.js`.
pub fn plural(count: i64, singular: &str) -> String {
    if count == 1 {
        format!("{count} {singular}")
    } else {
        format!("{count} {singular}s")
    }
}

/// String equality for templates, where macro arguments and loop variables end up with different
/// levels of references (`&str` vs `&&str`) that `==` can't compare
pub fn str_eq(a: &str, b: &str) -> bool {
    a == b
}

pub fn avatar_initial(name: &str) -> String {
    name.trim()
        .chars()
        .next()
        .map_or_else(|| "?".to_string(), |c| c.to_uppercase().collect())
}

pub fn avatar_hue(name: &str) -> u32 {
    let hash = name.bytes().fold(0x811c9dc5u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x01000193)
    });
    hash % 360
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    #[test]
    fn test_format_date_styles() {
        let date = datetime!(2024-06-08 14:03:29 UTC);
        assert_eq!(
            format_date_in_year(date, DateStyle::MonthHeader, 2024),
            "June"
        );
        assert_eq!(
            format_date_in_year(date, DateStyle::MonthHeader, 2025),
            "June 2024"
        );
        assert_eq!(
            format_date_in_year(date, DateStyle::MonthWithYear, 2024),
            "June 2024"
        );
        assert_eq!(
            format_date(date, DateStyle::Long),
            "Saturday, 8 June 2024 · 14:03"
        );
        assert_eq!(format_date(date, DateStyle::Accessible), "8 Jun 2024 14:03");
        assert_eq!(format_date(date, DateStyle::Day), "8 Jun 2024");
    }

    #[test]
    fn test_format_date_uses_utc() {
        let date = datetime!(2024-01-01 01:30:00 +03:00);
        assert_eq!(
            format_date(date, DateStyle::Accessible),
            "31 Dec 2023 22:30"
        );
    }

    #[test]
    fn test_format_bytes() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(1024 * 512), "512 KB");
        assert_eq!(format_bytes(1_258_291), "1.2 MB");
        assert_eq!(format_bytes(15 * 1024 * 1024), "15 MB");
        assert_eq!(format_bytes(10 * 1024 * 1024 - 1), "10 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.0 GB");
    }

    #[test]
    fn test_plural() {
        assert_eq!(plural(0, "photo"), "0 photos");
        assert_eq!(plural(1, "photo"), "1 photo");
        assert_eq!(plural(2, "photo"), "2 photos");
    }

    #[test]
    fn test_avatar() {
        assert_eq!(avatar_initial(" alice"), "A");
        assert_eq!(avatar_initial("ștefan"), "Ș");
        assert_eq!(avatar_initial(""), "?");
        assert_eq!(avatar_hue("Alice"), avatar_hue("Alice"));
        assert!(avatar_hue("Bob") < 360);
    }

    #[test]
    fn test_photo_tile_view() {
        let photo = Photo {
            id: 7,
            user_id: None,
            name: "clip.MP4".to_string(),
            created_at: datetime!(2024-06-08 14:03:29 UTC),
            file_size: 10,
            folder_id: None,
            thumb_hash: Some(vec![1, 2, 3]),
            trashed_on: None,
        };

        let tile = PhotoTileView::from_photo(&photo, true);
        assert_eq!(tile.id, 7);
        assert!(tile.is_video);
        assert!(tile.deletable);
        assert_eq!(tile.owner, "");
        assert_eq!(tile.thumb_hash_b64, "AQID");
        assert_eq!(tile.aria_label, "Video, 8 Jun 2024 14:03");
        assert_eq!(tile.created_at_unix, 1717855409);

        let photo = Photo {
            name: "a.jpg".to_string(),
            thumb_hash: None,
            ..photo
        };
        let tile = PhotoTileView::from_photo(
            &Photo {
                user_id: Some("alice".to_string()),
                ..photo
            },
            false,
        );
        assert_eq!(tile.owner, "alice");
        assert!(!tile.is_video);
        assert!(tile.thumb_hash_b64.is_empty());
        assert_eq!(tile.aria_label, "Photo, 8 Jun 2024 14:03");
    }
}
