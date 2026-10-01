// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! A typed async client for `syzygyd`, the service that owns the user's
//! calendars, tasks and contacts on COSMIC.
//!
//! ```no_run
//! # async fn demo() -> Result<(), syzygy_client::Error> {
//! use chrono::NaiveDate;
//! use futures_util::StreamExt;
//!
//! let client = syzygy_client::Client::connect().await?;
//! let october = NaiveDate::from_ymd_opt(2026, 10, 1).unwrap();
//! let november = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
//!
//! // The agenda as it is now, then again after every change to it.
//! let mut agenda = client.watch_agenda(october, november, &[]).await?;
//! while let Some(listing) = agenda.next().await {
//!     for occurrence in listing?.iter() {
//!         println!("{} {}", occurrence.start.date(), occurrence.summary);
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! With the `model` feature, events, tasks and contacts are also read and
//! edited field by field, as syzygy's own `Event`, `Todo` and `Contact`
//! types:
//!
//! ```no_run
//! # #[cfg(feature = "model")]
//! # async fn demo(client: syzygy_client::Client) -> Result<(), syzygy_client::Error> {
//! client
//!     .edit_todo("personal", "plants", |todo| todo.summary = "Water the tomatoes".into())
//!     .await?;
//! # Ok(())
//! # }
//! ```
//!
//! Only what an edit changed is written, and every other byte of the file
//! stays as it was, including what these types don't carry. If another app
//! or a sync changed the file in between, the edit is made again on what is
//! there now.
//!
//! Every call fails with [`Error`]: `Error::ZBus` when the bus itself failed
//! or `syzygyd` could not be started, and the other variants as `syzygyd`
//! answered them.
//!
//! # What's here
//!
//! - **Views**, listings that keep themselves current: [`Client::watch_agenda`],
//!   [`Client::watch_todos`], [`Client::watch_contacts`],
//!   [`Client::watch_collections`].
//! - **Reading:** [`Client::collections`], [`Client::occurrences`],
//!   [`Client::todos`], [`Client::contacts`], [`Client::search_contacts`].
//! - **Staying current by hand:** [`Client::changes`], one stream of every
//!   [`Change`], whoever made it.
//! - **With the `model` feature:**
//!   - events: `event`, `event_at`, `create_event`, `edit_event`,
//!     `remove_event`, and for the occurrences of a series, by `Scope`:
//!     `edit_occurrence`, `remove_occurrence`, `revert_occurrence`;
//!   - tasks: `todo`, `create_todo`, `edit_todo`, `set_todo_done`,
//!     `remove_todo`;
//!   - contacts: `contact`, `create_contact`, `edit_contact`,
//!     `remove_contact`; groups: `group`, `create_group`, `edit_group`;
//!     photos: `contact_photo`, `set_contact_photo`, `remove_contact_photo`.
//! - **Collections:** [`Client::create_collection`],
//!   [`Client::update_collection`], [`Client::subscribe`],
//!   [`Client::delete_collection`].
//! - **Accounts and sync:** [`Client::accounts`], [`Client::providers`],
//!   [`Client::add_password_account`], [`Client::sync`],
//!   [`Client::sync_status`], [`Client::conflicts`], and more.
//! - **Reminders:** [`Client::upcoming_reminders`],
//!   [`Client::snooze_reminder`], [`Client::dismiss_reminder`].
//! - **Files:** items travel on the bus as the verbatim iCalendar and vCard
//!   text they are stored as, with a revision naming that version.
//!   [`Client::calendar_item`] and [`Client::contact_item`] read it;
//!   [`Client::put_calendar_item`], [`Client::remove_calendar_item`],
//!   [`Client::put_contact_item`] and [`Client::remove_contact_item`] write
//!   it, each naming the revision it was made from; and
//!   [`Client::exclude_occurrence`], [`Client::truncate_series`],
//!   [`Client::split_series`] and [`Client::delete_override`] change series.
//!   This is the level to work at with an iCalendar or vCard library of your
//!   own, and what the `model` feature is built on.
//!
//! The calls are those of `syzygy_proto`'s proxies, with the wire's strings
//! parsed into dates, times and options; the proxies themselves are there for
//! anything this crate doesn't cover.
//!
//! The client runs on tokio, which zbus is built for here: make its calls
//! inside a tokio runtime.
//!
//! In the syzygy repository, `docs/client-guide.md` walks through all of this,
//! `crates/syzygy-client/examples` has runnable examples, and
//! `docs/dbus-api.md` describes the bus for clients in other languages.

// Every call fails the same way, which the crate docs say once.
#![allow(clippy::missing_errors_doc)]

use std::pin::Pin;

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, Utc};
use futures_util::{Stream, StreamExt};
pub use syzygy_proto::{
    Account, AccountStatus, AuthKind, Collection, CollectionKind, Conflict, ConflictKind,
    ContactSummary, DateKind, Error, Item, ItemKind, ItemRef, Provider, Reminder, TodoStatus,
};
use syzygy_proto::{
    Accounts1Proxy, Calendar1Proxy, Collections1Proxy, Contacts1Proxy, Reminders1Proxy, Sync1Proxy,
    Tasks1Proxy,
};

#[cfg(feature = "model")]
mod model;
mod views;

#[cfg(feature = "model")]
pub use model::*;
pub use views::Live;

/// A connection to `syzygyd`. Cheap to clone; clones share the connection.
#[derive(Clone)]
pub struct Client {
    collections: Collections1Proxy<'static>,
    calendar: Calendar1Proxy<'static>,
    tasks: Tasks1Proxy<'static>,
    contacts: Contacts1Proxy<'static>,
    accounts: Accounts1Proxy<'static>,
    sync: Sync1Proxy<'static>,
    reminders: Reminders1Proxy<'static>,
}

impl Client {
    /// Connects over the session bus. The bus starts `syzygyd` on the first
    /// call if it isn't running.
    pub async fn connect() -> Result<Self, Error> {
        Self::with_connection(zbus::Connection::session().await?).await
    }

    /// Uses a connection the caller already has, on whatever bus `syzygyd`
    /// is on.
    pub async fn with_connection(connection: zbus::Connection) -> Result<Self, Error> {
        Ok(Self {
            collections: Collections1Proxy::new(&connection).await?,
            calendar: Calendar1Proxy::new(&connection).await?,
            tasks: Tasks1Proxy::new(&connection).await?,
            contacts: Contacts1Proxy::new(&connection).await?,
            accounts: Accounts1Proxy::new(&connection).await?,
            sync: Sync1Proxy::new(&connection).await?,
            reminders: Reminders1Proxy::new(&connection).await?,
        })
    }

    /// Every calendar and address book, calendars first, each kind sorted by
    /// name.
    pub async fn collections(&self) -> Result<Vec<Collection>, Error> {
        self.collections.list().await
    }

    /// Every occurrence overlapping the local dates `from` up to, not
    /// including, `to`, in the calendars named, or in all when none are.
    pub async fn occurrences(
        &self,
        from: NaiveDate,
        to: NaiveDate,
        calendars: &[&str],
    ) -> Result<Vec<Occurrence>, Error> {
        let from = from.format("%Y-%m-%d").to_string();
        let to = to.format("%Y-%m-%d").to_string();
        self.calendar
            .occurrences(&from, &to, calendars)
            .await?
            .into_iter()
            .map(Occurrence::try_from)
            .collect()
    }

    /// The file holding the event or task `uid` in `calendar`.
    pub async fn calendar_item(&self, calendar: &str, uid: &str) -> Result<Item, Error> {
        self.calendar.get(calendar, uid).await
    }

    /// The IANA name of the timezone `syzygyd` reads local dates in.
    pub async fn timezone(&self) -> Result<String, Error> {
        Ok(self.calendar.timezone().await?)
    }

    /// Every task in the calendars named, or in all when none are,
    /// unfinished first, then by due date and priority.
    pub async fn todos(&self, calendars: &[&str]) -> Result<Vec<TodoSummary>, Error> {
        self.tasks
            .list(calendars)
            .await?
            .into_iter()
            .map(TodoSummary::try_from)
            .collect()
    }

    /// Every contact and group in the books named, or in all when none are.
    pub async fn contacts(&self, books: &[&str]) -> Result<Vec<ContactSummary>, Error> {
        self.contacts.list(books).await
    }

    /// The contacts, not groups, matching `needle` by name, nickname, email,
    /// phone number, organisation, category, or social or chat username or
    /// address.
    pub async fn search_contacts(
        &self,
        needle: &str,
        books: &[&str],
    ) -> Result<Vec<ContactSummary>, Error> {
        self.contacts.search(needle, books).await
    }

    /// The birthdays and anniversaries of the contacts in the books named,
    /// or in all when none are, that fall on the dates `from` up to, not
    /// including, `to`; by date, then name.
    pub async fn dates(
        &self,
        from: NaiveDate,
        to: NaiveDate,
        books: &[&str],
    ) -> Result<Vec<ContactDate>, Error> {
        let from = from.format("%Y-%m-%d").to_string();
        let to = to.format("%Y-%m-%d").to_string();
        self.contacts
            .dates(&from, &to, books)
            .await?
            .into_iter()
            .map(ContactDate::try_from)
            .collect()
    }

    /// The file holding the contact `uid` in `book`.
    pub async fn contact_item(&self, book: &str, uid: &str) -> Result<Item, Error> {
        self.contacts.get(book, uid).await
    }

    /// Writes `text`, a whole iCalendar document, as the file holding the
    /// event or task `uid`, and returns its new revision. With `if_revision`
    /// `None` the item is created; otherwise the file must still be at that
    /// revision, or the write is refused with [`Error::Conflict`].
    pub async fn put_calendar_item(
        &self,
        calendar: &str,
        uid: &str,
        text: &str,
        if_revision: Option<&str>,
    ) -> Result<String, Error> {
        let if_revision = if_revision.unwrap_or_default();
        self.calendar.put(calendar, uid, text, if_revision).await
    }

    /// Removes the event or task `uid`, if its file is still at
    /// `if_revision`.
    pub async fn remove_calendar_item(
        &self,
        calendar: &str,
        uid: &str,
        if_revision: &str,
    ) -> Result<(), Error> {
        self.calendar.remove(calendar, uid, if_revision).await
    }

    /// Writes `text`, vCard text, as the file holding the contact `uid`, as
    /// [`Self::put_calendar_item`] does for events.
    pub async fn put_contact_item(
        &self,
        book: &str,
        uid: &str,
        text: &str,
        if_revision: Option<&str>,
    ) -> Result<String, Error> {
        let if_revision = if_revision.unwrap_or_default();
        self.contacts.put(book, uid, text, if_revision).await
    }

    /// Removes the contact `uid`, if its file is still at `if_revision`.
    pub async fn remove_contact_item(
        &self,
        book: &str,
        uid: &str,
        if_revision: &str,
    ) -> Result<(), Error> {
        self.contacts.remove(book, uid, if_revision).await
    }

    /// Deletes one instance of a series, named by the
    /// [`Occurrence::recurrence_id`] it had. Returns the file's new revision.
    pub async fn exclude_occurrence(
        &self,
        calendar: &str,
        uid: &str,
        recurrence_id: DateTime<Utc>,
        if_revision: &str,
    ) -> Result<String, Error> {
        let instance = instance(recurrence_id);
        self.calendar
            .exclude_occurrence(calendar, uid, &instance, if_revision)
            .await
    }

    /// Deletes an instance of a series and all that follow. Returns the
    /// file's new revision, or `None` if that was the first instance and the
    /// whole event is gone.
    pub async fn truncate_series(
        &self,
        calendar: &str,
        uid: &str,
        recurrence_id: DateTime<Utc>,
        if_revision: &str,
    ) -> Result<Option<String>, Error> {
        let instance = instance(recurrence_id);
        let revision = self
            .calendar
            .truncate_series(calendar, uid, &instance, if_revision)
            .await?;
        Ok(optional(revision))
    }

    /// Splits a series at an instance, for editing it and all that follow:
    /// returns the UID of the new series that starts there, or `None` if the
    /// instance was the first and the whole series is the one to edit.
    pub async fn split_series(
        &self,
        calendar: &str,
        uid: &str,
        recurrence_id: DateTime<Utc>,
        if_revision: &str,
    ) -> Result<Option<String>, Error> {
        let instance = instance(recurrence_id);
        let (successor, _) = self
            .calendar
            .split_series(calendar, uid, &instance, if_revision)
            .await?;
        Ok(optional(successor))
    }

    /// Undoes the override of one instance of a series. Returns the file's
    /// new revision.
    pub async fn delete_override(
        &self,
        calendar: &str,
        uid: &str,
        recurrence_id: DateTime<Utc>,
        if_revision: &str,
    ) -> Result<String, Error> {
        let instance = instance(recurrence_id);
        self.calendar
            .delete_override(calendar, uid, &instance, if_revision)
            .await
    }

    /// Creates a local collection and returns its id. `color` is
    /// `#rrggbb`; `None` takes the default.
    pub async fn create_collection(
        &self,
        kind: CollectionKind,
        name: &str,
        color: Option<&str>,
    ) -> Result<String, Error> {
        let color = color.unwrap_or_default();
        self.collections.create(kind, name, color).await
    }

    /// Renames a collection, and recolors it when `color` is given.
    pub async fn update_collection(
        &self,
        kind: CollectionKind,
        id: &str,
        name: &str,
        color: Option<&str>,
    ) -> Result<(), Error> {
        let color = color.unwrap_or_default();
        self.collections.update(kind, id, name, color).await
    }

    /// Every account.
    pub async fn accounts(&self) -> Result<Vec<Account>, Error> {
        self.accounts.list().await
    }

    /// The services an account can be made for.
    pub async fn providers(&self) -> Result<Vec<Provider>, Error> {
        self.accounts.providers().await
    }

    /// Adds an account that signs in with a password, and returns its id:
    /// for a `provider`, whose manifest knows the URL, or for a server at
    /// `url`. Unless another program owns sync, the account is synced first,
    /// and refused if that fails.
    pub async fn add_password_account(
        &self,
        provider: Option<&str>,
        url: Option<&str>,
        display_name: Option<&str>,
        username: &str,
        password: &str,
    ) -> Result<String, Error> {
        self.accounts
            .add_password(
                provider.unwrap_or_default(),
                display_name.unwrap_or_default(),
                url.unwrap_or_default(),
                username,
                password,
            )
            .await
    }

    /// Replaces an account's password.
    pub async fn set_account_password(&self, id: &str, password: &str) -> Result<(), Error> {
        self.accounts.set_password(id, password).await
    }

    /// Turns syncing an account on or off.
    pub async fn set_account_enabled(&self, id: &str, enabled: bool) -> Result<(), Error> {
        self.accounts.set_enabled(id, enabled).await
    }

    /// Removes an account, keeping its collections as local ones or
    /// deleting them.
    pub async fn remove_account(&self, id: &str, keep_copies: bool) -> Result<(), Error> {
        self.accounts.remove(id, keep_copies).await
    }

    /// Syncs one account, or all enabled ones, and answers when the pass is
    /// over.
    pub async fn sync(&self, account: Option<&str>) -> Result<Vec<AccountStatus>, Error> {
        self.sync.sync(account.unwrap_or_default()).await
    }

    /// How each account's last pass went.
    pub async fn sync_status(&self) -> Result<Vec<AccountStatus>, Error> {
        self.sync.status().await
    }

    /// The bus name of whoever runs sync passes.
    pub async fn sync_owner(&self) -> Result<String, Error> {
        Ok(self.sync.owner().await?)
    }

    /// Every conflict waiting for a decision.
    pub async fn conflicts(&self) -> Result<Vec<Conflict>, Error> {
        self.sync.conflicts().await
    }

    /// Settles a conflict for this device's side, or for `merged` instead
    /// of it.
    pub async fn keep_local(
        &self,
        kind: CollectionKind,
        collection: &str,
        href: &str,
        merged: Option<&str>,
    ) -> Result<(), Error> {
        let merged = merged.unwrap_or_default();
        self.sync.keep_local(kind, collection, href, merged).await
    }

    /// Settles a conflict for the server's side.
    pub async fn take_remote(
        &self,
        kind: CollectionKind,
        collection: &str,
        href: &str,
    ) -> Result<(), Error> {
        self.sync.take_remote(kind, collection, href).await
    }

    /// Subscribes to an ICS feed as a read-only calendar and returns its id.
    pub async fn subscribe(
        &self,
        name: &str,
        url: &str,
        color: Option<&str>,
    ) -> Result<String, Error> {
        self.collections
            .subscribe(name, url, color.unwrap_or_default())
            .await
    }

    /// Deletes a local collection, or unsubscribes from a feed.
    pub async fn delete_collection(&self, kind: CollectionKind, id: &str) -> Result<(), Error> {
        self.collections.delete(kind, id).await
    }

    /// The reminders due in the next `hours` hours, soonest first.
    pub async fn upcoming_reminders(&self, hours: u32) -> Result<Vec<Reminder>, Error> {
        self.reminders.upcoming(hours).await
    }

    /// Has a reminder go off again after `by`, to the second.
    pub async fn snooze_reminder(&self, id: &str, by: std::time::Duration) -> Result<(), Error> {
        let seconds = u32::try_from(by.as_secs()).unwrap_or(u32::MAX);
        self.reminders.snooze(id, seconds).await
    }

    /// Has a reminder not go off again.
    pub async fn dismiss_reminder(&self, id: &str) -> Result<(), Error> {
        self.reminders.dismiss(id).await
    }

    /// Whether `syzygyd` fires reminders, rather than Slate.
    pub async fn reminders_active(&self) -> Result<bool, Error> {
        Ok(self.reminders.active().await?)
    }

    /// Every change from now on, from `syzygyd` or anything else that
    /// writes the files, as one stream.
    ///
    /// Changes of one kind arrive in the order they happened; changes of
    /// different kinds need not. An `Items` change can come before the
    /// `Synced` of the pass that caused it.
    pub async fn changes(&self) -> Result<Pin<Box<dyn Stream<Item = Change> + Send>>, Error> {
        let collections = self
            .collections
            .receive_changed()
            .await?
            .map(|_| Change::Collections);
        let items =
            self.collections
                .receive_items_changed()
                .await?
                .filter_map(|signal| async move {
                    let args = signal.args().ok()?;
                    Some(Change::Items {
                        kind: args.kind,
                        collection: args.collection,
                        added: args.added,
                        modified: args.modified,
                        removed: args.removed,
                    })
                });
        // zbus's property stream starts with the value the property has, and
        // may repeat it; only a different zone is a change.
        let mut zone = self.calendar.timezone().await?;
        let timezone = self
            .calendar
            .receive_timezone_changed()
            .await
            .filter_map(|change| async move { change.get().await.ok() })
            .filter_map(move |value| {
                let changed = value != zone;
                if changed {
                    zone.clone_from(&value);
                }
                std::future::ready(changed.then_some(Change::Timezone(value)))
            });
        let accounts = self
            .accounts
            .receive_changed()
            .await?
            .map(|_| Change::Accounts);
        let synced = self
            .sync
            .receive_finished()
            .await?
            .filter_map(|signal| async move { Some(Change::Synced(signal.args().ok()?.statuses)) });
        let mut sync_owner = self.sync.owner().await?;
        let owners = self
            .sync
            .receive_owner_changed()
            .await
            .filter_map(|change| async move { change.get().await.ok() })
            .filter_map(move |owner| {
                let changed = owner != sync_owner;
                if changed {
                    sync_owner.clone_from(&owner);
                }
                std::future::ready(changed.then_some(Change::SyncOwner(owner)))
            });
        let fired = self
            .reminders
            .receive_fired()
            .await?
            .filter_map(|signal| async move {
                Some(Change::ReminderFired(signal.args().ok()?.reminder))
            });
        let activated = self
            .reminders
            .receive_activated()
            .await?
            .filter_map(|signal| async move {
                Some(Change::ReminderActivated(signal.args().ok()?.reminder))
            });
        Ok(Box::pin(futures_util::stream::select_all([
            fired.boxed(),
            activated.boxed(),
            collections.boxed(),
            items.boxed(),
            timezone.boxed(),
            accounts.boxed(),
            synced.boxed(),
            owners.boxed(),
        ])))
    }
}

/// One change `syzygyd` announced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// A collection appeared, went, or changed its name, color or
    /// writability; list them again.
    Collections,
    /// Items in one collection changed. An item that shares a file with a
    /// changed one is reported as modified too.
    Items {
        /// What the collection holds.
        kind: CollectionKind,
        /// Its id.
        collection: String,
        /// New items.
        added: Vec<ItemRef>,
        /// Changed items.
        modified: Vec<ItemRef>,
        /// Items that are gone.
        removed: Vec<ItemRef>,
    },
    /// Local dates are now read in this timezone; occurrences are worth
    /// fetching again.
    Timezone(String),
    /// An account was added, removed or changed.
    Accounts,
    /// A sync pass ended, with how it went for each account in it.
    Synced(Vec<AccountStatus>),
    /// Sync is now run by this bus name: `syzygyd`'s own, or another sync
    /// owner it defers to.
    SyncOwner(String),
    /// A reminder went off.
    ReminderFired(Reminder),
    /// Someone clicked a reminder's notification; show them the event or
    /// task.
    ReminderActivated(Reminder),
}

/// A point or a day in time, as events and tasks give them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    /// A whole day.
    Date(NaiveDate),
    /// A moment, with the offset it has where it was set.
    Zoned(DateTime<FixedOffset>),
    /// A wall-clock time that means the same wherever the viewer is.
    Floating(NaiveDateTime),
}

impl When {
    /// The wall-clock time this is in the zone syzygyd reads dates in, the
    /// zone a zoned time's offset is from: midnight for a whole day.
    #[must_use]
    pub fn local(self) -> NaiveDateTime {
        match self {
            Self::Date(date) => date.and_time(chrono::NaiveTime::MIN),
            Self::Zoned(moment) => moment.naive_local(),
            Self::Floating(time) => time,
        }
    }

    /// The date this falls on in the zone syzygyd reads dates in.
    #[must_use]
    pub fn date(self) -> NaiveDate {
        self.local().date()
    }

    fn parse(text: &str) -> Result<Self, Error> {
        if let Ok(date) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
            return Ok(Self::Date(date));
        }
        if let Ok(moment) = DateTime::parse_from_rfc3339(text) {
            return Ok(Self::Zoned(moment));
        }
        NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S")
            .map(Self::Floating)
            .map_err(|_| invalid(text))
    }

    fn parse_optional(text: &str) -> Result<Option<Self>, Error> {
        (!text.is_empty()).then(|| Self::parse(text)).transpose()
    }
}

/// One occurrence of an event: a one-off event, or one instance of a series
/// with any override applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Occurrence {
    /// The calendar it lives in.
    pub calendar: String,
    /// The event's UID.
    pub uid: String,
    /// For an instance of a series, the original start that names it.
    pub recurrence_id: Option<DateTime<Utc>>,
    /// A date for an all-day occurrence, otherwise a zoned time.
    pub start: When,
    /// Exclusive, like `start`.
    pub end: When,
    /// The title.
    pub summary: String,
    /// Where.
    pub location: Option<String>,
    /// The revision of the file holding the event, for writes that follow.
    pub revision: String,
}

impl TryFrom<syzygy_proto::Occurrence> for Occurrence {
    type Error = Error;

    fn try_from(wire: syzygy_proto::Occurrence) -> Result<Self, Error> {
        Ok(Self {
            recurrence_id: utc_optional(&wire.recurrence_id)?,
            start: When::parse(&wire.start)?,
            end: When::parse(&wire.end)?,
            location: optional(wire.location),
            revision: wire.revision,
            calendar: wire.calendar,
            uid: wire.uid,
            summary: wire.summary,
        })
    }
}

/// A task, as a list shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TodoSummary {
    /// The calendar it lives in.
    pub calendar: String,
    /// Its UID.
    pub uid: String,
    /// The title.
    pub summary: String,
    /// Where it stands.
    pub status: TodoStatus,
    /// When work may begin.
    pub start: Option<When>,
    /// When it is due.
    pub due: Option<When>,
    /// When it was completed.
    pub completed: Option<DateTime<Utc>>,
    /// 1 is highest and 9 lowest; `None` when none was set.
    pub priority: Option<u8>,
    /// 0 to 100.
    pub percent_complete: u8,
    /// The UID of the task this one is a subtask of.
    pub parent: Option<String>,
    /// Categories, sorted, each once.
    pub categories: Vec<String>,
    /// The revision of the file holding the task, for writes that follow.
    pub revision: String,
}

impl TryFrom<syzygy_proto::TodoSummary> for TodoSummary {
    type Error = Error;

    fn try_from(wire: syzygy_proto::TodoSummary) -> Result<Self, Error> {
        Ok(Self {
            start: When::parse_optional(&wire.start)?,
            due: When::parse_optional(&wire.due)?,
            completed: utc_optional(&wire.completed)?,
            priority: (wire.priority != 0).then_some(wire.priority),
            parent: optional(wire.parent),
            calendar: wire.calendar,
            uid: wire.uid,
            summary: wire.summary,
            status: wire.status,
            percent_complete: wire.percent_complete,
            categories: wire.categories,
            revision: wire.revision,
        })
    }
}

/// A contact's birthday or anniversary, on the day it falls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContactDate {
    /// The address book the contact lives in.
    pub book: String,
    /// The contact's UID.
    pub uid: String,
    /// The name to show.
    pub display_name: String,
    /// Which date it is.
    pub kind: DateKind,
    /// The day it falls on. One on 29 February falls on 28 February in a
    /// common year.
    pub date: NaiveDate,
    /// How many years it marks, the age turned or the years since the
    /// wedding, when the card gives the year.
    pub years: Option<u32>,
}

impl TryFrom<syzygy_proto::ContactDate> for ContactDate {
    type Error = Error;

    fn try_from(wire: syzygy_proto::ContactDate) -> Result<Self, Error> {
        Ok(Self {
            date: NaiveDate::parse_from_str(&wire.date, "%Y-%m-%d")
                .map_err(|_| invalid(&wire.date))?,
            years: u32::try_from(wire.years).ok(),
            book: wire.book,
            uid: wire.uid,
            display_name: wire.display_name,
            kind: wire.kind,
        })
    }
}

fn optional(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

fn utc_optional(text: &str) -> Result<Option<DateTime<Utc>>, Error> {
    if text.is_empty() {
        return Ok(None);
    }
    DateTime::parse_from_rfc3339(text)
        .map(|moment| Some(moment.with_timezone(&Utc)))
        .map_err(|_| invalid(text))
}

/// A recurrence id as the bus writes it.
fn instance(recurrence_id: DateTime<Utc>) -> String {
    recurrence_id.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn invalid(text: &str) -> Error {
    Error::InvalidData(format!(
        "syzygyd sent “{text}” where a date or time belongs"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn when_tells_dates_zoned_and_floating_times_apart() {
        assert_eq!(
            When::parse("2026-10-01").unwrap(),
            When::Date(NaiveDate::from_ymd_opt(2026, 10, 1).unwrap())
        );
        let When::Zoned(moment) = When::parse("2026-10-01T09:00:00+02:00").unwrap() else {
            panic!("not zoned");
        };
        assert_eq!(moment.offset().local_minus_utc(), 7200);
        assert!(matches!(
            When::parse("2026-10-01T09:00:00").unwrap(),
            When::Floating(_)
        ));
        assert!(When::parse("soon").is_err());
        assert_eq!(When::parse_optional("").unwrap(), None);
    }
}
