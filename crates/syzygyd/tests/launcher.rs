// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Phase 6's gate, the launcher half: the `agenda`, `todo` and `who`
//! plugins answering pop-launcher's requests from what `syzygyd` serves.

mod common;

use common::fixtures::{day, fixtures};
use syzygy_client::TodoStatus;
use syzygy_launcher::{ContextOption, Effect, Plugin, Reply, Request, Response};

/// An open task, added to the fixtures by one test.
const TAXES: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//test//EN\r\n\
    BEGIN:VTODO\r\nUID:taxes\r\nDTSTAMP:20261001T120000Z\r\nSUMMARY:File the taxes\r\n\
    STATUS:NEEDS-ACTION\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";

/// The titles and subtitles a reply shows, in order.
fn shown(reply: &Reply) -> Vec<(String, String)> {
    reply
        .responses
        .iter()
        .filter_map(|response| match response {
            Response::Append(result) => Some((result.name.clone(), result.description.clone())),
            _ => None,
        })
        .collect()
}

fn search(text: &str) -> Request {
    Request::Search(text.to_owned())
}

#[tokio::test]
async fn the_agenda_lists_the_week_ahead_or_what_matches() {
    let harness = fixtures().await;
    let mut plugin = Plugin::new(harness.client.clone()).on(day("2026-10-10"));

    let week = plugin.handle(search("agenda")).await;
    assert_eq!(week.responses.last(), Some(&Response::Finished));
    let titles: Vec<String> = shown(&week).into_iter().map(|(name, _)| name).collect();
    assert_eq!(
        titles,
        ["Weekly sync with a summary long enough that a careful client folds it across two lines"]
    );

    let found = plugin.handle(search("agenda reformation")).await;
    let found = shown(&found);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, "Reformation Day");
    assert_eq!(found[0].1, "Sat 31 Oct 2026");

    let chosen = plugin.handle(Request::Activate(0)).await;
    assert_eq!(chosen.effect, Some(Effect::CalendarApp));
}

#[tokio::test]
async fn choosing_a_task_marks_it_done() {
    let harness = fixtures().await;
    let mut plugin = Plugin::new(harness.client.clone()).on(day("2026-10-10"));

    let open = plugin.handle(search("todo")).await;
    let open = shown(&open);
    assert_eq!(
        open,
        [(
            "Water the plants".to_owned(),
            "Due Mon 5 Oct 2026".to_owned()
        )]
    );
    assert_eq!(
        plugin.handle(search("todo taxes")).await.responses,
        [Response::Finished]
    );

    plugin.handle(search("todo garden")).await;
    let chosen = plugin.handle(Request::Activate(0)).await;
    assert_eq!(chosen.responses, [Response::Close]);
    assert_eq!(chosen.effect, None);

    let todos = harness.client.todos(&[]).await.unwrap();
    let plants = todos.iter().find(|t| t.uid == "plants").unwrap();
    assert_eq!(plants.status, TodoStatus::Completed);
    assert!(plants.completed.is_some());
    // Only the status lines changed; the rest of the task is as it was.
    assert_eq!(plants.parent.as_deref(), Some("garden"));
    assert_eq!(plants.categories, ["garden", "home"]);
    assert!(shown(&plugin.handle(search("todo")).await).is_empty());

    // The context menu's one option does the same.
    harness
        .client
        .put_calendar_item("work", "taxes", TAXES, None)
        .await
        .unwrap();
    plugin.handle(search("todo taxes")).await;
    let menu = plugin.handle(Request::Context(0)).await;
    assert_eq!(
        menu.responses,
        [Response::Context {
            id: 0,
            options: vec![ContextOption {
                id: 0,
                name: "Mark done".to_owned()
            }]
        }]
    );
    let chosen = plugin
        .handle(Request::ActivateContext { id: 0, context: 0 })
        .await;
    assert_eq!(chosen.responses, [Response::Close]);
    let todos = harness.client.todos(&[]).await.unwrap();
    let taxes = todos.iter().find(|t| t.uid == "taxes").unwrap();
    assert_eq!(taxes.status, TodoStatus::Completed);
}

#[tokio::test]
async fn choosing_a_contact_writes_or_calls() {
    let harness = fixtures().await;
    let mut plugin = Plugin::new(harness.client.clone());

    let found = plugin.handle(search("who navy")).await;
    assert_eq!(
        shown(&found),
        [("Grace Hopper".to_owned(), "grace@navy.example".to_owned())]
    );
    let chosen = plugin.handle(Request::Activate(0)).await;
    assert_eq!(chosen.responses, [Response::Close]);
    assert_eq!(
        chosen.effect,
        Some(Effect::Open("mailto:grace@navy.example".into()))
    );

    let context = plugin.handle(Request::Context(0)).await;
    let [Response::Context { options, .. }] = context.responses.as_slice() else {
        panic!("{context:?}");
    };
    let names: Vec<&str> = options.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(names, ["Write an email", "Call"]);
    let called = plugin
        .handle(Request::ActivateContext { id: 0, context: 1 })
        .await;
    assert_eq!(called.effect, Some(Effect::Open("tel:+15551234567".into())));

    // With nothing typed, people are listed and groups are not.
    let everyone = shown(&plugin.handle(search("who")).await);
    let names: Vec<&str> = everyone.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["Grace Hopper"]);
}
