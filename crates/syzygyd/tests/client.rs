// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! The client's higher level, against a real `syzygyd`: events, tasks and
//! contacts read and edited as syzygy's own types, and the views that keep
//! themselves current.

mod common;

use chrono::NaiveDate;
use common::fixtures::{day, fixtures};
use syzygy_client::{Birthday, Contact, Error, Group, Labeled, Photo, Time, Todo, TodoStatus};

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
