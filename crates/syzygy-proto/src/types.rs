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

/// An item's stored form.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Item {
    /// The whole file that holds the item, byte for byte: an iCalendar
    /// document for events and tasks, vCard text for contacts.
    pub text: String,
    /// A hash of `text`, to name this version of it in later writes.
    pub revision: String,
}
