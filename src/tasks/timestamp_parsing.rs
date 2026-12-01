use exif::{Field, In, Tag, Value};
use jiff::tz::TimeZone;
use mime_guess::MimeGuess;
use regex::Regex;
use serde::Deserialize;
use std::fs;
use std::io::{BufReader, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::str::from_utf8;
use std::sync::{LazyLock, OnceLock};
use time::macros::format_description;
use time::{Date, Duration, OffsetDateTime, PrimitiveDateTime, UtcOffset};
use tracing::error;
use wait_timeout::ChildExt;

const FFPROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

static TIME_ZONE: OnceLock<TimeZone> = OnceLock::new();

/// Sets the time zone of capture times written without one: EXIF dates without an offset or GPS
/// time, and dates in file names
pub fn set_time_zone(time_zone: TimeZone) {
    let _ = TIME_ZONE.set(time_zone);
}

fn time_zone() -> &'static TimeZone {
    TIME_ZONE.get_or_init(|| TimeZone::UTC)
}

pub fn get_timestamp_for_path<P: AsRef<Path>>(path: P) -> Option<OffsetDateTime> {
    let path = path.as_ref();
    let time_zone = time_zone();
    get_json_timestamp(path)
        .and_then(|timestamp| OffsetDateTime::from_unix_timestamp(timestamp as i64).ok())
        .or_else(|| get_exif_timestamp(path, time_zone))
        .or_else(|| get_video_timestamp(path))
        .or_else(|| get_regex_timestamp(path, time_zone))
        .map(|timestamp| timestamp.to_offset(UtcOffset::UTC))
}

/// The file scan's last resort. Not part of [get_timestamp_for_path]: an uploaded file was just
/// written, so its modification time is the upload time
pub fn get_modified_timestamp(path: &Path) -> Option<OffsetDateTime> {
    let mime = MimeGuess::from_path(path).first_or_octet_stream();
    if !matches!(mime.type_().as_str(), "image" | "video") {
        return None;
    }
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    Some(OffsetDateTime::from(modified))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GooglePhotoTimestamp {
    timestamp: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GooglePhotoJsonData {
    creation_time: Option<GooglePhotoTimestamp>,
    photo_taken_time: Option<GooglePhotoTimestamp>,
}

impl GooglePhotoJsonData {
    fn u64_creation_time(&self) -> Option<u64> {
        let time = self.creation_time.as_ref()?;
        time.timestamp.parse().ok()
    }

    fn u64_photo_taken_time(&self) -> Option<u64> {
        let time = self.photo_taken_time.as_ref()?;
        time.timestamp.parse().ok()
    }
}

/// Google Takeout cuts the sidecar name before `.json` to 46 characters and moves the counter of a
/// duplicate to its end: `IMG_1(1).jpg` → `IMG_1.jpg.supplemental-metadata(1).json`.
/// Every cut is tried, since the limit is only known from observed exports.
fn json_sidecar_names(file_name: &str) -> Vec<String> {
    const MAX_STEM_LEN: usize = 46;
    static DUPLICATE_PATTERN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(.+)(\(\d+\))(\.[^.]+)$").unwrap());

    let mut names = Vec::new();
    let mut add = |base: &str, counter: &str| {
        let stem: Vec<char> = format!("{base}.supplemental-metadata").chars().collect();
        let base_len = base.chars().count();
        let other_lens = (base_len.min(MAX_STEM_LEN)..=stem.len())
            .rev()
            .filter(|&len| len != base_len);
        for len in std::iter::once(base_len).chain(other_lens) {
            let stem: String = stem[..len].iter().collect();
            names.push(format!("{stem}{counter}.json"));
        }
    };

    add(file_name, "");
    if let Some(captures) = DUPLICATE_PATTERN.captures(file_name) {
        add(&format!("{}{}", &captures[1], &captures[3]), &captures[2]);
    }
    names
}

fn get_json_timestamp(path: &Path) -> Option<u64> {
    let dir = path.parent()?;
    let json_path = json_sidecar_names(path.file_name()?.to_str()?)
        .into_iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())?;
    let json_file_name = json_path.display();

    let file = fs::File::open(&json_path).ok()?;
    let reader = BufReader::new(file);
    let json = serde_json::from_reader::<_, GooglePhotoJsonData>(reader);

    match json {
        Ok(json_data) => json_data
            .u64_photo_taken_time()
            .or(json_data.u64_creation_time()),
        Err(e) => {
            error!("Failed parsing Json ({json_file_name}): {e}");
            None
        }
    }
}

fn ascii_value(field: &Field) -> Option<&str> {
    match &field.value {
        Value::Ascii(v) if !v.is_empty() && v[1..].iter().all(|t| t.is_empty()) => {
            from_utf8(&v[0]).ok().map(str::trim)
        }
        _ => None,
    }
}

fn in_time_zone(date_time: PrimitiveDateTime, time_zone: &TimeZone) -> Option<OffsetDateTime> {
    let civil = jiff::civil::DateTime::new(
        i16::try_from(date_time.year()).ok()?,
        u8::from(date_time.month()) as i8,
        date_time.day() as i8,
        date_time.hour() as i8,
        date_time.minute() as i8,
        date_time.second() as i8,
        0,
    )
    .ok()?;
    let timestamp = time_zone.to_timestamp(civil).ok()?;
    OffsetDateTime::from_unix_timestamp(timestamp.as_second()).ok()
}

fn get_exif_timestamp(path: &Path, time_zone: &TimeZone) -> Option<OffsetDateTime> {
    let mime = MimeGuess::from_path(path).first_or_octet_stream();
    if mime.type_() != "image" {
        return None;
    }

    let file = fs::File::open(path).ok()?;
    let mut bufreader = BufReader::new(&file);
    let reader = exif::Reader::new()
        .read_from_container(&mut bufreader)
        .ok()?;

    exif_timestamp(|tag| reader.get_field(tag, In::PRIMARY), time_zone)
}

/// The EXIF date is local time: its offset comes from the offset tag, else from the GPS time like
/// Android does, else it's taken as `time_zone`'s
fn exif_timestamp<'a>(
    field: impl Fn(Tag) -> Option<&'a Field>,
    time_zone: &TimeZone,
) -> Option<OffsetDateTime> {
    let ascii = |tag| field(tag).and_then(ascii_value);
    let (date_time, offset) = [
        (Tag::DateTimeOriginal, Tag::OffsetTimeOriginal),
        (Tag::DateTimeDigitized, Tag::OffsetTimeDigitized),
    ]
    .into_iter()
    .find_map(|(date_tag, offset_tag)| {
        let date_time = PrimitiveDateTime::parse(
            ascii(date_tag)?,
            format_description!("[year]:[month]:[day] [hour]:[minute]:[second]"),
        )
        .ok()?;
        let offset = ascii(offset_tag).and_then(|offset| {
            UtcOffset::parse(
                offset,
                format_description!("[offset_hour sign:mandatory]:[offset_minute]"),
            )
            .ok()
        });
        Some((date_time, offset))
    })?;

    match offset.or_else(|| gps_offset(date_time, &field)) {
        Some(offset) => Some(date_time.assume_offset(offset)),
        None => in_time_zone(date_time, time_zone),
    }
}

/// The difference between the local time and the GPS time (UTC), rounded to 15 minutes since the
/// GPS fix can be a bit older than the photo
fn gps_offset<'a>(
    date_time: PrimitiveDateTime,
    field: impl Fn(Tag) -> Option<&'a Field>,
) -> Option<UtcOffset> {
    let date = Date::parse(
        field(Tag::GPSDateStamp).and_then(ascii_value)?,
        format_description!("[year]:[month]:[day]"),
    )
    .ok()?;
    let Value::Rational(time) = &field(Tag::GPSTimeStamp)?.value else {
        return None;
    };
    let [hour, minute, second] = time.as_slice() else {
        return None;
    };
    let seconds = hour.to_f64() * 3600.0 + minute.to_f64() * 60.0 + second.to_f64();
    if !(0.0..86_400.0).contains(&seconds) {
        return None;
    }

    let gps_time = date.midnight().assume_utc() + Duration::seconds_f64(seconds);
    let quarters = ((date_time.assume_utc() - gps_time).as_seconds_f64() / 900.0).round();
    if quarters.abs() > 14.0 * 4.0 {
        return None;
    }
    UtcOffset::from_whole_seconds(quarters as i32 * 900).ok()
}

#[derive(Deserialize)]
struct FfprobeOutput {
    format: Option<FfprobeFormat>,
}

#[derive(Deserialize)]
struct FfprobeFormat {
    #[serde(default)]
    tags: FfprobeTags,
}

#[derive(Default, Deserialize)]
struct FfprobeTags {
    creation_time: Option<String>,
    #[serde(rename = "com.apple.quicktime.creationdate")]
    apple_creation_date: Option<String>,
}

fn get_video_timestamp(path: &Path) -> Option<OffsetDateTime> {
    let mime = MimeGuess::from_path(path).first_or_octet_stream();
    if mime.type_() != "video" {
        return None;
    }

    let mut child = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format_tags=creation_time,com.apple.quicktime.creationdate",
            "-of",
            "json",
        ])
        .arg(path)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    match child.wait_timeout(FFPROBE_TIMEOUT) {
        Ok(Some(status)) if status.success() => {}
        Ok(Some(_)) => return None,
        _ => {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
    }

    let mut output = String::new();
    child.stdout.take()?.read_to_string(&mut output).ok()?;
    let output: FfprobeOutput = serde_json::from_str(&output).ok()?;
    video_creation_time(&output.format?.tags)
}

/// iPhones keep the capture time in their own tag, `creation_time` can be when an edit was saved.
/// Empty headers have 1904 or 1970, which aren't capture times
fn video_creation_time(tags: &FfprobeTags) -> Option<OffsetDateTime> {
    let latest = OffsetDateTime::now_utc() + Duration::days(1);
    [&tags.apple_creation_date, &tags.creation_time]
        .into_iter()
        .flatten()
        .filter_map(|date| date.parse::<jiff::Timestamp>().ok())
        .filter_map(|timestamp| OffsetDateTime::from_unix_timestamp(timestamp.as_second()).ok())
        .find(|time| time.year() > 1970 && *time <= latest)
}

fn get_regex_timestamp<P: AsRef<Path>>(path: P, time_zone: &TimeZone) -> Option<OffsetDateTime> {
    static DATE_HOUR_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(\d{4})\D*(\d{2})\D*(\d{2})\D*(\d{2})\D*(\d{2})\D*(\d{2})").unwrap()
    });
    static DATE_PATTERN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(\d{4})\D?(\d{2})\D?(\d{2})").unwrap());
    static MILLIS_PATTERN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r".*(\d{13})").unwrap());

    let name = path.as_ref().file_stem()?.to_string_lossy().to_string();
    // Pixel cameras name files with the UTC time, other apps with the local time
    let to_utc = |date_time: PrimitiveDateTime| {
        if name.starts_with("PXL_") {
            Some(date_time.assume_utc())
        } else {
            in_time_zone(date_time, time_zone)
        }
    };

    if let Some(capture) = DATE_HOUR_PATTERN.captures(&name) {
        let year = &capture[1];
        let month = &capture[2];
        let day = &capture[3];
        let hour = &capture[4];
        let minute = &capture[5];
        let second = &capture[6];

        let string = format!("{year}{month}{day}{hour}{minute}{second}");
        let result = PrimitiveDateTime::parse(
            string.as_str(),
            format_description!("[year][month][day][hour][minute][second]"),
        );

        if let Ok(parsed_time) = result {
            return to_utc(parsed_time);
        }
    }

    if let Some(capture) = DATE_PATTERN.captures(&name) {
        let year = &capture[1];
        let month = &capture[2];
        let day = &capture[3];
        if let Ok(parsed_time) = PrimitiveDateTime::parse(
            format!("{year}{month}{day} 000000").as_str(),
            format_description!("[year][month][day] [hour][minute][second]"),
        ) {
            return to_utc(parsed_time);
        }
    }

    if let Some(capture) = MILLIS_PATTERN.captures(&name) {
        let millis: i64 = capture[1].parse().ok()?;
        let seconds = millis / 1000;
        if let Ok(parsed_time) = OffsetDateTime::from_unix_timestamp(seconds) {
            return Some(parsed_time);
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;

    use super::*;

    #[test]
    fn test_regex_timestamp() {
        let expected_date = Some(datetime!(2016-09-22 16:04:30 UTC));
        assert_eq!(
            get_regex_timestamp("IMG_20160922_160430.jpg", &TimeZone::UTC),
            expected_date
        );

        assert_eq!(
            get_regex_timestamp("IMG_2016-09-22-16-04-30.jpg", &TimeZone::UTC),
            expected_date
        );

        assert_eq!(
            get_regex_timestamp("20160922.jpg", &TimeZone::UTC),
            Some(datetime!(2016-09-22 00:00:00 UTC))
        );

        assert_eq!(
            get_regex_timestamp("2016_09_22.jpg", &TimeZone::UTC),
            Some(datetime!(2016-09-22 00:00:00 UTC))
        );

        assert_eq!(get_regex_timestamp("2016__09_22.jpg", &TimeZone::UTC), None);

        assert_eq!(
            get_regex_timestamp("random-1474560270000.jpg", &TimeZone::UTC),
            expected_date
        );

        assert_eq!(
            get_regex_timestamp("random-IMG_2016-09-22-160430 (5).jpg", &TimeZone::UTC),
            expected_date
        );
    }

    fn bucharest() -> TimeZone {
        TimeZone::get("Europe/Bucharest").unwrap()
    }

    #[test]
    fn test_regex_timestamp_time_zone() {
        let cases = [
            // Summer (+03:00) and winter (+02:00) time
            (
                "IMG_20160922_160430.jpg",
                datetime!(2016-09-22 13:04:30 UTC),
            ),
            (
                "IMG_20160122_160430.jpg",
                datetime!(2016-01-22 14:04:30 UTC),
            ),
            ("20160922.jpg", datetime!(2016-09-21 21:00:00 UTC)),
            (
                "PXL_20160922_160430123.jpg",
                datetime!(2016-09-22 16:04:30 UTC),
            ),
            (
                "random-1474560270000.jpg",
                datetime!(2016-09-22 16:04:30 UTC),
            ),
        ];
        for (name, expected) in cases {
            assert_eq!(
                get_regex_timestamp(name, &bucharest()),
                Some(expected),
                "{name}"
            );
        }
    }

    fn ascii_field(tag: Tag, text: &str) -> Field {
        Field {
            tag,
            ifd_num: In::PRIMARY,
            value: Value::Ascii(vec![text.as_bytes().to_vec()]),
        }
    }

    fn gps_time_field(hour: u32, minute: u32, second: u32) -> Field {
        let rational = |num| exif::Rational { num, denom: 1 };
        Field {
            tag: Tag::GPSTimeStamp,
            ifd_num: In::PRIMARY,
            value: Value::Rational(vec![rational(hour), rational(minute), rational(second)]),
        }
    }

    #[test]
    fn test_exif_timestamp() {
        let original = ascii_field(Tag::DateTimeOriginal, "2023:06:15 14:30:00");
        let winter = ascii_field(Tag::DateTimeOriginal, "2023:01:15 14:30:00");
        let cases = [
            (vec![], None),
            (
                vec![original.clone()],
                Some(datetime!(2023-06-15 11:30:00 UTC)),
            ),
            (vec![winter], Some(datetime!(2023-01-15 12:30:00 UTC))),
            (
                vec![
                    original.clone(),
                    ascii_field(Tag::OffsetTimeOriginal, "-05:00"),
                ],
                Some(datetime!(2023-06-15 19:30:00 UTC)),
            ),
            (
                vec![
                    ascii_field(Tag::DateTimeDigitized, "2023:06:15 14:30:00"),
                    ascii_field(Tag::OffsetTimeDigitized, "+05:30"),
                ],
                Some(datetime!(2023-06-15 09:00:00 UTC)),
            ),
            // A GPS fix 3 minutes old, in UTC+08:00
            (
                vec![
                    original.clone(),
                    ascii_field(Tag::GPSDateStamp, "2023:06:15"),
                    gps_time_field(6, 27, 0),
                ],
                Some(datetime!(2023-06-15 06:30:00 UTC)),
            ),
            // The offset tag wins over the GPS time
            (
                vec![
                    original.clone(),
                    ascii_field(Tag::OffsetTimeOriginal, "+03:00"),
                    ascii_field(Tag::GPSDateStamp, "2023:06:15"),
                    gps_time_field(6, 30, 0),
                ],
                Some(datetime!(2023-06-15 11:30:00 UTC)),
            ),
            // A GPS time a day off isn't an offset, so the time zone is used
            (
                vec![
                    original.clone(),
                    ascii_field(Tag::GPSDateStamp, "2023:06:14"),
                    gps_time_field(6, 30, 0),
                ],
                Some(datetime!(2023-06-15 11:30:00 UTC)),
            ),
            (
                vec![
                    original.clone(),
                    ascii_field(Tag::OffsetTimeOriginal, "garbage"),
                ],
                Some(datetime!(2023-06-15 11:30:00 UTC)),
            ),
            (
                vec![ascii_field(Tag::DateTimeOriginal, "0000:00:00 00:00:00")],
                None,
            ),
        ];

        for (fields, expected) in cases {
            let field = |tag| fields.iter().find(|field| field.tag == tag);
            assert_eq!(exif_timestamp(field, &bucharest()), expected, "{fields:?}");
        }
    }

    #[test]
    fn test_video_creation_time() {
        let cases = [
            (None, None, None),
            (
                Some("2023-06-15T14:30:00.000000Z"),
                None,
                Some(datetime!(2023-06-15 14:30:00 UTC)),
            ),
            (
                Some("2023-06-15T20:00:00.000000Z"),
                Some("2023-06-15T17:30:00+0300"),
                Some(datetime!(2023-06-15 14:30:00 UTC)),
            ),
            (Some("1904-01-01T00:00:00.000000Z"), None, None),
            (Some("1970-01-01T00:00:00.000000Z"), None, None),
            (Some("2999-01-01T00:00:00.000000Z"), None, None),
            (Some("not a date"), None, None),
        ];

        for (creation_time, apple_creation_date, expected) in cases {
            let tags = FfprobeTags {
                creation_time: creation_time.map(str::to_string),
                apple_creation_date: apple_creation_date.map(str::to_string),
            };
            assert_eq!(
                video_creation_time(&tags),
                expected,
                "{creation_time:?} {apple_creation_date:?}"
            );
        }
    }

    #[test]
    fn test_modified_timestamp() {
        let dir = tempfile::tempdir().unwrap();
        let cases = [
            ("photo.jpg", true),
            ("video.mp4", true),
            ("notes.txt", false),
            (".DS_Store", false),
        ];

        for (name, has_timestamp) in cases {
            let path = dir.path().join(name);
            fs::write(&path, "").unwrap();
            assert_eq!(
                get_modified_timestamp(&path).is_some(),
                has_timestamp,
                "{name}"
            );
        }
    }

    #[test]
    fn json_parsing() {
        let json = r#"{
            "creationTime": {
                "timestamp": "1437327811",
                "formatted": "19 iul. 2015, 17:43:31 UTC"
            },
            "photoTakenTime": {
                "timestamp": "1435786122",
                "formatted": "1 iul. 2015, 21:28:42 UTC"
            }
        }"#;

        let data: GooglePhotoJsonData = serde_json::from_str(json).unwrap();
        assert_eq!(data.u64_creation_time(), Some(1437327811));
        assert_eq!(data.u64_photo_taken_time(), Some(1435786122));
    }

    #[test]
    fn test_json_sidecar_names() {
        let cases = [
            ("IMG_1.jpg", "IMG_1.jpg.json"),
            ("IMG_1.jpg", "IMG_1.jpg.supplemental-metadata.json"),
            ("IMG_1(1).jpg", "IMG_1.jpg.supplemental-metadata(1).json"),
            ("IMG_1(1).jpg", "IMG_1.jpg(1).json"),
            ("IMG_1(1).jpg", "IMG_1(1).jpg.json"),
            (
                "IMG_20180214_171835513(1).jpg",
                "IMG_20180214_171835513.jpg.supplemental-metada(1).json",
            ),
            (
                "Screenshot_20230101-123456_Some_Long_App_Nam.jpg",
                "Screenshot_20230101-123456_Some_Long_App_Nam.j.json",
            ),
            (
                "ăîșțâ_20230101_123456.jpg",
                "ăîșțâ_20230101_123456.jpg.supplemental-metadat.json",
            ),
        ];

        for (file_name, sidecar) in cases {
            assert!(
                json_sidecar_names(file_name).contains(&sidecar.to_string()),
                "{file_name} -> {sidecar}"
            );
        }

        assert_eq!(json_sidecar_names("IMG_1.jpg")[0], "IMG_1.jpg.json");
        assert!(
            !json_sidecar_names("IMG_1(1).jpg")
                .contains(&"IMG_1.jpg.supplemental-metadata.json".to_string()),
            "a duplicate must not take the original's sidecar"
        );
    }

    #[test]
    fn test_supplemental_metadata_timestamp() {
        let dir = tempfile::tempdir().unwrap();
        let json = r#"{"photoTakenTime": {"timestamp": "1518622715"}}"#;
        let cases = [
            ("IMG_1.jpg", "IMG_1.jpg.supplemental-metadata.json"),
            ("IMG_2(1).jpg", "IMG_2.jpg.supplemental-metadata(1).json"),
            (
                "IMG_20180214_171835513(1).jpg",
                "IMG_20180214_171835513.jpg.supplemental-metada(1).json",
            ),
        ];

        for (file_name, sidecar) in cases {
            fs::write(dir.path().join(file_name), "").unwrap();
            fs::write(dir.path().join(sidecar), json).unwrap();
            assert_eq!(
                get_timestamp_for_path(dir.path().join(file_name)),
                Some(datetime!(2018-02-14 15:38:35 UTC)),
                "{file_name}"
            );
        }
    }

    #[test]
    fn test_regex_invalid_dates() {
        assert_eq!(
            get_regex_timestamp("IMG_20161322_160430.jpg", &TimeZone::UTC),
            None
        );
        assert_eq!(
            get_regex_timestamp("IMG_20160932_160430.jpg", &TimeZone::UTC),
            None
        );
        assert_eq!(
            get_regex_timestamp("IMG_20160230_120000.jpg", &TimeZone::UTC),
            None
        );
    }

    #[test]
    fn test_regex_millis_boundaries() {
        assert_eq!(
            get_regex_timestamp("random-147456027000.jpg", &TimeZone::UTC),
            None
        );

        assert_eq!(
            get_regex_timestamp("random-0000000000000.jpg", &TimeZone::UTC),
            Some(datetime!(1970-01-01 00:00:00 UTC))
        );
    }

    #[test]
    fn test_json_priority() {
        let json = r#"{
            "creationTime": { "timestamp": "1000000000" },
            "photoTakenTime": { "timestamp": "2000000000" }
        }"#;

        let data: GooglePhotoJsonData = serde_json::from_str(json).unwrap();
        let result = data.u64_photo_taken_time().or(data.u64_creation_time());
        assert_eq!(result, Some(2000000000));
    }

    #[test]
    fn test_json_fallback_to_creation_time() {
        let json = r#"{
            "creationTime": { "timestamp": "1000000000" }
        }"#;

        let data: GooglePhotoJsonData = serde_json::from_str(json).unwrap();
        let result = data.u64_photo_taken_time().or(data.u64_creation_time());
        assert_eq!(result, Some(1000000000));
    }

    #[test]
    fn test_json_missing_timestamps() {
        let json = r#"{}"#;

        let data: GooglePhotoJsonData = serde_json::from_str(json).unwrap();
        let result = data.u64_photo_taken_time().or(data.u64_creation_time());
        assert_eq!(result, None);
    }
}
