// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Phase 2's gate: writes through `syzygyd`, and what they leave on disk, in
//! the upload queue, and on the bus.

mod common;

use chrono::{DateTime, Utc};
use common::fixtures::{HOLIDAY, SERIES, TASKS, day, fixtures, instant, item, utc};
use common::{Data, Harness, assert_quiet, next_change};
use cosmic_pim_caldav::push::{PushOp, PushQueue as _};
use cosmic_pim_caldav::store::CalDavStore as _;
use cosmic_pim_caldav::{RemoteEvent, VdirStore};
use cosmic_pim_core::model::CalendarMeta;
use syzygy_client::{Change, CollectionKind, Error, ItemKind};

const DENTIST: &str = "BEGIN:VCALENDAR\r
VERSION:2.0\r
PRODID:-//Some Client//EN\r
BEGIN:VEVENT\r
UID:dentist@example.com\r
DTSTAMP:20261001T120000Z\r
DTSTART:20261007T130000Z\r
DTEND:20261007T140000Z\r
SUMMARY:Dentist\r
STATUS:CONFIRMED\r
X-SOME-CLIENT-COLOR:teal\r
END:VEVENT\r
END:VCALENDAR\r
";

const WEEKLY: &str = "weekly@example.com";

/// Items by kind and UID, as a test writes them down.
type Refs<'a> = [(ItemKind, &'a str)];

/// A builder for the `ItemsChanged` one collection is expected to announce.
fn items(kind: CollectionKind, collection: &str) -> impl Fn(&Refs, &Refs, &Refs) -> Change {
    let collection = collection.to_owned();
    move |added, modified, removed| {
        let refs = |list: &Refs| list.iter().map(|(k, u)| item(*k, u)).collect();
        Change::Items {
            kind,
            collection: collection.clone(),
            added: refs(added),
            modified: refs(modified),
            removed: refs(removed),
        }
    }
}

async fn weekly_starts(harness: &Harness, uid: &str) -> Vec<DateTime<Utc>> {
    harness
        .client
        .occurrences(day("2026-10-01"), day("2026-11-15"), &["personal"])
        .await
        .unwrap()
        .into_iter()
        .filter(|o| o.uid == uid)
        .map(|o| instant(o.start))
        .collect()
}

async fn weekly_revision(harness: &Harness) -> String {
    harness
        .client
        .calendar_item("personal", WEEKLY)
        .await
        .unwrap()
        .revision
}

#[tokio::test]
async fn an_item_is_created_as_sent_and_announced_once() {
    let harness = fixtures().await;
    let client = &harness.client;
    let mut changes = client.changes().await.unwrap();
    let personal = items(CollectionKind::Calendar, "personal");

    let revision = client
        .put_calendar_item("personal", "dentist@example.com", DENTIST, None)
        .await
        .unwrap();

    assert_eq!(
        next_change(&mut changes).await,
        personal(&[(ItemKind::Event, "dentist@example.com")], &[], &[])
    );
    assert_quiet(&mut changes).await;

    let stored = client
        .calendar_item("personal", "dentist@example.com")
        .await
        .unwrap();
    assert_eq!(stored.text, DENTIST);
    assert_eq!(stored.revision, revision);
    let file = harness
        .data
        .path()
        .join("calendars/personal/dentist@example.com.ics");
    assert_eq!(std::fs::read_to_string(file).unwrap(), DENTIST);

    // The index is up to date by the time the write answers.
    let occurrences = client
        .occurrences(day("2026-10-07"), day("2026-10-08"), &["personal"])
        .await
        .unwrap();
    let dentist = occurrences
        .iter()
        .find(|o| o.uid == "dentist@example.com")
        .unwrap();
    assert_eq!(instant(dentist.start), utc("2026-10-07T13:00:00Z"));
    assert_eq!(dentist.revision, revision);

    // Creating it again is a conflict, not an overwrite.
    let error = client
        .put_calendar_item("personal", "dentist@example.com", DENTIST, None)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Conflict(_)), "{error:?}");
}

#[tokio::test]
async fn an_item_is_replaced_only_at_the_revision_it_was_read_at() {
    let harness = fixtures().await;
    let client = &harness.client;
    let holiday = client.calendar_item("personal", "holiday").await.unwrap();
    let mut changes = client.changes().await.unwrap();

    let renamed = HOLIDAY.replace("Reformation Day", "Reformationstag");
    let revision = client
        .put_calendar_item("personal", "holiday", &renamed, Some(&holiday.revision))
        .await
        .unwrap();
    assert_ne!(revision, holiday.revision);
    assert_eq!(
        next_change(&mut changes).await,
        items(CollectionKind::Calendar, "personal")(&[], &[(ItemKind::Event, "holiday")], &[])
    );
    assert_quiet(&mut changes).await;

    // The revision it was read at is gone now.
    let error = client
        .put_calendar_item("personal", "holiday", HOLIDAY, Some(&holiday.revision))
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Conflict(_)), "{error:?}");
    let error = client
        .remove_calendar_item("personal", "holiday", &holiday.revision)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Conflict(_)), "{error:?}");
    assert_eq!(
        client
            .calendar_item("personal", "holiday")
            .await
            .unwrap()
            .text,
        renamed
    );

    let error = client
        .put_calendar_item(
            "personal",
            "nobody",
            &HOLIDAY.replace("UID:holiday", "UID:nobody"),
            Some(&revision),
        )
        .await
        .unwrap_err();
    assert!(matches!(error, Error::NotFound(_)), "{error:?}");
    assert_quiet(&mut changes).await;
}

/// A change another program makes between a client's read and its write
/// wins; the client is told, and nothing is lost.
#[tokio::test]
async fn a_change_made_meanwhile_is_not_overwritten() {
    let harness = fixtures().await;
    let client = &harness.client;
    let holiday = client.calendar_item("personal", "holiday").await.unwrap();

    let theirs = HOLIDAY.replace("Reformation Day", "Their edit");
    std::fs::write(
        harness.data.path().join("calendars/personal/holiday.ics"),
        &theirs,
    )
    .unwrap();

    let mine = HOLIDAY.replace("Reformation Day", "My edit");
    let error = client
        .put_calendar_item("personal", "holiday", &mine, Some(&holiday.revision))
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Conflict(_)), "{error:?}");
    assert_eq!(
        client
            .calendar_item("personal", "holiday")
            .await
            .unwrap()
            .text,
        theirs
    );
}

#[tokio::test]
async fn the_text_must_be_the_item_it_is_put_as() {
    let harness = fixtures().await;
    let client = &harness.client;

    let error = client
        .put_calendar_item("personal", "someone-else", DENTIST, None)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::InvalidData(_)), "{error:?}");

    // Smuggling in an item that lives in another file is refused too.
    let two = DENTIST.replace(
        "END:VCALENDAR\r\n",
        "BEGIN:VEVENT\r\nUID:holiday\r\nDTSTAMP:20261001T120000Z\r\nDTSTART;VALUE=DATE:20261031\r\nSUMMARY:Copy\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    );
    let error = client
        .put_calendar_item("personal", "dentist@example.com", &two, None)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::InvalidData(_)), "{error:?}");

    let error = client
        .put_contact_item("personal", "dentist@example.com", DENTIST, None)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::InvalidData(_)), "{error:?}");
}

#[tokio::test]
async fn removing_an_item_keeps_what_shares_its_file() {
    let harness = fixtures().await;
    let client = &harness.client;
    let mut changes = client.changes().await.unwrap();
    let work = items(CollectionKind::Calendar, "work");

    let tasks = client.calendar_item("work", "done").await.unwrap();
    client
        .remove_calendar_item("work", "done", &tasks.revision)
        .await
        .unwrap();
    assert_eq!(
        next_change(&mut changes).await,
        work(
            &[],
            &[(ItemKind::Todo, "plants")],
            &[(ItemKind::Todo, "done")]
        )
    );
    assert_quiet(&mut changes).await;

    let left = client.calendar_item("work", "plants").await.unwrap();
    assert!(!left.text.contains("UID:done"));
    let plants_block = &TASKS[TASKS.find("BEGIN:VTODO\r\nUID:plants").unwrap()..];
    assert!(left.text.ends_with(plants_block), "{}", left.text);

    // The last item takes its file with it.
    client
        .remove_calendar_item("work", "plants", &left.revision)
        .await
        .unwrap();
    assert_eq!(
        next_change(&mut changes).await,
        work(&[], &[], &[(ItemKind::Todo, "plants")])
    );
    assert!(
        !harness
            .data
            .path()
            .join("calendars/work/tasks.ics")
            .exists()
    );

    let error = client
        .remove_calendar_item("work", "plants", &left.revision)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::NotFound(_)), "{error:?}");
}

#[tokio::test]
async fn contacts_are_written_and_removed_like_events() {
    let harness = fixtures().await;
    let client = &harness.client;
    let mut changes = client.changes().await.unwrap();
    let personal = items(CollectionKind::AddressBook, "personal");

    let ada = "BEGIN:VCARD\r\nVERSION:4.0\r\nUID:ada\r\nFN:Ada Lovelace\r\nEMAIL:ada@example.com\r\nX-KEEP:me\r\nEND:VCARD\r\n";
    let revision = client
        .put_contact_item("personal", "ada", ada, None)
        .await
        .unwrap();
    assert_eq!(
        next_change(&mut changes).await,
        personal(&[(ItemKind::Contact, "ada")], &[], &[])
    );
    let found = client.search_contacts("lovelace", &[]).await.unwrap();
    assert_eq!(found[0].revision, revision);
    assert_eq!(
        client.contact_item("personal", "ada").await.unwrap().text,
        ada
    );

    client
        .remove_contact_item("personal", "ada", &revision)
        .await
        .unwrap();
    assert_eq!(
        next_change(&mut changes).await,
        personal(&[], &[], &[(ItemKind::Contact, "ada")])
    );
    assert_quiet(&mut changes).await;
}

/// An edit made through cosmic-pim's patcher, as the client's `model`
/// feature makes it, keeps everything the model does not know: the
/// VTIMEZONE, the X- property, the override, the other client's PRODID.
#[tokio::test]
async fn an_edit_through_the_model_keeps_what_the_model_does_not_know() {
    let harness = fixtures().await;
    let client = &harness.client;
    let stored = client.calendar_item("personal", WEEKLY).await.unwrap();
    let mut master = cosmic_pim_core::ical::parse_ics(&stored.text, "personal", "")
        .into_iter()
        .find(|event| event.uid == WEEKLY && event.recurrence_id.is_none())
        .unwrap();
    master.summary = "Weekly sync, renamed".into();
    let text = cosmic_pim_core::ical::upsert_vevent(&stored.text, &master);

    client
        .put_calendar_item("personal", WEEKLY, &text, Some(&stored.revision))
        .await
        .unwrap();

    let after = client.calendar_item("personal", WEEKLY).await.unwrap().text;
    // RFC 5545 escapes a comma in text, and cosmic-pim writes it so.
    assert!(
        after.contains("SUMMARY:Weekly sync\\, renamed\r\n"),
        "{after}"
    );
    let untouched = [
        "PRODID:-//Example Corp.//Weird Client 1.0//EN\r\n",
        "X-WR-CALNAME:Personal\r\n",
        "X-VENDOR-THING;X-PARAM=1:keep me\r\n",
        "RRULE:FREQ=WEEKLY;COUNT=4\r\n",
        "SUMMARY:Weekly sync, moved\r\n",
    ];
    for line in untouched {
        assert!(after.contains(line), "lost {line:?}:\n{after}");
    }
    let timezone =
        &SERIES[SERIES.find("BEGIN:VTIMEZONE").unwrap()..SERIES.find("BEGIN:VEVENT").unwrap()];
    assert!(after.contains(timezone), "lost the VTIMEZONE:\n{after}");

    let summaries: Vec<String> = client
        .occurrences(day("2026-10-01"), day("2026-11-15"), &["personal"])
        .await
        .unwrap()
        .into_iter()
        .filter(|o| o.uid == WEEKLY)
        .map(|o| o.summary)
        .collect();
    assert_eq!(
        summaries,
        [
            "Weekly sync, renamed",
            "Weekly sync, moved",
            "Weekly sync, renamed",
            "Weekly sync, renamed"
        ]
    );
}

#[tokio::test]
async fn a_series_is_edited_instance_by_instance() {
    let harness = fixtures().await;
    let client = &harness.client;
    let mut changes = client.changes().await.unwrap();
    let modified =
        items(CollectionKind::Calendar, "personal")(&[], &[(ItemKind::Event, WEEKLY)], &[]);

    // Delete the third instance.
    let revision = weekly_revision(&harness).await;
    let revision = client
        .exclude_occurrence("personal", WEEKLY, utc("2026-10-26T08:00:00Z"), &revision)
        .await
        .unwrap();
    assert_eq!(next_change(&mut changes).await, modified);
    assert_quiet(&mut changes).await;
    assert_eq!(
        weekly_starts(&harness, WEEKLY).await,
        [
            utc("2026-10-12T07:00:00Z"),
            utc("2026-10-19T09:00:00Z"),
            utc("2026-11-02T08:00:00Z")
        ]
    );

    // Put the moved second instance back where the series has it.
    let revision = client
        .delete_override("personal", WEEKLY, utc("2026-10-19T07:00:00Z"), &revision)
        .await
        .unwrap();
    assert_eq!(next_change(&mut changes).await, modified);
    assert_eq!(
        weekly_starts(&harness, WEEKLY).await,
        [
            utc("2026-10-12T07:00:00Z"),
            utc("2026-10-19T07:00:00Z"),
            utc("2026-11-02T08:00:00Z")
        ]
    );
    let error = client
        .delete_override("personal", WEEKLY, utc("2026-10-19T07:00:00Z"), &revision)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::NotFound(_)), "{error:?}");

    // Delete the last instance and all after it.
    let stale = revision.clone();
    let revision = client
        .truncate_series("personal", WEEKLY, utc("2026-11-02T08:00:00Z"), &revision)
        .await
        .unwrap()
        .expect("two instances are left");
    assert_eq!(next_change(&mut changes).await, modified);
    assert_eq!(
        weekly_starts(&harness, WEEKLY).await,
        [utc("2026-10-12T07:00:00Z"), utc("2026-10-19T07:00:00Z")]
    );

    let error = client
        .truncate_series("personal", WEEKLY, utc("2026-10-19T07:00:00Z"), &stale)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Conflict(_)), "{error:?}");

    // Cutting at the first instance leaves nothing.
    let left = client
        .truncate_series("personal", WEEKLY, utc("2026-10-12T07:00:00Z"), &revision)
        .await
        .unwrap();
    assert_eq!(left, None);
    assert_eq!(
        next_change(&mut changes).await,
        items(CollectionKind::Calendar, "personal")(&[], &[], &[(ItemKind::Event, WEEKLY)])
    );
    assert!(weekly_starts(&harness, WEEKLY).await.is_empty());
}

#[tokio::test]
async fn a_series_is_split_for_editing_this_and_all_following() {
    let harness = fixtures().await;
    let client = &harness.client;
    let mut changes = client.changes().await.unwrap();

    let revision = weekly_revision(&harness).await;
    let successor = client
        .split_series("personal", WEEKLY, utc("2026-10-26T08:00:00Z"), &revision)
        .await
        .unwrap()
        .expect("a later instance starts a new series");
    assert_ne!(successor, WEEKLY);

    assert_eq!(
        next_change(&mut changes).await,
        items(CollectionKind::Calendar, "personal")(
            &[(ItemKind::Event, &successor)],
            &[(ItemKind::Event, WEEKLY)],
            &[]
        )
    );
    assert_quiet(&mut changes).await;
    assert_eq!(
        weekly_starts(&harness, WEEKLY).await,
        [utc("2026-10-12T07:00:00Z"), utc("2026-10-19T09:00:00Z")]
    );
    assert_eq!(
        weekly_starts(&harness, &successor).await,
        [utc("2026-10-26T08:00:00Z"), utc("2026-11-02T08:00:00Z")]
    );

    let revision = weekly_revision(&harness).await;
    let whole = client
        .split_series("personal", WEEKLY, utc("2026-10-12T07:00:00Z"), &revision)
        .await
        .unwrap();
    assert_eq!(
        whole, None,
        "splitting at the first instance is editing the whole series"
    );
}

/// A calendar bound to a server has every write queued for upload, under
/// the href the server knows the file by.
#[tokio::test]
async fn writes_to_a_synced_calendar_are_queued_for_upload() {
    let data = Data::new();
    data.write("calendars/synced/displayname", "Synced");
    let meta = CalendarMeta::load(&data.calendars().join("synced")).unwrap();
    {
        let mut store = VdirStore::open(meta.clone()).unwrap();
        store.set_remote("/dav/cal/", false).unwrap();
        store
            .upsert(&RemoteEvent {
                href: "/dav/cal/holiday.ics".into(),
                etag: "\"1\"".into(),
                ics: HOLIDAY.into(),
            })
            .unwrap();
    }
    let harness = Harness::start(data).await;
    let client = &harness.client;
    let pending = || -> Vec<PushOp> {
        VdirStore::open(meta.clone())
            .unwrap()
            .pending()
            .unwrap()
            .into_iter()
            .map(|p| p.op)
            .collect()
    };
    assert!(pending().is_empty());

    client
        .put_calendar_item("synced", "dentist@example.com", DENTIST, None)
        .await
        .unwrap();
    let queued = pending();
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert!(
        matches!(&queued[0], PushOp::Put { href, .. } if href.starts_with("/dav/cal/")),
        "{queued:?}"
    );

    let holiday = client.calendar_item("synced", "holiday").await.unwrap();
    client
        .remove_calendar_item("synced", "holiday", &holiday.revision)
        .await
        .unwrap();
    let queued = pending();
    assert_eq!(queued.len(), 2, "{queued:?}");
    assert!(
        queued
            .iter()
            .any(|op| matches!(op, PushOp::Delete { href, .. } if href == "/dav/cal/holiday.ics")),
        "{queued:?}"
    );
}

#[tokio::test]
async fn read_only_collections_refuse_writes() {
    let data = Data::new();
    data.write("calendars/feed/holiday.ics", HOLIDAY);
    // What cosmic-pim leaves beside a subscribed ICS feed.
    data.write("calendars/feed/.ics-feed.json", "{}");
    let harness = Harness::start(data).await;
    let client = &harness.client;

    let holiday = client.calendar_item("feed", "holiday").await.unwrap();
    let error = client
        .put_calendar_item("feed", "holiday", HOLIDAY, Some(&holiday.revision))
        .await
        .unwrap_err();
    assert!(matches!(error, Error::ReadOnly(_)), "{error:?}");
    let error = client
        .remove_calendar_item("feed", "holiday", &holiday.revision)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::ReadOnly(_)), "{error:?}");
    let error = client
        .update_collection(CollectionKind::Calendar, "feed", "Mine now", None)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::ReadOnly(_)), "{error:?}");
}

#[tokio::test]
async fn collections_are_created_and_renamed() {
    let harness = fixtures().await;
    let client = &harness.client;
    let mut changes = client.changes().await.unwrap();

    let id = client
        .create_collection(CollectionKind::Calendar, "Public Holidays", Some("#26a269"))
        .await
        .unwrap();
    assert_eq!(id, "public-holidays");
    assert_eq!(next_change(&mut changes).await, Change::Collections);
    assert_quiet(&mut changes).await;

    client
        .update_collection(CollectionKind::Calendar, &id, "Feiertage", None)
        .await
        .unwrap();
    assert_eq!(next_change(&mut changes).await, Change::Collections);
    let calendar = client
        .collections()
        .await
        .unwrap()
        .into_iter()
        .find(|c| c.kind == CollectionKind::Calendar && c.id == id)
        .unwrap();
    assert_eq!(
        (calendar.name.as_str(), calendar.color.as_str()),
        ("Feiertage", "#26a269")
    );

    // An address book of the same name is a different collection.
    let book = client
        .create_collection(CollectionKind::AddressBook, "Public Holidays", None)
        .await
        .unwrap();
    assert_eq!(book, "public-holidays");
    assert_eq!(next_change(&mut changes).await, Change::Collections);

    let error = client
        .create_collection(CollectionKind::Calendar, "Garish", Some("hot pink"))
        .await
        .unwrap_err();
    assert!(matches!(error, Error::InvalidArgument(_)), "{error:?}");
    let error = client
        .create_collection(CollectionKind::Calendar, "  ", None)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::InvalidArgument(_)), "{error:?}");
    let error = client
        .update_collection(CollectionKind::AddressBook, "nowhere", "X", None)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::NotFound(_)), "{error:?}");
}
