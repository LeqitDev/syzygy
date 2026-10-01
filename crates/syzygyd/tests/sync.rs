// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Phase 3's gate: accounts and sync against a real CalDAV and CardDAV
//! server (Radicale), feeds, and deferring to Slate's daemon.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::NaiveDate;
use common::fixtures::{day, item};
use common::servers::{Feed, PASSWORD, Radicale, USER, free_port};
use common::{Data, Harness, next_matching};
use syzygy_client::{
    AuthKind, Birthday, Change, Collection, CollectionKind, ConflictKind, Error, ItemKind, Profile,
};
use syzygy_proto::BUS_NAME;
use zbus::fdo::RequestNameFlags;

const SLATE: &str = "com.magnetaros.Slate.Reminders";

fn event(uid: &str, summary: &str, day: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//test//EN\r\nBEGIN:VEVENT\r\nUID:{uid}\r\n\
         DTSTAMP:20261001T120000Z\r\nDTSTART:{day}T100000Z\r\nDTEND:{day}T110000Z\r\n\
         SUMMARY:{summary}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    )
}

/// A pass that got something to the server. Signals of different kinds
/// reach a client in no set order, so a pass is picked out by what it did.
fn pushed(change: &Change) -> bool {
    matches!(change, Change::Synced(statuses) if statuses.iter().any(|s| s.pushed > 0))
}

const ADA: &str = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:ada\r\nFN:Ada Lovelace\r\nEMAIL:ada@example.com\r\nEND:VCARD\r\n";

/// A Radicale with a calendar (one event) and an address book (one card),
/// and `syzygyd` with an account for it.
struct Synced {
    harness: Harness,
    radicale: Radicale,
    account: String,
}

impl Synced {
    async fn start() -> Self {
        let radicale = Radicale::start();
        radicale.make_calendar("work").await;
        radicale.make_address_book("people").await;
        radicale
            .put(
                "work/planned.ics",
                "text/calendar",
                &event("planned", "Planned on the server", "20261008"),
            )
            .await;
        radicale.put("people/ada.vcf", "text/vcard", ADA).await;

        let harness = Harness::start(Data::new()).await;
        let account = harness
            .client
            .add_password_account(None, Some(&radicale.url()), None, USER, PASSWORD)
            .await
            .unwrap();
        Self {
            harness,
            radicale,
            account,
        }
    }

    async fn collection(&self, kind: CollectionKind) -> Collection {
        self.harness
            .client
            .collections()
            .await
            .unwrap()
            .into_iter()
            .find(|c| c.kind == kind && c.account == self.account)
            .unwrap_or_else(|| panic!("no {kind:?} bound to the account"))
    }

    async fn calendar(&self) -> String {
        self.collection(CollectionKind::Calendar).await.id
    }

    async fn summaries(&self) -> Vec<(String, String)> {
        self.harness
            .client
            .occurrences(day("2026-10-01"), day("2026-11-01"), &[])
            .await
            .unwrap()
            .into_iter()
            .map(|o| (o.uid, o.summary))
            .collect()
    }
}

#[tokio::test]
async fn an_account_is_added_synced_and_listed() {
    let synced = Synced::start().await;
    let client = &synced.harness.client;

    let accounts = client.accounts().await.unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].id, synced.account);
    assert_eq!(accounts[0].username, USER);
    assert_eq!(accounts[0].url, synced.radicale.url());
    assert_eq!(accounts[0].auth, AuthKind::Password);
    assert!(accounts[0].enabled);

    let calendar = synced.collection(CollectionKind::Calendar).await;
    assert!(!calendar.read_only && !calendar.feed);
    synced.collection(CollectionKind::AddressBook).await;
    assert_eq!(
        synced.summaries().await,
        [("planned".to_owned(), "Planned on the server".to_owned())]
    );
    let found = client.search_contacts("lovelace", &[]).await.unwrap();
    assert_eq!(found.len(), 1);

    let status = client.sync_status().await.unwrap();
    assert_eq!(status.len(), 1);
    assert_eq!(status[0].account, synced.account);
    assert_eq!(status[0].synced_by, BUS_NAME);
    assert!(status[0].fetched >= 2, "{status:?}");
    assert_eq!(
        (status[0].error.as_str(), status[0].contacts_error.as_str()),
        ("", "")
    );
    assert_eq!(client.sync_owner().await.unwrap(), BUS_NAME);
}

#[tokio::test]
async fn an_account_that_cannot_be_reached_is_not_kept() {
    let harness = Harness::start(Data::new()).await;
    let nowhere = format!("http://127.0.0.1:{}/", free_port());
    let error = harness
        .client
        .add_password_account(None, Some(&nowhere), None, USER, PASSWORD)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Failed(_)), "{error:?}");
    assert!(harness.client.accounts().await.unwrap().is_empty());

    let error = harness
        .client
        .add_password_account(None, Some("ftp://example.com"), None, USER, PASSWORD)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::InvalidArgument(_)), "{error:?}");
}

#[tokio::test]
async fn changes_travel_both_ways() {
    let synced = Synced::start().await;
    let client = &synced.harness.client;
    let calendar = synced.calendar().await;
    let mut changes = client.changes().await.unwrap();

    // Down: a change made on the server arrives with the next pass.
    synced
        .radicale
        .put(
            "work/call.ics",
            "text/calendar",
            &event("call", "Call from the server", "20261009"),
        )
        .await;
    client.sync(None).await.unwrap();
    let arrived = next_matching(&mut changes, |c| matches!(c, Change::Items { .. })).await;
    assert_eq!(
        arrived,
        Change::Items {
            kind: CollectionKind::Calendar,
            collection: calendar.clone(),
            added: vec![item(ItemKind::Event, "call")],
            modified: vec![],
            removed: vec![],
        }
    );

    // Up: a write that queued an upload brings a pass of its own.
    client
        .put_calendar_item(
            &calendar,
            "lunch",
            &event("lunch", "Lunch from here", "20261010"),
            None,
        )
        .await
        .unwrap();
    next_matching(&mut changes, pushed).await;
    let uploaded = synced
        .radicale
        .get("work/lunch.ics")
        .await
        .expect("on the server");
    assert!(uploaded.contains("SUMMARY:Lunch from here"), "{uploaded}");

    // And a removal is a removal on the server too.
    let planned = client.calendar_item(&calendar, "planned").await.unwrap();
    client
        .remove_calendar_item(&calendar, "planned", &planned.revision)
        .await
        .unwrap();
    next_matching(&mut changes, pushed).await;
    assert_eq!(synced.radicale.get("work/planned.ics").await, None);
    assert!(
        synced
            .summaries()
            .await
            .iter()
            .all(|(uid, _)| uid != "planned")
    );
}

/// Radicale reads and writes cards again with vobject, which drops what
/// follows an unescaped comma in TEXT: social and chat accounts and an
/// anniversary go up and come back down as they were.
#[tokio::test]
async fn socials_chats_and_anniversaries_survive_the_server() {
    let synced = Synced::start().await;
    let client = &synced.harness.client;
    let book = synced.collection(CollectionKind::AddressBook).await.id;
    let mut changes = client.changes().await.unwrap();

    let anniversary = Some(Birthday::Date(NaiveDate::from_ymd_opt(1835, 7, 8).unwrap()));
    client
        .edit_contact(&book, "ada", |contact| {
            contact.socials = vec![
                Profile::social("Instagram", "ada, the countess")
                    .with_link("https://www.instagram.com/ada"),
                Profile::social("Discord", "ada_l"),
            ];
            contact.chats = vec![Profile::chat("Matrix", "matrix:u/ada:example.org")];
            contact.anniversary = anniversary;
        })
        .await
        .unwrap();
    next_matching(&mut changes, pushed).await;
    let uploaded = synced
        .radicale
        .get("people/ada.vcf")
        .await
        .expect("on the server");
    assert!(uploaded.contains("X-SOCIALPROFILE"), "{uploaded}");

    // Changed on the server, so the pass down brings the server's copy.
    let on_server = uploaded.replace("END:VCARD", "NOTE:from the server\r\nEND:VCARD");
    synced
        .radicale
        .put("people/ada.vcf", "text/vcard", &on_server)
        .await;
    client.sync(None).await.unwrap();
    next_matching(&mut changes, |c| matches!(c, Change::Items { .. })).await;

    let ada = client.contact(&book, "ada").await.unwrap();
    assert_eq!(ada.note.as_deref(), Some("from the server"));
    let socials: Vec<_> = ada
        .socials
        .iter()
        .map(|p| (p.service.as_deref(), p.username.as_deref(), p.link()))
        .collect();
    assert_eq!(
        socials,
        [
            (
                Some("Instagram"),
                Some("ada, the countess"),
                Some("https://www.instagram.com/ada".to_owned())
            ),
            (Some("Discord"), Some("ada_l"), None),
        ],
        "{on_server}"
    );
    assert_eq!(
        ada.chats[0].uri.as_deref(),
        Some("matrix:u/ada:example.org")
    );
    assert_eq!(ada.anniversary, anniversary);
}

#[tokio::test]
async fn a_conflict_waits_for_a_decision() {
    let synced = Synced::start().await;
    let client = &synced.harness.client;
    let calendar = synced.calendar().await;

    // Both sides change the same summary before either sees the other's.
    let local = client.calendar_item(&calendar, "planned").await.unwrap();
    synced
        .radicale
        .put(
            "work/planned.ics",
            "text/calendar",
            &event("planned", "Their edit", "20261008"),
        )
        .await;
    client
        .put_calendar_item(
            &calendar,
            "planned",
            &local.text.replace("Planned on the server", "My edit"),
            Some(&local.revision),
        )
        .await
        .unwrap();
    client.sync(None).await.unwrap();

    let conflicts = client.conflicts().await.unwrap();
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    let conflict = &conflicts[0];
    assert_eq!(conflict.kind, CollectionKind::Calendar);
    assert_eq!(conflict.collection, calendar);
    assert_eq!(conflict.conflict, ConflictKind::BothEdited);
    assert!(conflict.local.contains("My edit"), "{conflict:?}");
    assert!(conflict.remote.contains("Their edit"), "{conflict:?}");

    let error = client
        .keep_local(
            CollectionKind::Calendar,
            &calendar,
            "/alice/work/nothing.ics",
            None,
        )
        .await
        .unwrap_err();
    assert!(matches!(error, Error::NotFound(_)), "{error:?}");

    client
        .keep_local(CollectionKind::Calendar, &calendar, &conflict.href, None)
        .await
        .unwrap();
    client.sync(None).await.unwrap();
    assert!(client.conflicts().await.unwrap().is_empty());
    let on_server = synced.radicale.get("work/planned.ics").await.unwrap();
    assert!(on_server.contains("My edit"), "{on_server}");

    // Now the other way round: the server's side wins.
    let local = client.calendar_item(&calendar, "planned").await.unwrap();
    synced
        .radicale
        .put(
            "work/planned.ics",
            "text/calendar",
            &event("planned", "Their second edit", "20261008"),
        )
        .await;
    client
        .put_calendar_item(
            &calendar,
            "planned",
            &local.text.replace("My edit", "My second edit"),
            Some(&local.revision),
        )
        .await
        .unwrap();
    client.sync(None).await.unwrap();
    let conflicts = client.conflicts().await.unwrap();
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    client
        .take_remote(CollectionKind::Calendar, &calendar, &conflicts[0].href)
        .await
        .unwrap();
    let kept = client.calendar_item(&calendar, "planned").await.unwrap();
    assert!(kept.text.contains("Their second edit"), "{}", kept.text);
    assert!(client.conflicts().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_collection_bound_to_an_account_is_not_deleted_here() {
    let synced = Synced::start().await;
    let client = &synced.harness.client;
    let calendar = synced.calendar().await;

    let error = client
        .delete_collection(CollectionKind::Calendar, &calendar)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::ReadOnly(_)), "{error:?}");

    let local = client
        .create_collection(CollectionKind::Calendar, "Scratch", None)
        .await
        .unwrap();
    client
        .delete_collection(CollectionKind::Calendar, &local)
        .await
        .unwrap();
    assert!(
        client
            .collections()
            .await
            .unwrap()
            .iter()
            .all(|c| c.id != local)
    );
}

#[tokio::test]
async fn a_removed_account_leaves_local_copies_when_asked() {
    let synced = Synced::start().await;
    let client = &synced.harness.client;
    let calendar = synced.calendar().await;

    client.remove_account(&synced.account, true).await.unwrap();
    assert!(client.accounts().await.unwrap().is_empty());
    let kept = client
        .collections()
        .await
        .unwrap()
        .into_iter()
        .find(|c| c.kind == CollectionKind::Calendar && c.id == calendar)
        .expect("the calendar stays");
    assert_eq!(kept.account, "");
    assert!(!synced.summaries().await.is_empty());
    // A local calendar now, so it can go.
    client
        .delete_collection(CollectionKind::Calendar, &calendar)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_removed_account_takes_its_collections_otherwise() {
    let synced = Synced::start().await;
    let client = &synced.harness.client;

    client.remove_account(&synced.account, false).await.unwrap();
    assert!(client.accounts().await.unwrap().is_empty());
    assert!(client.collections().await.unwrap().is_empty());
    assert!(synced.summaries().await.is_empty());
    // Nothing on the server was touched.
    assert!(synced.radicale.get("work/planned.ics").await.is_some());
}

const HOLIDAYS: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//feed//EN\r\nBEGIN:VEVENT\r\nUID:reformation\r\nDTSTAMP:20261001T000000Z\r\nDTSTART;VALUE=DATE:20261031\r\nDTEND;VALUE=DATE:20261101\r\nSUMMARY:Reformation Day\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

#[tokio::test]
async fn a_feed_is_subscribed_fetched_and_unsubscribed() {
    let feed = Feed::serve(HOLIDAYS);
    let harness = Harness::start(Data::new()).await;
    let client = &harness.client;

    let id = client
        .subscribe("Holidays", &feed.url(), Some("#26a269"))
        .await
        .unwrap();
    assert!(feed.requests.load(Ordering::SeqCst) >= 1);
    let holidays = client
        .collections()
        .await
        .unwrap()
        .into_iter()
        .find(|c| c.id == id)
        .unwrap();
    assert!(holidays.feed && holidays.read_only, "{holidays:?}");
    assert_eq!(holidays.color, "#26a269");
    let occurrences = client
        .occurrences(day("2026-10-01"), day("2026-11-15"), &[&id])
        .await
        .unwrap();
    assert_eq!(occurrences.len(), 1);
    assert_eq!(occurrences[0].summary, "Reformation Day");

    client
        .delete_collection(CollectionKind::Calendar, &id)
        .await
        .unwrap();
    assert!(client.collections().await.unwrap().is_empty());

    // A feed that cannot be fetched is not kept.
    let nowhere = format!("http://127.0.0.1:{}/holidays.ics", free_port());
    let error = client.subscribe("Typo", &nowhere, None).await.unwrap_err();
    assert!(matches!(error, Error::Failed(_)), "{error:?}");
    assert!(client.collections().await.unwrap().is_empty());
}

/// Slate's `Background` on its daemon's name, counting the passes it is
/// asked for.
struct FakeSlate {
    passes: Arc<AtomicUsize>,
}

#[zbus::interface(name = "com.magnetaros.Slate.Background")]
impl FakeSlate {
    fn sync(&self) -> (Vec<String>, bool) {
        self.passes.fetch_add(1, Ordering::SeqCst);
        (vec!["Fake: up to date".to_owned()], false)
    }
}

#[tokio::test]
async fn sync_is_left_to_slates_daemon_while_it_runs() {
    let harness = Harness::start(Data::new()).await;
    let client = &harness.client;
    let mut changes = client.changes().await.unwrap();

    let passes = Arc::new(AtomicUsize::new(0));
    let slate = harness.connect().await;
    slate
        .object_server()
        .at(
            "/com/magnetaros/Slate/Background",
            FakeSlate {
                passes: Arc::clone(&passes),
            },
        )
        .await
        .unwrap();
    slate
        .request_name_with_flags(SLATE, RequestNameFlags::DoNotQueue.into())
        .await
        .unwrap();

    assert_eq!(
        next_matching(&mut changes, |c| matches!(c, Change::SyncOwner(_))).await,
        Change::SyncOwner(SLATE.to_owned())
    );
    assert_eq!(client.sync_owner().await.unwrap(), SLATE);
    client.sync(None).await.unwrap();
    assert_eq!(
        passes.load(Ordering::SeqCst),
        1,
        "Sync goes to Slate's daemon"
    );

    drop(slate);
    assert_eq!(
        next_matching(&mut changes, |c| matches!(c, Change::SyncOwner(_))).await,
        Change::SyncOwner(BUS_NAME.to_owned())
    );
    client.sync(None).await.unwrap();
    assert_eq!(
        passes.load(Ordering::SeqCst),
        1,
        "and comes back once it is gone"
    );
}
