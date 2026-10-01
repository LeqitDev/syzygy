// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! The client's higher level, against a real `syzygyd`: events, tasks and
//! contacts read and edited as syzygy's own types, and the views that keep
//! themselves current.

mod common;

use std::sync::Arc;

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, Utc};
use common::fixtures::{day, fixtures, instant, utc};
use common::{ANNOUNCED_WITHIN, QUIET_FOR};
use futures_util::StreamExt;
use syzygy_client::{
    Birthday, Client, CollectionKind, Conference, Contact, Error, Event, EventStatus, Freq, Group,
    Labeled, Live, Occurrence, Photo, Privacy, Profile, Recurrence, Repeat, Scope, Time, Todo,
    TodoStatus, Tz, Until,
};

const WEEKLY: &str = "weekly@example.com";

fn stored(harness: &common::Harness, relative: &str) -> String {
    std::fs::read_to_string(harness.data.path().join(relative)).unwrap()
}

#[tokio::test]
async fn a_task_is_created_read_edited_and_removed() {
    let harness = fixtures().await;
    let client = &harness.client;

    let mut todo = Todo::new("Buy seeds");
    todo.due = Some(Time::Date(day("2026-10-09")));
    todo.categories = vec!["garden".into()];
    let uid = client.create_todo("work", &todo).await.unwrap();

    assert_eq!(client.todo("work", &uid).await.unwrap(), todo);
    let listed = client.todos(&["work"]).await.unwrap();
    assert!(
        listed
            .iter()
            .any(|t| t.uid == uid && t.summary == "Buy seeds")
    );

    client
        .edit_todo("work", &uid, |todo| {
            todo.summary = "Buy tomato seeds".into();
            todo.priority = Some(3);
        })
        .await
        .unwrap();
    let edited = client.todo("work", &uid).await.unwrap();
    assert_eq!(edited.summary, "Buy tomato seeds");
    assert_eq!(edited.priority, Some(3));
    assert_eq!(edited.due, todo.due);

    client.remove_todo("work", &uid).await.unwrap();
    assert!(matches!(
        client.todo("work", &uid).await,
        Err(Error::NotFound(_))
    ));
}

/// Two tasks share `tasks.ics`: editing one leaves the other as it was, and
/// the edited one keeps every line the edit didn't touch. cosmic-pim's
/// patcher writes its categories in its own order.
#[tokio::test]
async fn a_task_edit_changes_its_own_lines_alone() {
    let harness = fixtures().await;
    let client = &harness.client;
    client
        .edit_todo("work", "plants", |todo| {
            todo.summary = "Water the tomatoes".into();
        })
        .await
        .unwrap();

    let text = stored(&harness, "calendars/work/tasks.ics");
    assert!(text.contains("SUMMARY:Water the tomatoes\r\n"), "{text}");
    for kept in [
        "SUMMARY:File the report\r\n",
        "DUE;VALUE=DATE:20261005\r\n",
        "PRIORITY:1\r\n",
        "RELATED-TO:garden\r\n",
        "CATEGORIES:garden,home\r\n",
    ] {
        assert!(text.contains(kept), "lost {kept:?} in {text}");
    }
}

#[tokio::test]
async fn a_task_is_marked_done_and_reopened() {
    let harness = fixtures().await;
    let client = &harness.client;

    client.set_todo_done("work", "plants", true).await.unwrap();
    let done = client.todo("work", "plants").await.unwrap();
    assert_eq!(done.status, TodoStatus::Completed);
    assert_eq!(done.percent_complete, 100);
    assert!(done.completed.is_some());

    client.set_todo_done("work", "plants", false).await.unwrap();
    let open = client.todo("work", "plants").await.unwrap();
    assert_eq!(open.status, TodoStatus::NeedsAction);
    assert_eq!(open.completed, None);
}

/// Someone else changes the file between the client's read and its write:
/// the write is refused, and the edit is made again on what is there now,
/// so both changes land.
#[tokio::test]
async fn an_edit_is_made_again_on_what_is_there_now() {
    let harness = fixtures().await;
    let client = &harness.client;
    let path = harness.data.path().join("calendars/work/tasks.ics");
    let mut runs = 0;
    client
        .edit_todo("work", "plants", |todo| {
            runs += 1;
            if runs == 1 {
                let text = std::fs::read_to_string(&path).unwrap();
                let text = text.replace(
                    "SUMMARY:Water the plants\r\n",
                    "SUMMARY:Water the plants\r\nDESCRIPTION:Someone else was here\r\n",
                );
                std::fs::write(&path, text).unwrap();
            }
            todo.priority = Some(5);
        })
        .await
        .unwrap();

    assert_eq!(runs, 2);
    let todo = client.todo("work", "plants").await.unwrap();
    assert_eq!(todo.priority, Some(5));
    assert_eq!(todo.description.as_deref(), Some("Someone else was here"));
}

#[tokio::test]
async fn an_edit_that_changes_nothing_writes_nothing() {
    let harness = fixtures().await;
    let client = &harness.client;
    let before = stored(&harness, "calendars/work/tasks.ics");
    client
        .edit_todo("work", "plants", |todo| todo.priority = Some(1))
        .await
        .unwrap();
    assert_eq!(stored(&harness, "calendars/work/tasks.ics"), before);
}

#[tokio::test]
async fn a_contact_is_created_read_edited_and_removed() {
    let harness = fixtures().await;
    let client = &harness.client;

    let mut ada = Contact::new("Ada Lovelace");
    ada.name.given = "Ada".into();
    ada.name.family = "Lovelace".into();
    ada.emails = vec![Labeled::with_kinds("ada@example.org", &["work"])];
    ada.birthday = Some(Birthday::Date(
        NaiveDate::from_ymd_opt(1815, 12, 10).unwrap(),
    ));
    let uid = client.create_contact("personal", &ada).await.unwrap();

    let read = client.contact("personal", &uid).await.unwrap();
    assert_eq!(read.display_name, "Ada Lovelace");
    assert_eq!(read.name, ada.name);
    assert_eq!(read.emails[0].value, "ada@example.org");
    assert_eq!(read.emails[0].kinds, ["work"]);
    assert_eq!(read.birthday, ada.birthday);
    let found = client.search_contacts("lovelace", &[]).await.unwrap();
    assert!(found.iter().any(|c| c.uid == uid));

    client
        .edit_contact("personal", &uid, |contact| {
            contact.title = Some("Analyst".into());
            contact
                .phones
                .push(Labeled::with_kinds("+44 20 1234", &["cell"]));
            contact.emails[0].preferred = true;
        })
        .await
        .unwrap();
    let edited = client.contact("personal", &uid).await.unwrap();
    assert_eq!(edited.title.as_deref(), Some("Analyst"));
    assert_eq!(edited.phones[0].value, "+44 20 1234");
    assert!(edited.emails[0].preferred);

    client.remove_contact("personal", &uid).await.unwrap();
    assert!(matches!(
        client.contact("personal", &uid).await,
        Err(Error::NotFound(_))
    ));
}

/// Grace's card has a labelled group, a photo and an organisation unit, none
/// of which an edit of her title may lose. cosmic-pim's patcher writes her
/// phone's type in lower case.
#[tokio::test]
async fn a_contact_edit_keeps_what_it_did_not_touch() {
    let harness = fixtures().await;
    let client = &harness.client;
    let grace = client
        .contact("personal", "grace@example.com")
        .await
        .unwrap();
    assert_eq!(grace.organisation.as_deref(), Some("US Navy"));
    assert_eq!(grace.departments, ["Computing"]);
    assert_eq!(grace.emails[0].value, "grace@navy.example");

    client
        .edit_contact("personal", "grace@example.com", |contact| {
            contact.title = Some("Rear Admiral".into());
        })
        .await
        .unwrap();

    let text = stored(&harness, "contacts/personal/grace.vcf");
    assert!(text.contains("TITLE:Rear Admiral\r\n"), "{text}");
    for kept in [
        "VERSION:3.0\r\n",
        "item1.EMAIL;TYPE=INTERNET:grace@navy.example\r\n",
        "item1.X-ABLabel:Navy\r\n",
        "TEL;TYPE=cell:+1 (555) 123-4567\r\n",
        "ORG:US Navy;Computing\r\n",
        "PHOTO;ENCODING=b;TYPE=PNG:",
    ] {
        assert!(text.contains(kept), "lost {kept:?} in {text}");
    }
}

/// A profile's fields, without where it was read from.
fn fields(profiles: &[Profile]) -> Vec<(Option<&str>, Option<&str>, Option<&str>)> {
    profiles
        .iter()
        .map(|p| {
            (
                p.service.as_deref(),
                p.username.as_deref(),
                p.uri.as_deref(),
            )
        })
        .collect()
}

#[tokio::test]
async fn socials_chats_and_an_anniversary_are_created_read_and_edited() {
    let harness = fixtures().await;
    let client = &harness.client;

    let mut ada = Contact::new("Ada Lovelace");
    ada.socials = vec![
        Profile::social("Discord", "ada_l"),
        Profile::social("Instagram", "ada").with_link("https://www.instagram.com/ada"),
    ];
    ada.chats = vec![Profile::chat("Matrix", "matrix:u/ada:example.org")];
    ada.anniversary = Some(Birthday::MonthDay { month: 7, day: 8 });
    let uid = client.create_contact("personal", &ada).await.unwrap();

    let read = client.contact("personal", &uid).await.unwrap();
    assert_eq!(fields(&read.socials), fields(&ada.socials));
    assert_eq!(fields(&read.chats), fields(&ada.chats));
    assert_eq!(read.anniversary, ada.anniversary);
    assert_eq!(
        read.socials[1].link().as_deref(),
        Some("https://www.instagram.com/ada")
    );
    let text = client.contact_item("personal", &uid).await.unwrap().text;
    for line in [
        "SOCIALPROFILE;SERVICE-TYPE=Discord;VALUE=text:ada_l\r\n",
        "IMPP;SERVICE-TYPE=Matrix:matrix:u/ada:example.org\r\n",
        "ANNIVERSARY:--0708\r\n",
    ] {
        assert!(text.contains(line), "{line:?} missing from {text}");
    }

    client
        .edit_contact("personal", &uid, |contact| {
            contact.socials.remove(0);
            contact.socials[0].username = Some("countess".into());
            contact.chats.push(Profile::social("Signal", "ada.01"));
            contact.anniversary = None;
        })
        .await
        .unwrap();
    let edited = client.contact("personal", &uid).await.unwrap();
    assert_eq!(
        fields(&edited.socials),
        [(
            Some("Instagram"),
            Some("countess"),
            Some("https://www.instagram.com/ada")
        )]
    );
    assert_eq!(
        fields(&edited.chats),
        [
            (Some("Matrix"), None, Some("matrix:u/ada:example.org")),
            (Some("Signal"), Some("ada.01"), None),
        ]
    );
    assert_eq!(edited.anniversary, None);

    // Neither a link nor a service: refused, and nothing written.
    let before = client.contact_item("personal", &uid).await.unwrap();
    let refused = client
        .edit_contact("personal", &uid, |contact| {
            contact
                .socials
                .push(Profile::default().with_username("ada"));
        })
        .await;
    assert!(
        matches!(refused, Err(Error::InvalidArgument(_))),
        "{refused:?}"
    );
    assert_eq!(client.contact_item("personal", &uid).await.unwrap(), before);
}

/// A card from an iPhone: its accounts in Apple's spelling, chat accounts
/// labelled in groups, the anniversary a labelled date.
const APPLE: &str = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:apple@example.com\r\n\
    N:Hopper;Grace;;;\r\nFN:Grace Hopper\r\n\
    X-SOCIALPROFILE;type=twitter;x-user=grace:http://twitter.com/grace\r\n\
    item1.IMPP;X-SERVICE-TYPE=Skype;type=pref:skype:grace\r\n\
    item1.X-ABLabel:Skype\r\n\
    item2.X-ABDATE;type=pref:1930-06-15\r\n\
    item2.X-ABLabel:_$!<Anniversary>!$_\r\n\
    END:VCARD\r\n";

#[tokio::test]
async fn an_apple_card_keeps_its_spelling_and_labels() {
    let harness = fixtures().await;
    let client = &harness.client;
    let uid = "apple@example.com";
    client
        .put_contact_item("personal", uid, APPLE, None)
        .await
        .unwrap();

    let grace = client.contact("personal", uid).await.unwrap();
    assert_eq!(
        fields(&grace.socials),
        [(
            Some("twitter"),
            Some("grace"),
            Some("http://twitter.com/grace")
        )]
    );
    assert_eq!(
        fields(&grace.chats),
        [(Some("Skype"), None, Some("skype:grace"))]
    );
    assert_eq!(
        grace.anniversary,
        Some(Birthday::Date(
            NaiveDate::from_ymd_opt(1930, 6, 15).unwrap()
        ))
    );

    client
        .edit_contact("personal", uid, |contact| {
            contact.chats[0].uri = Some("skype:amazing.grace".into());
            contact
                .socials
                .push(Profile::social("Mastodon", "@grace@example.social"));
            contact.anniversary = Some(Birthday::Date(
                NaiveDate::from_ymd_opt(1930, 6, 16).unwrap(),
            ));
        })
        .await
        .unwrap();

    // Unfolded, to look for whole lines.
    let text = stored(&harness, "contacts/personal/apple@example.com.vcf").replace("\r\n ", "");
    for kept in [
        "VERSION:3.0\r\n",
        "X-SOCIALPROFILE;type=twitter;x-user=grace:http://twitter.com/grace\r\n",
        "item1.IMPP;X-SERVICE-TYPE=Skype;type=pref:skype:amazing.grace\r\n",
        "item1.X-ABLabel:Skype\r\n",
        "item2.X-ABDATE;type=pref:1930-06-16\r\n",
        "item2.X-ABLabel:_$!<Anniversary>!$_\r\n",
        "X-SOCIALPROFILE;TYPE=Mastodon;X-USER=@grace@example.social:x-apple:@grace@example.social\r\n",
    ] {
        assert!(text.contains(kept), "{kept:?} missing from {text}");
    }
    let mastodon = client.contact("personal", uid).await.unwrap().socials[1].clone();
    assert_eq!(
        mastodon.link().as_deref(),
        Some("https://example.social/@grace")
    );
}

#[tokio::test]
async fn groups_are_read_created_and_edited() {
    let harness = fixtures().await;
    let client = &harness.client;

    let team = client.group("personal", "team").await.unwrap();
    assert_eq!(team.name, "Team");
    assert_eq!(team.members, ["grace@example.com"]);
    assert!(matches!(
        client.contact("personal", "team").await,
        Err(Error::InvalidArgument(_))
    ));
    assert!(matches!(
        client.group("personal", "grace@example.com").await,
        Err(Error::InvalidArgument(_))
    ));

    let ada = client
        .create_contact("personal", &Contact::new("Ada Lovelace"))
        .await
        .unwrap();
    client
        .edit_group("personal", "team", |group| {
            group.name = "The team".into();
            group.members.push(ada.clone());
        })
        .await
        .unwrap();
    let team = client.group("personal", "team").await.unwrap();
    assert_eq!(team.name, "The team");
    assert_eq!(team.members, ["grace@example.com".to_owned(), ada.clone()]);
    let text = stored(&harness, "contacts/personal/team.vcf");
    assert!(
        text.contains("MEMBER:urn:uuid:grace@example.com\r\n"),
        "{text}"
    );

    let mut friends = Group::new("Friends");
    friends.members = vec![ada.clone()];
    let uid = client.create_group("personal", &friends).await.unwrap();
    assert_eq!(client.group("personal", &uid).await.unwrap(), friends);
    let listed = client.contacts(&["personal"]).await.unwrap();
    assert!(listed.iter().any(|c| c.uid == uid && c.is_group));
}

#[tokio::test]
async fn a_photo_is_read_set_and_removed() {
    let harness = fixtures().await;
    let client = &harness.client;
    assert!(matches!(
        client
            .contact_photo("personal", "grace@example.com")
            .await
            .unwrap(),
        Some(Photo::Bytes { .. })
    ));

    let uid = client
        .create_contact("personal", &Contact::new("Ada Lovelace"))
        .await
        .unwrap();
    assert_eq!(client.contact_photo("personal", &uid).await.unwrap(), None);
    let jpeg = [0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, b'J', b'F', b'I', b'F'];
    client
        .set_contact_photo("personal", &uid, &jpeg, "image/jpeg")
        .await
        .unwrap();
    let Some(Photo::Bytes { data, mime }) = client.contact_photo("personal", &uid).await.unwrap()
    else {
        panic!("no photo");
    };
    assert_eq!(data, jpeg);
    assert_eq!(mime.as_deref(), Some("image/jpeg"));

    client.remove_contact_photo("personal", &uid).await.unwrap();
    assert_eq!(client.contact_photo("personal", &uid).await.unwrap(), None);
    // Nothing to remove is no error.
    client.remove_contact_photo("personal", &uid).await.unwrap();
}

fn berlin(text: &str) -> Time {
    Time::Zoned(
        NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap(),
        "Europe/Berlin".parse::<Tz>().unwrap(),
    )
}

/// The weekly series' occurrences, and those of any series split off it, by
/// start.
async fn weekly(client: &Client) -> Vec<Occurrence> {
    let mut occurrences: Vec<Occurrence> = client
        .occurrences(day("2026-10-01"), day("2026-11-15"), &["personal"])
        .await
        .unwrap()
        .into_iter()
        .filter(|o| o.uid != "holiday")
        .collect();
    occurrences.sort_by_key(|o| instant(o.start));
    occurrences
}

fn starts(occurrences: &[Occurrence]) -> Vec<DateTime<Utc>> {
    occurrences.iter().map(|o| instant(o.start)).collect()
}

fn summaries(occurrences: &[Occurrence]) -> Vec<&str> {
    occurrences.iter().map(|o| o.summary.as_str()).collect()
}

#[tokio::test]
async fn an_event_is_created_read_edited_and_removed() {
    let harness = fixtures().await;
    let client = &harness.client;

    let mut dentist = Event::new(
        "Dentist",
        berlin("2026-10-07 15:00"),
        berlin("2026-10-07 16:00"),
    );
    dentist.location = Some("Main Street 1".into());
    dentist.alarms = vec![Duration::minutes(-15)];
    let uid = client.create_event("personal", &dentist).await.unwrap();

    assert_eq!(client.event("personal", &uid).await.unwrap(), dentist);
    let listed = client
        .occurrences(day("2026-10-07"), day("2026-10-08"), &["personal"])
        .await
        .unwrap();
    let occurrence = listed.iter().find(|o| o.uid == uid).unwrap();
    assert_eq!(instant(occurrence.start), utc("2026-10-07T13:00:00Z"));
    assert_eq!(client.event_at(occurrence).await.unwrap(), dentist);

    client
        .edit_event("personal", &uid, |event| {
            event.summary = "Dentist, check-up".into();
        })
        .await
        .unwrap();
    let edited = client.event("personal", &uid).await.unwrap();
    assert_eq!(edited.summary, "Dentist, check-up");
    assert_eq!(edited.location, dentist.location);

    client.remove_event("personal", &uid).await.unwrap();
    assert!(matches!(
        client.event("personal", &uid).await,
        Err(Error::NotFound(_))
    ));
}

#[tokio::test]
async fn an_events_status_privacy_and_call_are_created_read_and_edited() {
    let harness = fixtures().await;
    let client = &harness.client;

    let mut call = Event::new(
        "Design review",
        berlin("2026-10-08 10:00"),
        berlin("2026-10-08 11:00"),
    );
    call.status = Some(EventStatus::Tentative);
    call.busy = false;
    call.privacy = Some(Privacy::Private);
    call.categories = vec!["work".into(), "design, ux".into()];
    call.url = Some("https://example.org/review".into());
    call.color = Some("turquoise".into());
    call.conferences =
        vec![Conference::video("https://meet.jit.si/review").with_label("Join the call")];
    let uid = client.create_event("personal", &call).await.unwrap();

    let read = client.event("personal", &uid).await.unwrap();
    assert_eq!(read.status, call.status);
    assert!(!read.busy);
    assert_eq!(read.privacy, call.privacy);
    assert_eq!(read.categories, call.categories);
    assert_eq!(read.url, call.url);
    assert_eq!(read.color, call.color);
    assert_eq!(read.conferences.len(), 1);
    assert_eq!(read.conferences[0].uri, "https://meet.jit.si/review");
    assert_eq!(read.conferences[0].label.as_deref(), Some("Join the call"));
    assert_eq!(read.conferences[0].features, ["audio", "video"]);
    let text = client.calendar_item("personal", &uid).await.unwrap().text;
    assert!(
        text.replace("\r\n ", "").contains(
            "CONFERENCE;VALUE=URI;FEATURE=AUDIO,VIDEO;LABEL=Join the call:https://meet.jit.si/review\r\n"
        ),
        "{text}"
    );

    client
        .edit_event("personal", &uid, |event| {
            event.status = Some(EventStatus::Cancelled);
            event.busy = true;
            event.privacy = None;
            event.conferences.clear();
        })
        .await
        .unwrap();
    let edited = client.event("personal", &uid).await.unwrap();
    assert_eq!(edited.status, Some(EventStatus::Cancelled));
    assert!(edited.busy);
    assert_eq!(edited.privacy, None);
    assert!(edited.conferences.is_empty());
    assert_eq!(edited.categories, call.categories);
    assert_eq!(edited.summary, "Design review");
}

/// The extras follow an edit's scope like any other field: one instance
/// alone, the instances from one on, or the series.
#[tokio::test]
async fn an_events_extras_follow_the_scope_of_an_edit() {
    let harness = fixtures().await;
    let client = &harness.client;
    let occurrences = weekly(client).await;

    client
        .edit_occurrence(&occurrences[2], Scope::This, |event| {
            event.status = Some(EventStatus::Cancelled);
        })
        .await
        .unwrap();
    client
        .edit_occurrence(&occurrences[0], Scope::All, |event| {
            event.conferences = vec![Conference::video("https://meet.jit.si/weekly")];
        })
        .await
        .unwrap();

    let at = |o: &Occurrence| {
        let client = client.clone();
        let o = o.clone();
        async move { client.event_at(&o).await.unwrap() }
    };
    let after = weekly(client).await;
    assert_eq!(starts(&after), starts(&occurrences));
    let events = [
        at(&after[0]).await,
        at(&after[1]).await,
        at(&after[2]).await,
        at(&after[3]).await,
    ];
    let status: Vec<_> = events.iter().map(|e| e.status.clone()).collect();
    assert_eq!(
        status,
        [None, None, Some(EventStatus::Cancelled), None],
        "only the third instance is cancelled"
    );
    let calls: Vec<usize> = events.iter().map(|e| e.conferences.len()).collect();
    // The series has the call; the instances edited alone keep their own
    // components, which were made before it.
    assert_eq!(calls, [1, 0, 0, 1]);

    client
        .edit_occurrence(&after[3], Scope::ThisAndFollowing, |event| {
            event.categories = vec!["retro".into()];
        })
        .await
        .unwrap();
    let split = weekly(client).await;
    assert_ne!(split[3].uid, WEEKLY);
    assert_eq!(at(&split[3]).await.categories, ["retro"]);
    assert!(at(&split[0]).await.categories.is_empty());
    assert_eq!(at(&split[3]).await.conferences.len(), 1);
}

/// Renaming a series keeps the VTIMEZONE, the vendor lines, the other
/// client's PRODID and the instance edited alone.
#[tokio::test]
async fn a_series_edit_keeps_what_the_types_do_not_carry() {
    let harness = fixtures().await;
    let client = &harness.client;
    let series = client.event("personal", WEEKLY).await.unwrap();
    assert_eq!(
        series.repeat,
        Repeat::Every(Recurrence {
            freq: Freq::Weekly,
            interval: 1,
            until: Until::Count(4),
        })
    );

    client
        .edit_event("personal", WEEKLY, |event| {
            event.summary = "Weekly sync, renamed".into();
        })
        .await
        .unwrap();

    let text = stored(&harness, "calendars/personal/weekly.ics");
    for kept in [
        "PRODID:-//Example Corp.//Weird Client 1.0//EN\r\n",
        "X-WR-CALNAME:Personal\r\n",
        "BEGIN:VTIMEZONE\r\n",
        "X-VENDOR-THING;X-PARAM=1:keep me\r\n",
        "SUMMARY:Weekly sync, moved\r\n",
    ] {
        assert!(text.contains(kept), "lost {kept:?} in {text}");
    }
    assert_eq!(
        summaries(&weekly(client).await),
        [
            "Weekly sync, renamed",
            "Weekly sync, moved",
            "Weekly sync, renamed",
            "Weekly sync, renamed"
        ]
    );
}

/// An occurrence opens as itself: the instance edited alone with its own
/// time, another at its place in the series, both with the series' rule.
#[tokio::test]
async fn an_occurrence_opens_as_itself() {
    let harness = fixtures().await;
    let client = &harness.client;
    let occurrences = weekly(client).await;

    let moved = client.event_at(&occurrences[1]).await.unwrap();
    assert_eq!(moved.summary, "Weekly sync, moved");
    assert_eq!(moved.start, berlin("2026-10-19 11:00"));
    assert!(matches!(moved.repeat, Repeat::Every(_)));

    let third = client.event_at(&occurrences[2]).await.unwrap();
    assert!(third.summary.starts_with("Weekly sync with"));
    assert_eq!(third.start, berlin("2026-10-26 09:00"));
    assert_eq!(third.end, berlin("2026-10-26 09:30"));
}

#[tokio::test]
async fn one_occurrence_is_edited_alone_and_reverted() {
    let harness = fixtures().await;
    let client = &harness.client;
    let occurrences = weekly(client).await;

    client
        .edit_occurrence(&occurrences[2], Scope::This, |event| {
            event.summary = "Retro".into();
        })
        .await
        .unwrap();
    // The instance already edited alone is edited again, at its own time.
    client
        .edit_occurrence(&occurrences[1], Scope::This, |event| {
            event.location = Some("Room 2".into());
        })
        .await
        .unwrap();

    let after = weekly(client).await;
    assert_eq!(starts(&after), starts(&occurrences));
    let names = summaries(&after);
    assert_eq!(names[1], "Weekly sync, moved");
    assert_eq!(names[2], "Retro");
    assert_eq!(names[0], names[3]);
    assert_eq!(after[1].location.as_deref(), Some("Room 2"));

    let refused = client
        .edit_occurrence(&after[2], Scope::This, |event| event.repeat = Repeat::Never)
        .await;
    assert!(
        matches!(refused, Err(Error::InvalidArgument(_))),
        "{refused:?}"
    );

    client.revert_occurrence(&after[2]).await.unwrap();
    assert_eq!(summaries(&weekly(client).await)[2], names[0]);
}

#[tokio::test]
async fn this_and_following_splits_the_series() {
    let harness = fixtures().await;
    let client = &harness.client;
    let occurrences = weekly(client).await;

    // An edit that changes nothing doesn't split the series either.
    let before = stored(&harness, "calendars/personal/weekly.ics");
    client
        .edit_occurrence(&occurrences[2], Scope::ThisAndFollowing, |_| {})
        .await
        .unwrap();
    assert_eq!(stored(&harness, "calendars/personal/weekly.ics"), before);

    client
        .edit_occurrence(&occurrences[2], Scope::ThisAndFollowing, |event| {
            event.summary = "Later sync".into();
        })
        .await
        .unwrap();

    let after = weekly(client).await;
    assert_eq!(starts(&after), starts(&occurrences));
    assert_eq!(
        summaries(&after)[1..],
        ["Weekly sync, moved", "Later sync", "Later sync"]
    );
    assert_eq!(after[0].uid, WEEKLY);
    assert_ne!(after[2].uid, WEEKLY);
}

/// Moving a series by an hour from one of its instances moves every instance,
/// keeps the instance edited alone attached at its own time, and keeps an
/// excluded instance excluded.
#[tokio::test]
async fn moving_a_series_moves_its_instances_along() {
    let harness = fixtures().await;
    let client = &harness.client;
    let occurrences = weekly(client).await;
    client
        .remove_occurrence(&occurrences[3], Scope::This)
        .await
        .unwrap();

    client
        .edit_occurrence(&occurrences[2], Scope::All, |event| {
            event.start = berlin("2026-10-26 10:00");
            event.end = berlin("2026-10-26 10:30");
        })
        .await
        .unwrap();

    let after = weekly(client).await;
    assert_eq!(
        starts(&after),
        [
            utc("2026-10-12T08:00:00Z"),
            // Moved to 11:00 on its own, so it stays there.
            utc("2026-10-19T09:00:00Z"),
            utc("2026-10-26T09:00:00Z"),
        ]
    );
    assert_eq!(after[1].summary, "Weekly sync, moved");
    let series = client.event("personal", WEEKLY).await.unwrap();
    assert_eq!(series.start, berlin("2026-10-12 10:00"));
    assert_eq!(series.end, berlin("2026-10-12 10:30"));
}

/// Moved by exactly a week, the instance edited alone on 19 October takes
/// the RECURRENCE-ID the one on 26 October had. Neither may be lost.
#[tokio::test]
async fn moving_a_series_by_one_interval_loses_no_instance() {
    let harness = fixtures().await;
    let client = &harness.client;
    let occurrences = weekly(client).await;
    client
        .edit_occurrence(&occurrences[2], Scope::This, |event| {
            event.summary = "Third".into();
        })
        .await
        .unwrap();

    client
        .edit_occurrence(&occurrences[0], Scope::All, |event| {
            event.start = berlin("2026-10-19 09:00");
            event.end = berlin("2026-10-19 09:30");
        })
        .await
        .unwrap();

    let after = weekly(client).await;
    assert_eq!(
        starts(&after),
        [
            utc("2026-10-19T07:00:00Z"),
            // Moved to 11:00 on 19 October on its own, so it stays there,
            // now standing in for the instance of 26 October.
            utc("2026-10-19T09:00:00Z"),
            utc("2026-11-02T08:00:00Z"),
            utc("2026-11-09T08:00:00Z"),
        ]
    );
    assert_eq!(summaries(&after)[1..3], ["Weekly sync, moved", "Third"]);
}

#[tokio::test]
async fn occurrences_are_removed_by_scope() {
    let harness = fixtures().await;
    let client = &harness.client;
    let occurrences = weekly(client).await;

    client
        .remove_occurrence(&occurrences[2], Scope::This)
        .await
        .unwrap();
    assert_eq!(weekly(client).await.len(), 3);

    client
        .remove_occurrence(&occurrences[1], Scope::ThisAndFollowing)
        .await
        .unwrap();
    assert_eq!(starts(&weekly(client).await), starts(&occurrences[..1]));

    client
        .remove_occurrence(&occurrences[0], Scope::All)
        .await
        .unwrap();
    assert!(weekly(client).await.is_empty());
    assert!(matches!(
        client.calendar_item("personal", WEEKLY).await,
        Err(Error::NotFound(_))
    ));
}

/// The next listing a view gives, or a panic if none comes in time.
async fn next<T>(view: &mut Live<T>) -> Arc<[T]> {
    tokio::time::timeout(ANNOUNCED_WITHIN, view.next())
        .await
        .expect("the view gave no listing in time")
        .expect("the view ended")
        .unwrap()
}

/// Asserts that a view gives no listing for a while.
async fn assert_still<T>(view: &mut Live<T>) {
    assert!(
        tokio::time::timeout(QUIET_FOR, view.next()).await.is_err(),
        "the view gave a listing it had no reason to"
    );
}

#[tokio::test]
async fn the_agenda_view_follows_its_calendars_in_an_agendas_order() {
    let harness = fixtures().await;
    let client = &harness.client;
    let mut view = client
        .watch_agenda(day("2026-10-01"), day("2026-11-15"), &["personal"])
        .await
        .unwrap();

    let first = next(&mut view).await;
    let days: Vec<NaiveDate> = first.iter().map(|o| o.start.date()).collect();
    assert_eq!(
        days,
        [
            day("2026-10-12"),
            day("2026-10-19"),
            day("2026-10-26"),
            day("2026-10-31"),
            day("2026-11-02"),
        ]
    );

    // Neither a contact nor another calendar is the view's business.
    client
        .create_contact("personal", &Contact::new("Ada Lovelace"))
        .await
        .unwrap();
    client
        .create_event(
            "work",
            &Event::new(
                "Standup",
                berlin("2026-10-13 09:00"),
                berlin("2026-10-13 09:15"),
            ),
        )
        .await
        .unwrap();
    assert_still(&mut view).await;

    let uid = client
        .create_event(
            "personal",
            &Event::new(
                "Dentist",
                berlin("2026-10-12 08:00"),
                berlin("2026-10-12 09:00"),
            ),
        )
        .await
        .unwrap();
    let second = next(&mut view).await;
    assert_eq!(second.len(), 6);
    assert_eq!(
        second[0].uid, uid,
        "08:00 comes before 09:00 on the same day"
    );
}

#[tokio::test]
async fn the_dates_view_follows_changes() {
    let harness = fixtures().await;
    let client = &harness.client;
    let mut dates = client
        .watch_dates(day("2026-10-01"), day("2027-10-01"), &[])
        .await
        .unwrap();
    assert!(next(&mut dates).await.is_empty());

    let mut ada = Contact::new("Ada Lovelace");
    ada.anniversary = Some(Birthday::Date(NaiveDate::from_ymd_opt(1835, 7, 8).unwrap()));
    client.create_contact("personal", &ada).await.unwrap();
    let listed = next(&mut dates).await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].date, day("2027-07-08"));
    assert_eq!(listed[0].years, Some(192));
}

#[tokio::test]
async fn the_task_contact_and_collection_views_follow_changes() {
    let harness = fixtures().await;
    let client = &harness.client;
    let mut todos = client.watch_todos(&["work"]).await.unwrap();
    let mut contacts = client.watch_contacts(&[]).await.unwrap();
    let mut collections = client.watch_collections().await.unwrap();
    assert_eq!(next(&mut todos).await.len(), 2);
    assert_eq!(next(&mut contacts).await.len(), 2);
    let count = next(&mut collections).await.len();

    client.set_todo_done("work", "plants", true).await.unwrap();
    let listed = next(&mut todos).await;
    let plants = listed.iter().find(|t| t.uid == "plants").unwrap();
    assert_eq!(plants.status, TodoStatus::Completed);

    client
        .create_contact("personal", &Contact::new("Ada Lovelace"))
        .await
        .unwrap();
    assert_eq!(next(&mut contacts).await.len(), 3);

    client
        .create_collection(CollectionKind::Calendar, "Garden", None)
        .await
        .unwrap();
    assert_eq!(next(&mut collections).await.len(), count + 1);
}
