// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Phase 1's gate: what a client reads from `syzygyd`, and what it is told
//! when the files change underneath.

mod common;

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use common::{Data, Harness, assert_quiet, next_change};
use cosmic_pim_core::Store;
use cosmic_pim_core::model::{Contact, Event, Rgb, Typed, local_timezone};
use cosmic_pim_core::store::contacts::ContactStore;
use syzygy_client::{
    Change, Collection, CollectionKind, Error, ItemKind, ItemRef, TodoStatus, When,
};

/// A weekly series across the end of summer time in Berlin (25 October
/// 2026), with its second instance moved, folded lines, and properties
/// nobody models.
const SERIES: &str = "BEGIN:VCALENDAR\r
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

const HOLIDAY: &str = "BEGIN:VCALENDAR\r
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

const TASKS: &str = "BEGIN:VCALENDAR\r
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
const GRACE: &str = "BEGIN:VCARD\r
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

const TEAM: &str = "BEGIN:VCARD\r
VERSION:4.0\r
UID:team\r
KIND:group\r
FN:Team\r
MEMBER:urn:uuid:grace@example.com\r
END:VCARD\r
";

fn utc(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .unwrap()
        .with_timezone(&Utc)
}

fn instant(when: When) -> DateTime<Utc> {
    match when {
        When::Zoned(moment) => moment.with_timezone(&Utc),
        other => panic!("expected a zoned time, not {other:?}"),
    }
}

fn day(text: &str) -> NaiveDate {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
}

fn item(kind: ItemKind, uid: &str) -> ItemRef {
    ItemRef {
        kind,
        uid: uid.to_owned(),
    }
}

async fn fixtures() -> Harness {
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

#[tokio::test]
async fn collections_of_both_kinds_may_share_a_name() {
    let harness = fixtures().await;
    let collections = harness.client.collections().await.unwrap();
    let summary: Vec<(CollectionKind, &str, &str)> = collections
        .iter()
        .map(|c| (c.kind, c.id.as_str(), c.name.as_str()))
        .collect();
    assert_eq!(
        summary,
        [
            (CollectionKind::Calendar, "personal", "Personal"),
            (CollectionKind::Calendar, "work", "Work"),
            (CollectionKind::AddressBook, "personal", "personal"),
        ]
    );
    let work: &Collection = &collections[1];
    assert_eq!(work.color, "#e01b24");
    assert!(!work.read_only);
}

#[tokio::test]
async fn items_come_back_byte_for_byte() {
    let harness = fixtures().await;

    let series = harness
        .client
        .calendar_item("personal", "weekly@example.com")
        .await
        .unwrap();
    assert_eq!(series.text, SERIES);
    assert_eq!(series.revision.len(), 16);

    let grace = harness
        .client
        .contact_item("personal", "grace@example.com")
        .await
        .unwrap();
    assert_eq!(grace.text, GRACE);

    // Tasks share `Get` with events.
    let tasks = harness
        .client
        .calendar_item("work", "plants")
        .await
        .unwrap();
    assert_eq!(tasks.text, TASKS);
    assert_ne!(tasks.revision, series.revision);
}

#[tokio::test]
async fn a_series_expands_across_the_clock_change_with_its_override() {
    let harness = fixtures().await;
    // Wide enough that whatever zone the tests run in, the whole series and
    // the holiday fall inside.
    let occurrences = harness
        .client
        .occurrences(day("2026-10-01"), day("2026-11-15"), &["personal"])
        .await
        .unwrap();

    let weekly: Vec<_> = occurrences
        .iter()
        .filter(|o| o.uid == "weekly@example.com")
        .collect();
    let starts: Vec<DateTime<Utc>> = weekly.iter().map(|o| instant(o.start)).collect();
    assert_eq!(
        starts,
        [
            utc("2026-10-12T07:00:00Z"),
            // The override: 11:00 instead of 09:00, still summer time.
            utc("2026-10-19T09:00:00Z"),
            // Winter time: 09:00 in Berlin is an hour later in UTC.
            utc("2026-10-26T08:00:00Z"),
            utc("2026-11-02T08:00:00Z"),
        ]
    );
    assert_eq!(
        weekly[1].recurrence_id,
        Some(utc("2026-10-19T07:00:00Z")),
        "the override is named by the instance it replaces"
    );
    assert_eq!(weekly[1].summary, "Weekly sync, moved");
    assert_eq!(
        weekly[0].summary,
        "Weekly sync with a summary long enough that a careful client folds it across two lines"
    );
    assert_eq!(instant(weekly[2].end), utc("2026-10-26T08:30:00Z"));

    let holiday = occurrences.iter().find(|o| o.uid == "holiday").unwrap();
    assert_eq!(holiday.start, When::Date(day("2026-10-31")));
    assert_eq!(holiday.end, When::Date(day("2026-11-01")));
    assert_eq!(holiday.recurrence_id, None);

    // The other calendar holds only tasks.
    let work = harness
        .client
        .occurrences(day("2026-10-01"), day("2026-11-15"), &["work"])
        .await
        .unwrap();
    assert!(work.is_empty());
}

#[tokio::test]
async fn tasks_come_unfinished_first() {
    let harness = fixtures().await;
    let todos = harness.client.todos(&[]).await.unwrap();
    let uids: Vec<&str> = todos.iter().map(|t| t.uid.as_str()).collect();
    assert_eq!(uids, ["plants", "done"]);

    let plants = &todos[0];
    assert_eq!(plants.calendar, "work");
    assert_eq!(plants.status, TodoStatus::NeedsAction);
    assert_eq!(plants.due, Some(When::Date(day("2026-10-05"))));
    assert_eq!(plants.priority, Some(1));
    assert_eq!(plants.parent.as_deref(), Some("garden"));
    assert_eq!(plants.categories, ["garden", "home"]);

    let done = &todos[1];
    assert_eq!(done.status, TodoStatus::Completed);
    assert_eq!(done.completed, Some(utc("2026-10-02T08:00:00Z")));
    assert_eq!(done.priority, None);
}

#[tokio::test]
async fn contacts_are_listed_with_groups_and_searched_without() {
    let harness = fixtures().await;

    let all = harness.client.contacts(&[]).await.unwrap();
    let names: Vec<(&str, bool)> = all
        .iter()
        .map(|c| (c.display_name.as_str(), c.is_group))
        .collect();
    assert_eq!(names, [("Grace Hopper", false), ("Team", true)]);
    assert_eq!(all[0].emails, ["grace@navy.example"]);
    assert_eq!(all[0].phones, ["+1 (555) 123-4567"]);
    assert_eq!(all[0].organisation, "US Navy");

    for needle in ["hopper", "NAVY.example", "5551234", "us navy"] {
        let found = harness.client.search_contacts(needle, &[]).await.unwrap();
        assert_eq!(found.len(), 1, "searching for {needle}");
        assert_eq!(found[0].uid, "grace@example.com");
    }
    assert!(
        harness
            .client
            .search_contacts("team", &[])
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn unknown_names_and_bad_dates_are_refused() {
    let harness = fixtures().await;
    let client = &harness.client;

    let error = client
        .calendar_item("personal", "nobody")
        .await
        .unwrap_err();
    assert!(matches!(error, Error::NotFound(_)), "{error:?}");
    let error = client
        .calendar_item("nowhere", "weekly@example.com")
        .await
        .unwrap_err();
    assert!(matches!(error, Error::NotFound(_)), "{error:?}");
    // The address book called `personal` is not the calendar.
    let error = client
        .contact_item("personal", "weekly@example.com")
        .await
        .unwrap_err();
    assert!(matches!(error, Error::NotFound(_)), "{error:?}");
    let error = client.todos(&["nowhere"]).await.unwrap_err();
    assert!(matches!(error, Error::NotFound(_)), "{error:?}");

    let error = client
        .occurrences(day("2026-10-02"), day("2026-10-01"), &[])
        .await
        .unwrap_err();
    assert!(matches!(error, Error::InvalidArgument(_)), "{error:?}");
    let error = client
        .occurrences(day("2026-01-01"), day("2046-01-01"), &[])
        .await
        .unwrap_err();
    assert!(matches!(error, Error::InvalidArgument(_)), "{error:?}");
}

#[tokio::test]
async fn the_timezone_is_the_one_cosmic_pim_reads() {
    let harness = fixtures().await;
    assert_eq!(
        harness.client.timezone().await.unwrap(),
        local_timezone().name()
    );
}

/// Another process writing through cosmic-pim, as Slate and Circle do, is
/// announced item by item, once.
#[tokio::test]
async fn writes_by_another_process_are_announced_once() {
    let harness = fixtures().await;
    let data = &harness.data;
    let mut changes = harness.client.changes().await.unwrap();

    let mut store = Store::open(&data.calendars(), &data.index()).unwrap();
    let start = NaiveDateTime::parse_from_str("2026-10-07T15:00", "%Y-%m-%dT%H:%M").unwrap();
    let mut event = Event::draft("personal", start, local_timezone());
    event.summary = "Dentist".into();
    store.save(&event).unwrap();

    assert_eq!(
        next_change(&mut changes).await,
        Change::Items {
            kind: CollectionKind::Calendar,
            collection: "personal".into(),
            added: vec![item(ItemKind::Event, &event.uid)],
            modified: vec![],
            removed: vec![],
        }
    );
    assert_quiet(&mut changes).await;

    let occurrences = harness
        .client
        .occurrences(day("2026-10-06"), day("2026-10-09"), &["personal"])
        .await
        .unwrap();
    assert!(occurrences.iter().any(|o| o.uid == event.uid));

    event.summary = "Dentist, rescheduled".into();
    store.save(&event).unwrap();
    assert_eq!(
        next_change(&mut changes).await,
        Change::Items {
            kind: CollectionKind::Calendar,
            collection: "personal".into(),
            added: vec![],
            modified: vec![item(ItemKind::Event, &event.uid)],
            removed: vec![],
        }
    );
    assert_quiet(&mut changes).await;

    store.delete("personal", &event.uid).unwrap();
    assert_eq!(
        next_change(&mut changes).await,
        Change::Items {
            kind: CollectionKind::Calendar,
            collection: "personal".into(),
            added: vec![],
            modified: vec![],
            removed: vec![item(ItemKind::Event, &event.uid)],
        }
    );
    assert_quiet(&mut changes).await;

    let mut book = ContactStore::open(&data.contacts()).unwrap();
    let mut ada = Contact::draft("personal");
    ada.display_name = "Ada Lovelace".into();
    ada.emails = vec![Typed::new("ada@example.com")];
    book.save(&ada).unwrap();
    assert_eq!(
        next_change(&mut changes).await,
        Change::Items {
            kind: CollectionKind::AddressBook,
            collection: "personal".into(),
            added: vec![item(ItemKind::Contact, &ada.uid)],
            modified: vec![],
            removed: vec![],
        }
    );
    assert_quiet(&mut changes).await;
    let found = harness
        .client
        .search_contacts("lovelace", &[])
        .await
        .unwrap();
    assert_eq!(found[0].uid, ada.uid);

    store
        .create_calendar("Holidays", Rgb(0x26, 0xa2, 0x69))
        .unwrap();
    assert_eq!(next_change(&mut changes).await, Change::Collections);
    assert_quiet(&mut changes).await;
    let collections = harness.client.collections().await.unwrap();
    assert!(
        collections
            .iter()
            .any(|c| c.name == "Holidays" && c.color == "#26a269")
    );
}

/// Edits by hand, the way khal or a text editor makes them, are announced
/// the same way, and a file that only had its timestamp touched is not.
#[tokio::test]
async fn edits_by_hand_are_announced_and_touches_are_not() {
    let harness = fixtures().await;
    let data = &harness.data;
    let mut changes = harness.client.changes().await.unwrap();

    let path = data.write(
        "calendars/personal/holiday.ics",
        &HOLIDAY.replace("Reformation Day", "Reformationstag"),
    );
    assert_eq!(
        next_change(&mut changes).await,
        Change::Items {
            kind: CollectionKind::Calendar,
            collection: "personal".into(),
            added: vec![],
            modified: vec![item(ItemKind::Event, "holiday")],
            removed: vec![],
        }
    );

    let file = std::fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(std::time::SystemTime::now()).unwrap();
    assert_quiet(&mut changes).await;

    std::fs::remove_file(data.path().join("contacts/personal/team.vcf")).unwrap();
    assert_eq!(
        next_change(&mut changes).await,
        Change::Items {
            kind: CollectionKind::AddressBook,
            collection: "personal".into(),
            added: vec![],
            modified: vec![],
            removed: vec![item(ItemKind::Contact, "team")],
        }
    );
}
