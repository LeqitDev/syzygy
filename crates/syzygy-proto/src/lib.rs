// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! The D-Bus contract between `syzygyd` and its clients: the bus name, object
//! path and interface names, the structs that cross the bus, the errors it
//! answers with, and zbus proxies for every interface.
//!
//! Nothing here is specific to Rust clients; it is the same contract a client
//! in any language speaks. `syzygy-client` builds its typed API on top.
//!
//! # The contract in brief
//!
//! Everything lives on one object, [`OBJECT_PATH`], under [`BUS_NAME`]:
//!
//! - `Collections1` lists calendars and address books and announces changes
//!   to them and to the items inside them.
//! - `Calendar1` answers date-range queries with expanded occurrences, and
//!   hands out events and tasks as their stored iCalendar text.
//! - `Tasks1` lists tasks.
//! - `Contacts1` lists and searches contacts, lists their birthdays and
//!   anniversaries, and hands them out as their stored vCard text.
//! - `Accounts1` adds and removes the accounts collections sync with.
//! - `Sync1` runs and reports sync passes, and settles conflicts.
//! - `Reminders1` fires the alarms of events and tasks as notifications.
//!
//! Collections are named by their kind and their directory name: a calendar
//! and an address book may both be called `personal`. Items are named by the
//! collection they live in and their UID.
//!
//! Items travel as the verbatim bytes of the file that holds them, with a
//! revision, a hash of those bytes. A file usually holds one item, but it may
//! hold several (an event with its overrides always shares one), so a client
//! picks its item out by UID.
//!
//! Optional values are empty strings, and dates and times are ISO 8601: a
//! date alone (`2026-10-01`) for all-day values, a date and time with an
//! offset (`2026-10-01T09:00:00+02:00`) for zoned ones, and a date and time
//! without one for floating times, which mean the same wall-clock time
//! wherever the viewer is.
//!
//! The interfaces are versioned by their suffix. Until syzygy's first
//! release they may still change under the same name.

mod error;
mod proxy;
mod types;

pub use error::Error;
pub use proxy::{
    Accounts1Proxy, Calendar1Proxy, Collections1Proxy, Contacts1Proxy, ItemsChanged,
    ItemsChangedArgs, ItemsChangedStream, Reminders1Proxy, Sync1Proxy, Tasks1Proxy,
};
pub use types::{
    Account, AccountStatus, AuthKind, Collection, CollectionKind, Conflict, ConflictKind,
    ContactDate, ContactSummary, DateKind, Item, ItemKind, ItemRef, Occurrence, Provider, Reminder,
    TodoStatus, TodoSummary,
};

/// The well-known name `syzygyd` owns on the session bus.
pub const BUS_NAME: &str = "io.github.leqitdev.Syzygy";

/// The one object every interface lives on.
pub const OBJECT_PATH: &str = "/io/github/leqitdev/Syzygy";

/// Collections and the changes to them.
pub const COLLECTIONS_INTERFACE: &str = "io.github.leqitdev.Syzygy.Collections1";

/// Events and date ranges.
pub const CALENDAR_INTERFACE: &str = "io.github.leqitdev.Syzygy.Calendar1";

/// Tasks.
pub const TASKS_INTERFACE: &str = "io.github.leqitdev.Syzygy.Tasks1";

/// Contacts.
pub const CONTACTS_INTERFACE: &str = "io.github.leqitdev.Syzygy.Contacts1";

/// Accounts.
pub const ACCOUNTS_INTERFACE: &str = "io.github.leqitdev.Syzygy.Accounts1";

/// Sync.
pub const SYNC_INTERFACE: &str = "io.github.leqitdev.Syzygy.Sync1";

/// Reminders.
pub const REMINDERS_INTERFACE: &str = "io.github.leqitdev.Syzygy.Reminders1";

/// The prefix of every error name `syzygyd` answers with.
pub const ERROR_PREFIX: &str = "io.github.leqitdev.Syzygy.Error";

#[cfg(test)]
mod tests {
    use zbus::names::{BusName, InterfaceName};
    use zbus::proxy::Defaults;
    use zbus::zvariant::ObjectPath;

    use super::*;

    /// The proxy attributes need literals; they must agree with the constants.
    #[test]
    fn proxies_use_the_published_names() {
        let proxies = [
            (Collections1Proxy::INTERFACE, COLLECTIONS_INTERFACE),
            (Calendar1Proxy::INTERFACE, CALENDAR_INTERFACE),
            (Tasks1Proxy::INTERFACE, TASKS_INTERFACE),
            (Contacts1Proxy::INTERFACE, CONTACTS_INTERFACE),
            (Accounts1Proxy::INTERFACE, ACCOUNTS_INTERFACE),
            (Sync1Proxy::INTERFACE, SYNC_INTERFACE),
            (Reminders1Proxy::INTERFACE, REMINDERS_INTERFACE),
        ];
        for (interface, expected) in proxies {
            assert_eq!(
                interface.as_ref().map(InterfaceName::as_str),
                Some(expected)
            );
        }
        for destination in [
            Collections1Proxy::DESTINATION,
            Calendar1Proxy::DESTINATION,
            Tasks1Proxy::DESTINATION,
            Contacts1Proxy::DESTINATION,
        ] {
            assert_eq!(destination.as_ref().map(BusName::as_str), Some(BUS_NAME));
        }
        for path in [
            Collections1Proxy::PATH,
            Calendar1Proxy::PATH,
            Tasks1Proxy::PATH,
            Contacts1Proxy::PATH,
        ] {
            assert_eq!(path.as_ref().map(ObjectPath::as_str), Some(OBJECT_PATH));
        }
    }
}
