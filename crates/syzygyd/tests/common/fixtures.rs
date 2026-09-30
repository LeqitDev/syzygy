// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! The files the gate tests start from, and small helpers for what they
//! compare.

use chrono::{DateTime, NaiveDate, Utc};
use syzygy_client::{ItemKind, ItemRef, When};

use super::{Data, Harness};

/// A weekly series across the end of summer time in Berlin (25 October
/// 2026), with its second instance moved, folded lines, and properties
/// nobody models.
pub const SERIES: &str = "BEGIN:VCALENDAR\r
VERSION:2.0\r
PRODID:-//Example Corp.//Weird Client 1.0//EN\r
X-WR-CALNAME:Personal\r
BEGIN:VTIMEZONE\r
TZID:Europe/Berlin\r
BEGIN:DAYLIGHT\r
TZOFFSETFROM:+0100\r
TZOFFSETTO:+0200\r
TZNAME:CEST\r
DTSTART:19700329T020000\r
RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\r
END:DAYLIGHT\r
BEGIN:STANDARD\r
TZOFFSETFROM:+0200\r
TZOFFSETTO:+0100\r
TZNAME:CET\r
DTSTART:19701025T030000\r
RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\r
END:STANDARD\r
END:VTIMEZONE\r
BEGIN:VEVENT\r
UID:weekly@example.com\r
DTSTAMP:20261001T120000Z\r
DTSTART;TZID=Europe/Berlin:20261012T090000\r
DTEND;TZID=Europe/Berlin:20261012T093000\r
RRULE:FREQ=WEEKLY;COUNT=4\r
SUMMARY:Weekly sync with a summary long enough that a careful client folds \r
 it across two lines\r
X-VENDOR-THING;X-PARAM=1:keep me\r
END:VEVENT\r
BEGIN:VEVENT\r
UID:weekly@example.com\r
DTSTAMP:20261001T120000Z\r
RECURRENCE-ID;TZID=Europe/Berlin:20261019T090000\r
DTSTART;TZID=Europe/Berlin:20261019T110000\r
DTEND;TZID=Europe/Berlin:20261019T113000\r
SUMMARY:Weekly sync, moved\r
END:VEVENT\r
END:VCALENDAR\r
";

pub const HOLIDAY: &str = "BEGIN:VCALENDAR\r
VERSION:2.0\r
PRODID:-//test//EN\r
BEGIN:VEVENT\r
UID:holiday\r
DTSTAMP:20261001T120000Z\r
DTSTART;VALUE=DATE:20261031\r
DTEND;VALUE=DATE:20261101\r
SUMMARY:Reformation Day\r
END:VEVENT\r
END:VCALENDAR\r
";

pub const TASKS: &str = "BEGIN:VCALENDAR\r
VERSION:2.0\r
PRODID:-//test//EN\r
BEGIN:VTODO\r
UID:done\r
DTSTAMP:20261001T120000Z\r
SUMMARY:File the report\r
STATUS:COMPLETED\r
COMPLETED:20261002T080000Z\r
END:VTODO\r
BEGIN:VTODO\r
UID:plants\r
DTSTAMP:20261001T120000Z\r
SUMMARY:Water the plants\r
DUE;VALUE=DATE:20261005\r
PRIORITY:1\r
RELATED-TO:garden\r
CATEGORIES:home,garden\r
END:VTODO\r
END:VCALENDAR\r
";

/// Grouped lines, a photo, and a structured organisation.
pub const GRACE: &str = "BEGIN:VCARD\r
VERSION:3.0\r
UID:grace@example.com\r
FN:Grace Hopper\r
N:Hopper;Grace;;;\r
item1.EMAIL;TYPE=INTERNET:grace@navy.example\r
item1.X-ABLabel:Navy\r
TEL;TYPE=CELL:+1 (555) 123-4567\r
ORG:US Navy;Computing\r
PHOTO;ENCODING=b;TYPE=PNG:iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlE\r
 QVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==\r
END:VCARD\r
";

pub const TEAM: &str = "BEGIN:VCARD\r
VERSION:4.0\r
UID:team\r
KIND:group\r
FN:Team\r
MEMBER:urn:uuid:grace@example.com\r
END:VCARD\r
";

pub fn utc(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .unwrap()
        .with_timezone(&Utc)
}

pub fn instant(when: When) -> DateTime<Utc> {
    match when {
        When::Zoned(moment) => moment.with_timezone(&Utc),
        other => panic!("expected a zoned time, not {other:?}"),
    }
}

pub fn day(text: &str) -> NaiveDate {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
}

pub fn item(kind: ItemKind, uid: &str) -> ItemRef {
    ItemRef {
        kind,
        uid: uid.to_owned(),
    }
}

pub async fn fixtures() -> Harness {
    let data = Data::new();
    data.write("calendars/personal/weekly.ics", SERIES);
    data.write("calendars/personal/holiday.ics", HOLIDAY);
    data.write("calendars/personal/displayname", "Personal");
    data.write("calendars/work/tasks.ics", TASKS);
    data.write("calendars/work/displayname", "Work");
    data.write("calendars/work/color", "#e01b24");
    data.write("contacts/personal/grace.vcf", GRACE);
    data.write("contacts/personal/team.vcf", TEAM);
    Harness::start(data).await
}
