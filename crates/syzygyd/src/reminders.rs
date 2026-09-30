// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Reminders: the alarms of events and tasks, fired as desktop notifications
//! through `org.freedesktop.Notifications`.
//!
//! The engine plans a day ahead: every alarm of every occurrence and every
//! open task that goes off in the next 24 hours (and the last 24, to catch
//! up), from cosmic-pim's own alarm reading. It plans again when calendars
//! change, every ten minutes, and on resume, and otherwise sleeps until the
//! next alarm is due.
//!
//! An alarm fires if it is caught within five minutes of going off, as in
//! Slate. One found later than that, because the machine slept or the daemon
//! was not running, is gathered with the others into a single "while you
//! were away" notification. What has fired, been dismissed or snoozed is
//! remembered in `$XDG_STATE_HOME/syzygy/reminders.json`, so a restart fires
//! nothing twice.
//!
//! While Slate runs, it fires reminders itself: its daemon does, or, with no
//! daemon, the app. `syzygyd` fires none then, and when Slate goes it takes
//! over from that moment, leaving whatever came due before to Slate.
//!
//! Notification text is English for now; syzygy has no translations yet.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration as StdDuration;

use chrono::{DateTime, Days, Duration, TimeZone, Utc};
use cosmic_pim_core::model::{Alarm, TodoStatus};
use futures_util::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use syzygy_proto::{Error, ItemKind, OBJECT_PATH, Reminder};
use tokio::sync::{Notify, watch};
use zbus::Connection;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::Value;

use crate::wire;
use crate::worker::{Handle, State};

/// How late an alarm may be caught and still go off on its own.
const GRACE: Duration = Duration::minutes(5);

/// How long the notification's snooze button puts a reminder off.
const SNOOZE: Duration = Duration::minutes(10);

/// How far ahead the engine plans, and how far back it catches up.
const HORIZON: Duration = Duration::hours(24);

/// How far ahead `Upcoming` looks at most, and so how early a reminder can
/// be snoozed or dismissed.
const LOOK_AHEAD: Duration = Duration::days(7);

/// How often the plan is made again with nothing else asking for it, so the
/// horizon moves along.
const REPLAN: StdDuration = StdDuration::from_mins(10);

/// Fired reminders are remembered this long, well past the look back.
const REMEMBER: Duration = Duration::days(2);

#[zbus::proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications"
)]
trait Notifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: &[&str],
        hints: HashMap<&str, Value<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<u32>;

    fn close_notification(&self, id: u32) -> zbus::Result<()>;

    #[zbus(signal)]
    fn action_invoked(&self, id: u32, action_key: String) -> zbus::Result<()>;

    #[zbus(signal)]
    fn notification_closed(&self, id: u32, reason: u32) -> zbus::Result<()>;
}

/// One alarm going off, and when.
#[derive(Clone, Debug)]
pub struct Due {
    /// When it goes off.
    pub at: DateTime<Utc>,
    /// What goes off.
    pub reminder: Reminder,
}

/// What the engine remembers across restarts.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Memory {
    /// Up to when reminders have been looked at, in UTC milliseconds.
    last_check: Option<i64>,
    /// Reminders that went off or were dismissed, by id, with when they were
    /// due, in UTC milliseconds.
    fired: BTreeMap<String, i64>,
    /// Snoozed reminders, by id.
    snoozed: BTreeMap<String, Snoozed>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Snoozed {
    /// When it goes off again, in UTC milliseconds.
    until: i64,
    reminder: Reminder,
}

/// The reminder engine.
pub struct Reminders {
    connection: Connection,
    worker: Handle,
    memory_file: PathBuf,
    memory: Mutex<Memory>,
    plan: Mutex<Vec<Due>>,
    /// Notifications on screen, by the id the notification server gave them.
    shown: Mutex<HashMap<u32, Reminder>>,
    active: watch::Sender<bool>,
    kick: Notify,
}

impl Reminders {
    /// An engine remembering what fired in `state_dir`.
    pub fn new(connection: Connection, worker: Handle, state_dir: &std::path::Path) -> Arc<Self> {
        let memory_file = state_dir.join("reminders.json");
        let memory = match std::fs::read_to_string(&memory_file) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|error| {
                tracing::warn!(%error, "cannot read what reminders fired; starting afresh");
                Memory::default()
            }),
            Err(_) => Memory::default(),
        };
        Arc::new(Self {
            connection,
            worker,
            memory_file,
            memory: Mutex::new(memory),
            plan: Mutex::new(Vec::new()),
            shown: Mutex::new(HashMap::new()),
            active: watch::Sender::new(false),
            kick: Notify::new(),
        })
    }

    /// Whether reminders are fired here.
    pub fn active(&self) -> bool {
        *self.active.borrow()
    }

    /// The reminders coming within `hours`, soonest first.
    pub async fn upcoming(&self, hours: u32) -> Result<Vec<Reminder>, Error> {
        if i64::from(hours) > LOOK_AHEAD.num_hours() {
            return Err(Error::InvalidArgument(
                "upcoming looks a week ahead at most".into(),
            ));
        }
        let now = Utc::now();
        let until = now + Duration::hours(i64::from(hours));
        let plan = self
            .worker
            .run(move |state| state.reminders(now, until))
            .await?;
        let memory = lock(&self.memory);
        let mut coming: Vec<(DateTime<Utc>, Reminder)> = plan
            .into_iter()
            .filter(|due| !memory.fired.contains_key(&due.reminder.id))
            .map(|due| (due.at, due.reminder))
            .collect();
        for snoozed in memory.snoozed.values() {
            let at = from_ms(snoozed.until);
            if at >= now && at < until {
                let mut reminder = snoozed.reminder.clone();
                reminder.fires_at = wire::utc(at);
                coming.push((at, reminder));
            }
        }
        coming.sort_by_key(|(at, _)| *at);
        Ok(coming.into_iter().map(|(_, reminder)| reminder).collect())
    }

    /// Puts a reminder off by `seconds`.
    pub async fn snooze(&self, id: &str, seconds: u32) -> Result<(), Error> {
        let reminder = self.find(id).await?;
        self.put_off(reminder, Duration::seconds(i64::from(seconds)))
            .await;
        Ok(())
    }

    /// Has a reminder not go off again.
    pub async fn dismiss(&self, id: &str) -> Result<(), Error> {
        let reminder = self.find(id).await?;
        {
            let mut memory = lock(&self.memory);
            memory.snoozed.remove(id);
            memory
                .fired
                .insert(id.to_owned(), dealt_with(&reminder).timestamp_millis());
            self.save(&memory);
        }
        self.close(id).await;
        self.kick.notify_one();
        Ok(())
    }

    /// Runs the engine for as long as the task lives.
    pub async fn run(
        self: Arc<Self>,
        mut slate_daemon: watch::Receiver<bool>,
        mut slate_app: watch::Receiver<bool>,
        system: Option<Connection>,
    ) {
        let notifications = NotificationsProxy::new(&self.connection).await.ok();
        let mut actions = actions(notifications.as_ref()).await;
        let mut closed = closed(notifications.as_ref()).await;
        let mut resumes = crate::sync::resumed(system.as_ref()).await;
        let mut changes = self.worker.changes();
        let mut planned: Option<tokio::time::Instant> = None;
        // Whatever came due before this moment was Slate's to fire.
        let mut taken_over: Option<DateTime<Utc>> = None;
        let mut was_slate = false;

        loop {
            let slate = *slate_daemon.borrow_and_update() || *slate_app.borrow_and_update();
            if was_slate && !slate {
                taken_over = Some(Utc::now());
            }
            was_slate = slate;
            self.set_active(!slate).await;
            let looked = if slate {
                let mut memory = lock(&self.memory);
                memory.last_check = Some(Utc::now().timestamp_millis());
                self.save(&memory);
                None
            } else {
                if planned.is_none_or(|at| at.elapsed() >= REPLAN) {
                    self.replan().await;
                    planned = Some(tokio::time::Instant::now());
                }
                Some(self.fire_due(notifications.as_ref(), taken_over).await)
            };

            let wait = self.until_next(looked);
            tracing::debug!(?wait, "reminders asleep");
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                Ok(()) = changes.changed() => planned = None,
                Ok(()) = slate_daemon.changed() => planned = None,
                Ok(()) = slate_app.changed() => planned = None,
                () = self.kick.notified() => {}
                Some((id, action)) = actions.next() => self.on_action(id, &action).await,
                Some(id) = closed.next() => { lock(&self.shown).remove(&id); }
                Some(()) = resumes.next() => planned = None,
            }
        }
    }

    async fn replan(&self) {
        let now = Utc::now();
        let (from, until) = (now - HORIZON, now + HORIZON);
        match self
            .worker
            .run(move |state| state.reminders(from, until))
            .await
        {
            Ok(plan) => {
                tracing::debug!(
                    count = plan.len(),
                    next = ?plan.iter().map(|due| due.at).find(|at| *at > now),
                    "planned reminders"
                );
                *lock(&self.plan) = plan;
            }
            Err(error) => tracing::warn!(%error, "cannot plan reminders"),
        }
    }

    /// How long to sleep: until the next alarm or snooze, or the next plan.
    /// `looked` is when `fire_due` last went through the plan; with none,
    /// Slate is firing reminders and there is only the plan to wait for.
    fn until_next(&self, looked: Option<DateTime<Utc>>) -> StdDuration {
        let Some(looked) = looked else {
            return REPLAN;
        };
        let now = Utc::now();
        let memory = lock(&self.memory);
        // An alarm that came due since `fire_due` looked is due now, not
        // passed over.
        let next = lock(&self.plan)
            .iter()
            .filter(|due| due.at > looked && !memory.fired.contains_key(&due.reminder.id))
            .map(|due| due.at)
            .chain(
                memory
                    .snoozed
                    .values()
                    .map(|snoozed| from_ms(snoozed.until)),
            )
            .min();
        next.map_or(REPLAN, |at| {
            (at - now).to_std().unwrap_or_default().min(REPLAN)
        })
    }

    /// Fires what is due, gathers what was missed, and remembers both.
    /// Returns the moment it took as now.
    async fn fire_due(
        &self,
        notifications: Option<&NotificationsProxy<'_>>,
        taken_over: Option<DateTime<Utc>>,
    ) -> DateTime<Utc> {
        let now = Utc::now();
        let mut fire = Vec::new();
        let mut missed = Vec::new();
        {
            let mut memory = lock(&self.memory);
            let since = memory.last_check.map_or(now, from_ms).max(now - HORIZON);
            for due in lock(&self.plan).iter() {
                if due.at > now || memory.fired.contains_key(&due.reminder.id) {
                    continue;
                }
                memory
                    .fired
                    .insert(due.reminder.id.clone(), due.at.timestamp_millis());
                if taken_over.is_some_and(|moment| due.at < moment) {
                    // Due while Slate was firing reminders: Slate's.
                    continue;
                }
                if now - due.at <= GRACE {
                    fire.push(due.reminder.clone());
                } else if due.at > since {
                    missed.push(due.reminder.clone());
                }
                // Anything older came due before syzygyd was watching.
            }
            let woken: Vec<String> = memory
                .snoozed
                .iter()
                .filter(|(_, snoozed)| from_ms(snoozed.until) <= now)
                .map(|(id, _)| id.clone())
                .collect();
            for id in woken {
                if let Some(snoozed) = memory.snoozed.remove(&id) {
                    let mut reminder = snoozed.reminder;
                    reminder.fires_at = wire::utc(from_ms(snoozed.until));
                    fire.push(reminder);
                }
            }
            memory.last_check = Some(now.timestamp_millis());
            let forget_before = (now - REMEMBER).timestamp_millis();
            memory.fired.retain(|_, at| *at > forget_before);
            self.save(&memory);
        }

        for reminder in &fire {
            tracing::debug!(id = reminder.id, "firing a reminder");
            self.show(notifications, reminder).await;
            self.announce(reminder, "fired").await;
        }
        if !missed.is_empty() {
            show_missed(notifications, &missed).await;
            for reminder in &missed {
                self.announce(reminder, "fired").await;
            }
        }
        now
    }

    async fn show(&self, notifications: Option<&NotificationsProxy<'_>>, reminder: &Reminder) {
        let Some(notifications) = notifications else {
            return;
        };
        let summary = if reminder.summary.is_empty() {
            "Untitled"
        } else {
            &reminder.summary
        };
        let shown = notifications
            .notify(
                "Calendar",
                0,
                "x-office-calendar",
                summary,
                &describe(reminder),
                &["default", "Open", "snooze", "Snooze"],
                HashMap::from([("urgency", Value::U8(1))]),
                // Stays until someone deals with it.
                0,
            )
            .await;
        match shown {
            Ok(id) => {
                lock(&self.shown).insert(id, reminder.clone());
            }
            Err(error) => tracing::warn!(%error, "cannot show a reminder"),
        }
    }

    async fn on_action(&self, id: u32, action: &str) {
        let Some(reminder) = lock(&self.shown).get(&id).cloned() else {
            return;
        };
        match action {
            "snooze" => self.put_off(reminder, SNOOZE).await,
            "default" => self.announce(&reminder, "activated").await,
            _ => {}
        }
    }

    async fn put_off(&self, reminder: Reminder, by: Duration) {
        let until = Utc::now() + by;
        {
            let mut memory = lock(&self.memory);
            memory.fired.insert(
                reminder.id.clone(),
                dealt_with(&reminder).timestamp_millis(),
            );
            memory.snoozed.insert(
                reminder.id.clone(),
                Snoozed {
                    until: until.timestamp_millis(),
                    reminder: reminder.clone(),
                },
            );
            self.save(&memory);
        }
        self.close(&reminder.id).await;
        self.kick.notify_one();
    }

    /// Takes a reminder's notification off the screen, if it is on it.
    async fn close(&self, id: &str) {
        let on_screen: Vec<u32> = lock(&self.shown)
            .iter()
            .filter(|(_, reminder)| reminder.id == id)
            .map(|(number, _)| *number)
            .collect();
        if on_screen.is_empty() {
            return;
        }
        if let Ok(notifications) = NotificationsProxy::new(&self.connection).await {
            for number in on_screen {
                let _ = notifications.close_notification(number).await;
                lock(&self.shown).remove(&number);
            }
        }
    }

    /// A reminder by id: one the engine knows, or else one `Upcoming` would
    /// list, which the plan may not hold yet, or may not reach.
    async fn find(&self, id: &str) -> Result<Reminder, Error> {
        if let Some(reminder) = self.known(id) {
            return Ok(reminder);
        }
        let now = Utc::now();
        let (from, until) = (now - HORIZON, now + LOOK_AHEAD);
        let all = self
            .worker
            .run(move |state| state.reminders(from, until))
            .await?;
        all.into_iter()
            .map(|due| due.reminder)
            .find(|reminder| reminder.id == id)
            .ok_or_else(|| Error::NotFound(format!("no reminder {id}")))
    }

    /// A reminder by id, from what is on screen, planned or snoozed.
    fn known(&self, id: &str) -> Option<Reminder> {
        if let Some(reminder) = lock(&self.shown).values().find(|r| r.id == id) {
            return Some(reminder.clone());
        }
        if let Some(due) = lock(&self.plan).iter().find(|due| due.reminder.id == id) {
            return Some(due.reminder.clone());
        }
        lock(&self.memory)
            .snoozed
            .get(id)
            .map(|snoozed| snoozed.reminder.clone())
    }

    async fn announce(&self, reminder: &Reminder, what: &str) {
        let sent = async {
            let emitter = SignalEmitter::new(&self.connection, OBJECT_PATH)?;
            if what == "activated" {
                crate::bus::Reminders::activated(&emitter, reminder).await
            } else {
                crate::bus::Reminders::fired(&emitter, reminder).await
            }
        };
        if let Err(error) = sent.await {
            tracing::warn!(%error, "cannot announce a reminder");
        }
    }

    async fn set_active(&self, active: bool) {
        if self.active.send_replace(active) == active {
            return;
        }
        tracing::info!(active, "firing reminders here");
        let result = async {
            let reminders = self
                .connection
                .object_server()
                .interface::<_, crate::bus::Reminders>(OBJECT_PATH)
                .await?;
            let emitter = reminders.signal_emitter().clone();
            reminders.get().await.active_changed(&emitter).await
        };
        if let Err(error) = result.await {
            tracing::debug!(%error, "cannot announce whether reminders fire here");
        }
    }

    fn save(&self, memory: &Memory) {
        let saved = serde_json::to_string_pretty(memory)
            .map_err(std::io::Error::other)
            .and_then(|text| {
                cosmic_pim_core::atomic::write(&self.memory_file, &text, None)
                    .map(|_| ())
                    .map_err(std::io::Error::other)
            });
        if let Err(error) = saved {
            tracing::warn!(%error, "cannot remember which reminders fired");
        }
    }
}

impl State {
    /// Every alarm going off from `from` up to `until`: those of event
    /// occurrences, and those of tasks not done or cancelled.
    pub fn reminders(&self, from: DateTime<Utc>, until: DateTime<Utc>) -> Vec<Due> {
        let local = self.store.local_timezone();
        let mut out = Vec::new();

        // Alarms run ahead of what they are for, rarely by more than a day
        // or two; a week covers any that are meant.
        let first = from.with_timezone(&local).date_naive() - Days::new(1);
        let last = until.with_timezone(&local).date_naive() + Days::new(8);
        let occurrences = self
            .store
            .occurrences(first, last, &HashSet::new())
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "cannot read occurrences for reminders");
                Vec::new()
            });
        // A series' instances share their master's alarms; read them once.
        let mut alarms_of: HashMap<Component, Vec<Alarm>> = HashMap::new();
        for occurrence in &occurrences {
            let Ok(Some(event)) = self.store.event_instance(
                &occurrence.calendar_id,
                &occurrence.uid,
                occurrence.recurrence_id,
            ) else {
                continue;
            };
            let component = event.recurrence_id.and(occurrence.recurrence_id);
            let key = (
                occurrence.calendar_id.clone(),
                occurrence.uid.clone(),
                component,
            );
            let alarms = alarms_of
                .entry(key)
                .or_insert_with(|| self.store.alarms(&event).unwrap_or_default());
            let start = wire::instant(occurrence.start, local);
            let end = wire::instant(occurrence.end, local);
            let starts = wire::occurrence(occurrence, local, "").start;
            for alarm in alarms.iter() {
                let at = alarm.fires_at(start, end);
                if at < from || at >= until {
                    continue;
                }
                out.push(Due {
                    at,
                    reminder: Reminder {
                        id: reminder_id(
                            ItemKind::Event,
                            &occurrence.calendar_id,
                            &occurrence.uid,
                            occurrence.recurrence_id,
                            at,
                        ),
                        kind: ItemKind::Event,
                        calendar: occurrence.calendar_id.clone(),
                        uid: occurrence.uid.clone(),
                        recurrence_id: occurrence.recurrence_id.map(wire::utc).unwrap_or_default(),
                        summary: occurrence.summary.clone(),
                        location: occurrence.location.clone().unwrap_or_default(),
                        starts: starts.clone(),
                        fires_at: wire::utc(at),
                    },
                });
            }
        }

        for (todo, _) in self.catalog.todos(&[]) {
            if matches!(todo.status, TodoStatus::Completed | TodoStatus::Cancelled) {
                continue;
            }
            let due = todo.due.as_ref().map(|time| time.to_utc(local));
            let begins = todo.start.as_ref().map(|time| time.to_utc(local));
            let alarms = self.store.todo_alarms(todo).unwrap_or_default();
            for alarm in alarms {
                let at = match (alarm, begins.or(due), due.or(begins)) {
                    (Alarm::At(at), _, _) => at,
                    (_, Some(start), Some(end)) => alarm.fires_at(start, end),
                    // An offset from a date the task does not have.
                    _ => continue,
                };
                if at < from || at >= until {
                    continue;
                }
                out.push(Due {
                    at,
                    reminder: Reminder {
                        id: reminder_id(ItemKind::Todo, &todo.calendar_id, &todo.uid, None, at),
                        kind: ItemKind::Todo,
                        calendar: todo.calendar_id.clone(),
                        uid: todo.uid.clone(),
                        recurrence_id: String::new(),
                        summary: todo.summary.clone(),
                        location: String::new(),
                        starts: todo
                            .due
                            .as_ref()
                            .or(todo.start.as_ref())
                            .map(wire::event_time)
                            .unwrap_or_default(),
                        fires_at: wire::utc(at),
                    },
                });
            }
        }

        out.sort_by_key(|due| due.at);
        out
    }
}

/// One component of a calendar, by calendar, UID and, for an override, the
/// instance it overrides.
type Component = (String, String, Option<DateTime<Utc>>);

/// Names one alarm of one occurrence at one time. When any of them moves,
/// it is another reminder, and fires again.
fn reminder_id(
    kind: ItemKind,
    calendar: &str,
    uid: &str,
    instance: Option<DateTime<Utc>>,
    at: DateTime<Utc>,
) -> String {
    let kind = match kind {
        ItemKind::Todo => "todo",
        ItemKind::Event | ItemKind::Contact => "event",
    };
    let instance = instance.map_or_else(|| "-".to_owned(), wire::utc);
    format!("{kind}/{calendar}/{uid}/{instance}/{}", wire::utc(at))
}

/// The notification's body: when, and where.
fn describe(reminder: &Reminder) -> String {
    let when = when(&reminder.starts);
    let when = match reminder.kind {
        ItemKind::Todo if !when.is_empty() => format!("Due {when}"),
        _ => when,
    };
    [when, reminder.location.clone()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// A wire time as a person reads it: the date of an all-day one, the wall
/// clock time of the others, which already carry the local offset.
fn when(starts: &str) -> String {
    match starts.len() {
        10 => starts.to_owned(),
        n if n >= 16 => starts[11..16].to_owned(),
        _ => String::new(),
    }
}

/// One notification for everything that went off unseen.
async fn show_missed(notifications: Option<&NotificationsProxy<'_>>, missed: &[Reminder]) {
    let Some(notifications) = notifications else {
        return;
    };
    let summary = if missed.len() == 1 {
        "A reminder went off while you were away".to_owned()
    } else {
        format!("{} reminders went off while you were away", missed.len())
    };
    let mut lines: Vec<String> = missed
        .iter()
        .take(5)
        .map(|reminder| format!("• {} ({})", reminder.summary, when(&reminder.starts)))
        .collect();
    if missed.len() > 5 {
        lines.push(format!("and {} more", missed.len() - 5));
    }
    let shown = notifications
        .notify(
            "Calendar",
            0,
            "x-office-calendar",
            &summary,
            &lines.join("\n"),
            &[],
            HashMap::from([("urgency", Value::U8(1))]),
            0,
        )
        .await;
    if let Err(error) = shown {
        tracing::warn!(%error, "cannot show missed reminders");
    }
}

type Stream_<T> = std::pin::Pin<Box<dyn Stream<Item = T> + Send>>;

async fn actions(notifications: Option<&NotificationsProxy<'_>>) -> Stream_<(u32, String)> {
    let stream = match notifications {
        Some(notifications) => notifications.receive_action_invoked().await.ok(),
        None => None,
    };
    match stream {
        Some(signals) => Box::pin(signals.filter_map(|signal| async move {
            let args = signal.args().ok()?;
            Some((args.id, args.action_key))
        })),
        None => Box::pin(futures_util::stream::pending()),
    }
}

async fn closed(notifications: Option<&NotificationsProxy<'_>>) -> Stream_<u32> {
    let stream = match notifications {
        Some(notifications) => notifications.receive_notification_closed().await.ok(),
        None => None,
    };
    match stream {
        Some(signals) => {
            Box::pin(signals.filter_map(|signal| async move { Some(signal.args().ok()?.id) }))
        }
        None => Box::pin(futures_util::stream::pending()),
    }
}

/// When a reminder dismissed or snoozed now counts as having gone off: now,
/// or its own time if that is later, so one dealt with days ahead is still
/// remembered when its time comes.
fn dealt_with(reminder: &Reminder) -> DateTime<Utc> {
    let now = Utc::now();
    DateTime::parse_from_rfc3339(&reminder.fires_at)
        .map_or(now, |at| at.with_timezone(&Utc).max(now))
}

fn from_ms(ms: i64) -> DateTime<Utc> {
    Utc.timestamp_millis_opt(ms).single().unwrap_or_default()
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
