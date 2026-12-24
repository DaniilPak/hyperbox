//! One time-zone database: the expansion in `hyperbox-ical` and the app read
//! zone offsets from the same tzdb, through one jiff: the system zoneinfo, or on Windows,
//! which has none, the copy that jiff bundles.

use hyperbox_core::contract::calendar::{CalendarRange, When};
use hyperbox_ical::{expand, parse};
use jiff::Timestamp;
use jiff::tz::TimeZone;

/// Zones with DST, southern DST, half-hour DST, a recent rule change and none.
const ZONES: [&str; 8] = [
    "Europe/Berlin",
    "America/New_York",
    "Asia/Jerusalem",
    "America/Santiago",
    "Australia/Lord_Howe",
    "Africa/Cairo",
    "Pacific/Chatham",
    "Asia/Kolkata",
];

/// A daily 10:00 series in `zone` for two years: each occurrence, read with the app's zone
/// lookup (`TimeZone::get`, as `crates/app` does), is at 10:00 local time. So the offset that
/// the expansion used is the one that the app computes for the same instant.
#[test]
fn an_offset_computed_in_both_places_agrees() {
    for zone in ZONES {
        let text = format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:z@example.com\r\n\
             DTSTART;TZID={zone}:20260101T100000\r\nDTEND;TZID={zone}:20260101T110000\r\n\
             RRULE:FREQ=DAILY;COUNT=730\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        );
        let object = parse(text.as_bytes(), "UTC").unwrap().objects.remove(0);
        let range = CalendarRange {
            start_ms: 1_766_966_400_000, // 2025-12-29
            end_ms: 1_830_297_600_000,   // 2028-01-01
            start_date: String::new(),
            end_date: String::new(),
        };
        let master = object.master.as_ref().unwrap();
        let occurrences = expand(master, &object.overrides, &range).occurrences;
        assert_eq!(occurrences.len(), 730, "{zone}");
        let app = TimeZone::get(zone).unwrap();
        for occurrence in occurrences {
            let When::Timed {
                start, timezone, ..
            } = occurrence.when
            else {
                panic!("{zone}: not timed");
            };
            assert_eq!(timezone, zone);
            let local = Timestamp::from_millisecond(start)
                .unwrap()
                .to_zoned(app.clone())
                .datetime();
            assert_eq!(
                (local.hour(), local.minute()),
                (10, 0),
                "{zone} {}",
                occurrence.recurrence_id
            );
        }
    }
}

/// Both crates use one jiff, so one tzdb: every Hyperbox crate in the lock file names the same
/// jiff. Each crate that reads zones takes the system zoneinfo and, where the platform has none
/// (Windows), jiff's copy. `tzdb-bundle-always` would put that copy in every build. A dependency
/// may bring another jiff (rmcp takes jiff 1 for timestamps only, with no time zone database).
#[test]
fn every_crate_uses_one_jiff_and_one_time_zone_database() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let lock = std::fs::read_to_string(format!("{root}/Cargo.lock")).unwrap();
    let mut ours = std::collections::BTreeSet::new();
    for package in lock
        .split("[[package]]")
        .filter(|p| p.contains("\nname = \"hyperbox"))
    {
        ours.extend(
            package
                .lines()
                .map(|l| l.trim().trim_matches(|c| c == '"' || c == ','))
                .filter(|l| *l == "jiff" || l.starts_with("jiff ")),
        );
    }
    assert_eq!(ours.len(), 1, "one jiff for the Hyperbox crates: {ours:?}");
    let mut readers = 0;
    for folder in std::fs::read_dir(format!("{root}/crates")).unwrap() {
        let manifest = folder.unwrap().path().join("Cargo.toml");
        let Ok(text) = std::fs::read_to_string(&manifest) else {
            continue;
        };
        for line in text
            .lines()
            .filter(|l| l.starts_with("jiff ") && l.contains("tzdb-"))
        {
            let manifest = manifest.display();
            assert!(line.contains("\"tzdb-zoneinfo\""), "{manifest}: {line}");
            assert!(
                line.contains("\"tzdb-bundle-platform\""),
                "{manifest}: {line}"
            );
            assert!(!line.contains("tzdb-bundle-always"), "{manifest}: {line}");
            readers += 1;
        }
    }
    assert!(readers >= 2, "the app and this crate read zones: {readers}");
}
