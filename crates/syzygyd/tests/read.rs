// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Phase 1's gate: what a client reads from `syzygyd`, and what it is told
//! when the files change underneath.

mod common;

use chrono::{DateTime, NaiveDateTime, Utc};
use common::fixtures::{GRACE, HOLIDAY, SERIES, TASKS, day, fixtures, instant, item, utc};
use common::{assert_quiet, next_change};
use cosmic_pim_core::Store;
use cosmic_pim_core::model::{Contact, Event, Rgb, Typed, local_timezone};
use cosmic_pim_core::store::contacts::ContactStore;
use syzygy_client::{
    Change, Collection, CollectionKind, DateKind, Error, ItemKind, TodoStatus, When,
};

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

/// Ada's accounts, as RFC 9554 writes them, and her dates.
const ADA: &str = "BEGIN:VCARD\r\nVERSION:4.0\r\nUID:ada\r\nFN:Ada Lovelace\r\n\
    BDAY:18151210\r\nANNIVERSARY:18350708\r\n\
    SOCIALPROFILE;SERVICE-TYPE=Discord;VALUE=text:ada_l\r\n\
    SOCIALPROFILE;SERVICE-TYPE=Instagram;USERNAME=AdaCodes:https://www.instagram.com/adacodes\r\n\
    IMPP;SERVICE-TYPE=Matrix:matrix:u/ada:example.org\r\n\
    END:VCARD\r\n";

/// A birthday without its year, and an anniversary on a leap day, as a 3.0
/// card from Evolution or KDE spells it.
const LEAP: &str = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:leap\r\nFN:Leap Year\r\n\
    BDAY:--0415\r\nX-ANNIVERSARY:2000-02-29\r\nEND:VCARD\r\n";

#[tokio::test]
async fn contacts_are_found_by_their_social_and_chat_handles() {
    let harness = fixtures().await;
    let client = &harness.client;
    client
        .put_contact_item("personal", "ada", ADA, None)
        .await
        .unwrap();

    for needle in [
        "ada_l",
        "@ada_l",
        "adacodes",
        "instagram.com/adacodes",
        "matrix:u/ada",
    ] {
        let found = client.search_contacts(needle, &[]).await.unwrap();
        let uids: Vec<&str> = found.iter().map(|c| c.uid.as_str()).collect();
        assert_eq!(uids, ["ada"], "searching for {needle}");
    }
    // The service is no handle: everyone on Discord isn't a match for it.
    assert!(
        client
            .search_contacts("discord", &[])
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn birthdays_and_anniversaries_are_listed_by_date() {
    let harness = fixtures().await;
    let client = &harness.client;
    client
        .put_contact_item("personal", "ada", ADA, None)
        .await
        .unwrap();
    client
        .put_contact_item("personal", "leap", LEAP, None)
        .await
        .unwrap();

    let dates = client
        .dates(day("2027-01-01"), day("2028-01-01"), &[])
        .await
        .unwrap();
    let listed: Vec<(String, DateKind, Option<u32>, &str)> = dates
        .iter()
        .map(|d| (d.date.to_string(), d.kind, d.years, d.uid.as_str()))
        .collect();
    assert_eq!(
        listed,
        [
            // 29 February falls on the 28th in a common year.
            ("2027-02-28".into(), DateKind::Anniversary, Some(27), "leap"),
            ("2027-04-15".into(), DateKind::Birthday, None, "leap"),
            ("2027-07-08".into(), DateKind::Anniversary, Some(192), "ada"),
            ("2027-12-10".into(), DateKind::Birthday, Some(212), "ada"),
        ]
    );
    assert_eq!(dates[3].display_name, "Ada Lovelace");

    // Nothing before the year it began; a date without a year has none.
    let early = client
        .dates(day("1830-01-01"), day("1831-01-01"), &[])
        .await
        .unwrap();
    let listed: Vec<(String, &str)> = early
        .iter()
        .map(|d| (d.date.to_string(), d.uid.as_str()))
        .collect();
    assert_eq!(
        listed,
        [
            ("1830-04-15".to_owned(), "leap"),
            ("1830-12-10".to_owned(), "ada")
        ]
    );

    let refused = client
        .dates(day("2027-02-01"), day("2027-01-01"), &[])
        .await;
    assert!(
        matches!(refused, Err(Error::InvalidArgument(_))),
        "{refused:?}"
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
