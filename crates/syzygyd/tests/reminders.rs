// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Phase 4's gate: alarms going off as notifications, once, snoozed,
//! dismissed, clicked, caught up with, and left to Slate while it runs.

mod common;

use std::time::Duration as StdDuration;

use chrono::{Duration, Utc};
use common::notifications::Notifications;
use common::{Data, Harness, PrivateBus, next_matching};
use syzygy_client::{Change, ItemKind};
use zbus::fdo::RequestNameFlags;

/// An iCalendar stamp `offset` from now, to the second.
fn stamp(offset: Duration) -> String {
    (Utc::now() + offset).format("%Y%m%dT%H%M%SZ").to_string()
}

/// An event starting at `start` with an alarm `before` it.
fn event_with_alarm(uid: &str, summary: &str, start: Duration, before: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//test//EN\r\nBEGIN:VEVENT\r\nUID:{uid}\r\n\
         DTSTAMP:20261001T120000Z\r\nDTSTART:{}\r\nDTEND:{}\r\nSUMMARY:{summary}\r\n\
         LOCATION:Room 4\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:{summary}\r\n\
         TRIGGER:-{before}\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        stamp(start),
        stamp(start + Duration::minutes(30)),
    )
}

/// An event whose alarm goes off in `seconds`.
fn due_in(uid: &str, summary: &str, seconds: i64) -> String {
    event_with_alarm(uid, summary, Duration::seconds(600 + seconds), "PT10M")
}

struct Setup {
    harness: Harness,
    notifications: Notifications,
}

impl Setup {
    async fn start(data: Data) -> Self {
        data.write("calendars/personal/displayname", "Personal");
        let bus = PrivateBus::start();
        // On the bus before the daemon, as a desktop's is.
        let notifications = Notifications::serve(&bus).await;
        let harness = Harness::start_on(bus, data).await;
        Self {
            harness,
            notifications,
        }
    }

    async fn put(&self, uid: &str, text: &str) {
        self.harness
            .client
            .put_calendar_item("personal", uid, text, None)
            .await
            .unwrap();
    }
}

fn fired(change: &Change) -> bool {
    matches!(change, Change::ReminderFired(_))
}

#[tokio::test]
async fn an_alarm_goes_off_once_when_due() {
    let setup = Setup::start(Data::new()).await;
    let mut changes = setup.harness.client.changes().await.unwrap();
    assert!(setup.harness.client.reminders_active().await.unwrap());

    setup.put("standup", &due_in("standup", "Standup", 2)).await;
    let Change::ReminderFired(reminder) = next_matching(&mut changes, fired).await else {
        unreachable!()
    };
    assert_eq!(reminder.uid, "standup");
    assert_eq!(reminder.kind, ItemKind::Event);
    assert_eq!(reminder.calendar, "personal");
    assert_eq!(reminder.summary, "Standup");
    assert_eq!(reminder.location, "Room 4");

    let shown = setup.notifications.wait_for(1).await;
    assert_eq!(shown[0].summary, "Standup");
    assert!(shown[0].body.ends_with(" · Room 4"), "{:?}", shown[0].body);
    assert!(shown[0].actions.contains(&"snooze".to_owned()));

    tokio::time::sleep(StdDuration::from_secs(2)).await;
    assert_eq!(setup.notifications.shown().len(), 1, "it went off twice");
    let memory =
        std::fs::read_to_string(setup.harness.data.path().join("state/reminders.json")).unwrap();
    assert!(memory.contains(&reminder.id), "{memory}");
}

#[tokio::test]
async fn a_task_due_soon_is_reminded_of_too() {
    let setup = Setup::start(Data::new()).await;
    let due = stamp(Duration::seconds(602));
    let task = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//test//EN\r\nBEGIN:VTODO\r\nUID:taxes\r\n\
         DTSTAMP:20261001T120000Z\r\nDUE:{due}\r\nSUMMARY:File the taxes\r\nBEGIN:VALARM\r\n\
         ACTION:DISPLAY\r\nDESCRIPTION:Taxes\r\nTRIGGER;RELATED=END:-PT10M\r\nEND:VALARM\r\n\
         END:VTODO\r\nEND:VCALENDAR\r\n"
    );
    setup.put("taxes", &task).await;

    let shown = setup.notifications.wait_for(1).await;
    assert_eq!(shown[0].summary, "File the taxes");
    assert!(shown[0].body.starts_with("Due "), "{:?}", shown[0].body);
}

#[tokio::test]
async fn snoozing_puts_a_reminder_off_and_it_comes_back() {
    let setup = Setup::start(Data::new()).await;
    let client = &setup.harness.client;
    let mut changes = client.changes().await.unwrap();

    setup.put("call", &due_in("call", "Call Ada", 1)).await;
    let Change::ReminderFired(reminder) = next_matching(&mut changes, fired).await else {
        unreachable!()
    };
    let first = setup.notifications.wait_for(1).await[0].id;

    client
        .snooze_reminder(&reminder.id, StdDuration::from_secs(1))
        .await
        .unwrap();
    assert!(setup.notifications.closed().contains(&first));
    let Change::ReminderFired(again) = next_matching(&mut changes, fired).await else {
        unreachable!()
    };
    assert_eq!(again.id, reminder.id);
    let shown = setup.notifications.wait_for(2).await;

    // The notification's own button puts it off by ten minutes.
    setup.notifications.press(shown[1].id, "snooze").await;
    tokio::time::sleep(StdDuration::from_millis(500)).await;
    assert!(setup.notifications.closed().contains(&shown[1].id));
    let upcoming = client.upcoming_reminders(1).await.unwrap();
    assert_eq!(upcoming.len(), 1, "{upcoming:?}");
    assert_eq!(upcoming[0].id, reminder.id);
    let back = chrono::DateTime::parse_from_rfc3339(&upcoming[0].fires_at).unwrap();
    let wait = back.with_timezone(&Utc) - Utc::now();
    assert!(
        wait > Duration::minutes(9) && wait <= Duration::minutes(10),
        "{wait}"
    );
}

#[tokio::test]
async fn clicking_a_reminder_asks_for_its_event() {
    let setup = Setup::start(Data::new()).await;
    let mut changes = setup.harness.client.changes().await.unwrap();

    setup.put("review", &due_in("review", "Review", 1)).await;
    let shown = setup.notifications.wait_for(1).await;
    setup.notifications.press(shown[0].id, "default").await;

    let Change::ReminderActivated(reminder) =
        next_matching(&mut changes, |c| matches!(c, Change::ReminderActivated(_))).await
    else {
        unreachable!()
    };
    assert_eq!(reminder.uid, "review");
}

#[tokio::test]
async fn a_dismissed_reminder_stays_quiet() {
    let setup = Setup::start(Data::new()).await;
    let client = &setup.harness.client;

    setup.put("gym", &due_in("gym", "Gym", 3)).await;
    let upcoming = client.upcoming_reminders(1).await.unwrap();
    assert_eq!(upcoming.len(), 1, "{upcoming:?}");
    assert_eq!(upcoming[0].uid, "gym");
    client.dismiss_reminder(&upcoming[0].id).await.unwrap();

    tokio::time::sleep(StdDuration::from_secs(5)).await;
    assert!(setup.notifications.shown().is_empty());
    assert!(client.upcoming_reminders(1).await.unwrap().is_empty());

    let error = client.dismiss_reminder("event/nowhere").await.unwrap_err();
    assert!(
        matches!(error, syzygy_client::Error::NotFound(_)),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_reminder_days_ahead_can_be_dismissed() {
    // Past the day the engine plans ahead, within the week `Upcoming` lists.
    let setup = Setup::start(Data::new()).await;
    let client = &setup.harness.client;

    setup
        .put(
            "trip",
            &event_with_alarm("trip", "Trip", Duration::days(3), "PT10M"),
        )
        .await;
    let upcoming = client.upcoming_reminders(4 * 24).await.unwrap();
    assert_eq!(upcoming.len(), 1, "{upcoming:?}");
    client.dismiss_reminder(&upcoming[0].id).await.unwrap();
    assert!(client.upcoming_reminders(4 * 24).await.unwrap().is_empty());
}

#[tokio::test]
async fn reminders_missed_while_away_come_as_one() {
    let data = Data::new();
    // The daemon last looked two hours ago.
    let last_check = (Utc::now() - Duration::hours(2)).timestamp_millis();
    data.write(
        "state/reminders.json",
        &format!(r#"{{"last_check": {last_check}, "fired": {{}}, "snoozed": {{}}}}"#),
    );
    // Alarms an hour and half an hour ago, and one before the daemon looked.
    data.write(
        "calendars/personal/lunch.ics",
        &event_with_alarm("lunch", "Lunch", Duration::minutes(-50), "PT10M"),
    );
    data.write(
        "calendars/personal/coffee.ics",
        &event_with_alarm("coffee", "Coffee", Duration::minutes(-20), "PT10M"),
    );
    data.write(
        "calendars/personal/breakfast.ics",
        &event_with_alarm("breakfast", "Breakfast", Duration::minutes(-170), "PT10M"),
    );
    let setup = Setup::start(data).await;

    let shown = setup.notifications.wait_for(1).await;
    tokio::time::sleep(StdDuration::from_secs(1)).await;
    let shown_later = setup.notifications.shown();
    assert_eq!(shown_later.len(), 1, "{shown_later:?}");
    assert_eq!(shown[0].summary, "2 reminders went off while you were away");
    assert!(shown[0].body.contains("Lunch") && shown[0].body.contains("Coffee"));
    assert!(!shown[0].body.contains("Breakfast"));
}

#[tokio::test]
async fn reminders_are_left_to_slate_while_it_runs() {
    let setup = Setup::start(Data::new()).await;
    let client = &setup.harness.client;

    let slate = setup.harness.connect().await;
    slate
        .request_name_with_flags("com.magnetaros.Slate", RequestNameFlags::DoNotQueue.into())
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + StdDuration::from_secs(5);
    while client.reminders_active().await.unwrap() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "still active beside Slate"
        );
        tokio::time::sleep(StdDuration::from_millis(50)).await;
    }

    setup
        .put("slates", &due_in("slates", "Slate's to fire", 1))
        .await;
    tokio::time::sleep(StdDuration::from_secs(3)).await;
    assert!(setup.notifications.shown().is_empty());

    drop(slate);
    let deadline = tokio::time::Instant::now() + StdDuration::from_secs(5);
    while !client.reminders_active().await.unwrap() {
        assert!(tokio::time::Instant::now() < deadline, "did not take over");
        tokio::time::sleep(StdDuration::from_millis(50)).await;
    }
    setup.put("ours", &due_in("ours", "Ours to fire", 2)).await;
    let shown = setup.notifications.wait_for(1).await;
    tokio::time::sleep(StdDuration::from_millis(500)).await;
    let summaries: Vec<String> = setup
        .notifications
        .shown()
        .into_iter()
        .map(|shown| shown.summary)
        .collect();
    assert_eq!(
        summaries,
        ["Ours to fire"],
        "Slate's reminder was fired here: {shown:?}"
    );
}
