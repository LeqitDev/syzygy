// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! The structs that cross the bus. On the wire each is a plain D-Bus struct
//! of its fields in order, and each enum is a string.

use serde::{Deserialize, Serialize};
use zvariant::Type;

/// What a collection holds.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Type,
)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum CollectionKind {
    /// Events, tasks, or both, as cosmic-pim keeps them under
    /// `$XDG_DATA_HOME/calendars`. `"calendar"` on the wire.
    Calendar,
    /// Contacts, under `$XDG_DATA_HOME/contacts`. `"address-book"` on the wire.
    AddressBook,
}

/// What an item is.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Type,
)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum ItemKind {
    /// A VEVENT, with any overrides of its instances. `"event"` on the wire.
    Event,
    /// A VTODO. `"todo"` on the wire.
    Todo,
    /// A vCard. `"contact"` on the wire.
    Contact,
}

/// A calendar or an address book.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Collection {
    /// Calendar or address book.
    pub kind: CollectionKind,
    /// The collection's directory name; unique within its kind.
    pub id: String,
    /// The name to show.
    pub name: String,
    /// `#rrggbb`.
    pub color: String,
    /// Whether writes to it will be refused: a feed subscription, or a
    /// directory the user cannot write to.
    pub read_only: bool,
    /// The id of the account it syncs with, or empty for a local collection.
    pub account: String,
    /// Whether it is an ICS feed subscription.
    pub feed: bool,
}

/// One item in a change notification.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Type)]
pub struct ItemRef {
    /// What the item is.
    pub kind: ItemKind,
    /// Its UID.
    pub uid: String,
}

/// One occurrence of an event within a queried range: a one-off event, or
/// one instance of a series with any override already applied.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Occurrence {
    /// The calendar it lives in.
    pub calendar: String,
    /// The event's UID.
    pub uid: String,
    /// For an instance of a series, which instance: its original start in
    /// UTC (`2026-10-05T07:00:00Z`). Empty for a one-off event.
    pub recurrence_id: String,
    /// Whether `start` and `end` are dates rather than times.
    pub all_day: bool,
    /// A date for an all-day occurrence, otherwise a local date and time with
    /// its offset.
    pub start: String,
    /// Exclusive, in the same form as `start`: an all-day event on 1 October
    /// ends on 2 October.
    pub end: String,
    /// The title.
    pub summary: String,
    /// The location, or empty.
    pub location: String,
    /// The revision of the file holding the event, for writes that follow.
    pub revision: String,
}

/// A task's status, as RFC 5545 names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum TodoStatus {
    /// `"needs-action"`: not started. Also what a task without a status is.
    NeedsAction,
    /// `"in-process"`: started.
    InProcess,
    /// `"completed"`.
    Completed,
    /// `"cancelled"`.
    Cancelled,
}

/// A task, as a list shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct TodoSummary {
    /// The calendar it lives in.
    pub calendar: String,
    /// Its UID.
    pub uid: String,
    /// The title.
    pub summary: String,
    /// Where it stands.
    pub status: TodoStatus,
    /// When work may begin, or empty. A date, a zoned time or a floating time.
    pub start: String,
    /// When it is due, or empty. A date, a zoned time or a floating time.
    pub due: String,
    /// When it was completed, in UTC, or empty.
    pub completed: String,
    /// 1 is highest and 9 lowest; 0 means none was set.
    pub priority: u8,
    /// 0 to 100.
    pub percent_complete: u8,
    /// The UID of the task this one is a subtask of, or empty.
    pub parent: String,
    /// Categories, sorted, each once.
    pub categories: Vec<String>,
    /// The revision of the file holding the task, for writes that follow.
    pub revision: String,
}

/// A contact, as a list shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ContactSummary {
    /// The address book it lives in.
    pub book: String,
    /// Its UID.
    pub uid: String,
    /// The name to show: the formatted name, or the best stand-in the card
    /// has.
    pub display_name: String,
    /// The organisation, or empty.
    pub organisation: String,
    /// Email addresses, in the card's order.
    pub emails: Vec<String>,
    /// Phone numbers as written, in the card's order.
    pub phones: Vec<String>,
    /// Whether the card is a group rather than a person.
    pub is_group: bool,
    /// The revision of the file holding the card, for writes that follow.
    pub revision: String,
}

/// What a date in an address book marks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum DateKind {
    /// `"birthday"`: vCard `BDAY`.
    Birthday,
    /// `"anniversary"`: vCard `ANNIVERSARY`, or the spellings other apps use.
    Anniversary,
}

/// A contact's birthday or anniversary, on the day it falls in a range.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ContactDate {
    /// The address book the contact lives in.
    pub book: String,
    /// The contact's UID.
    pub uid: String,
    /// The name to show, as [`ContactSummary`] gives it.
    pub display_name: String,
    /// Which date it is.
    pub kind: DateKind,
    /// The day it falls on, `2026-10-01`. One on 29 February falls on
    /// 28 February in a common year.
    pub date: String,
    /// How many years it marks: the age turned, or the years since the
    /// wedding. -1 when the card gives no year.
    pub years: i32,
}

/// An item's stored form.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Item {
    /// The whole file that holds the item, byte for byte: an iCalendar
    /// document for events and tasks, vCard text for contacts.
    pub text: String,
    /// A hash of `text`, to name this version of it in later writes.
    pub revision: String,
}

/// How an account signs in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum AuthKind {
    /// `"password"`: a password, usually an app password.
    Password,
    /// `"oauth"`: an OAuth 2.0 grant.
    Oauth,
}

/// A calendar and contacts account. Its password or grant stays in the
/// daemon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Account {
    /// A stable id.
    pub id: String,
    /// The name to show.
    pub display_name: String,
    /// The provider it was made from (`fastmail`, `google`, …), or empty.
    pub provider: String,
    /// Where discovery starts: a server root, a principal URL or a calendar
    /// home.
    pub url: String,
    /// The user name it signs in with.
    pub username: String,
    /// How it signs in.
    pub auth: AuthKind,
    /// Whether it is synced.
    pub enabled: bool,
    /// The bus name of the service it comes from, where it is changed and
    /// removed (COSMIC Accounts, `dev.edfloreshz.Accounts`), or empty for an
    /// account made here.
    pub managed_by: String,
}

/// A service an account can be made for, from cosmic-pim's provider
/// manifests.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Provider {
    /// Its id, for `AddPassword`.
    pub id: String,
    /// The name to show.
    pub name: String,
    /// How its accounts sign in.
    pub auth: AuthKind,
    /// Whether an account can be made for it here: an OAuth provider needs a
    /// client id configured first.
    pub usable: bool,
    /// What the sign-in dialog should say, such as "create an app password
    /// first", or empty.
    pub hint: String,
}

/// How an account's last sync went. Counts are only known for passes
/// `syzygyd` ran itself; see `synced_by`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AccountStatus {
    /// The account.
    pub account: String,
    /// When its last pass ended, in UTC, or empty if none has run.
    pub last_sync: String,
    /// The bus name of whoever ran that pass: `syzygyd`'s own, or that of
    /// another sync owner it deferred to.
    pub synced_by: String,
    /// Resources brought down from the server.
    pub fetched: u32,
    /// Resources removed because the server removed them.
    pub deleted: u32,
    /// Local changes the server accepted.
    pub pushed: u32,
    /// Collections whose pass failed.
    pub failed: u32,
    /// Resources both sides changed, waiting for a decision; see
    /// `Conflicts`.
    pub conflicts: u32,
    /// Local changes held back: a password to re-enter, no write access, a
    /// stale edit.
    pub held: u32,
    /// Why the account failed before any collection was reached, or empty.
    pub error: String,
    /// Why its address books were not reached, or empty.
    pub contacts_error: String,
}

/// Which two changes collided.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zvariant(signature = "s")]
#[serde(rename_all = "kebab-case")]
pub enum ConflictKind {
    /// `"both-edited"`: both sides changed it. Taking the remote side writes
    /// the server's text; keeping the local side pushes this device's.
    BothEdited,
    /// `"deleted-on-server"`: the server deleted what was changed here.
    /// Taking the remote side deletes it here; keeping the local side
    /// creates it on the server again.
    DeletedOnServer,
    /// `"deleted-here"`: it was deleted here and changed on the server.
    /// Taking the remote side restores it; keeping the local side deletes it
    /// on the server.
    DeletedHere,
}

/// A resource both sides changed, held until someone decides.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Conflict {
    /// What the collection holds.
    pub kind: CollectionKind,
    /// The collection.
    pub collection: String,
    /// The resource on the server, which names the conflict.
    pub href: String,
    /// Which changes collided.
    pub conflict: ConflictKind,
    /// The local text, or empty if the local change was a deletion.
    pub local: String,
    /// The server's text, or empty if the server's change was a deletion.
    pub remote: String,
}

/// One alarm of one event occurrence or task, due or coming.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Reminder {
    /// Names this alarm of this occurrence at this time; stable while none of
    /// them changes, and for `Snooze` and `Dismiss`.
    pub id: String,
    /// An event or a task.
    pub kind: ItemKind,
    /// The calendar it lives in.
    pub calendar: String,
    /// Its UID.
    pub uid: String,
    /// For an instance of a series, the instance, in UTC; otherwise empty.
    pub recurrence_id: String,
    /// The title.
    pub summary: String,
    /// The location, or empty.
    pub location: String,
    /// When the event starts, or the task is due: a date, a zoned time or a
    /// floating time, as `Occurrence` and `TodoSummary` give them.
    pub starts: String,
    /// When the alarm goes off, in UTC; for a snoozed one, when it will go
    /// off again.
    pub fires_at: String,
}
