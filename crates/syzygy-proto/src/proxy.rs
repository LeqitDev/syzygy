// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! zbus proxies for the four interfaces. Method calls answer with
//! [`Error`](crate::Error), whose variants are the error names `syzygyd`
//! sends.
//!
//! # Writes
//!
//! Every write names the revision of the file it was made against, as `Get`
//! or a listing handed it out, and is refused with `Conflict` if the file has
//! moved on since. `Put` with an empty revision creates an item, and is
//! refused with `Conflict` if the UID is already there.
//!
//! A write to a collection bound to an account is queued for upload in the
//! same step, under the lock cosmic-pim's sync takes, so a sync running at the
//! same moment can neither lose it nor push a half-made change. Each write is
//! announced by `ItemsChanged` like any other change, once.

// The macro generates the proxy structs and signal types; their docs are the
// traits'.
#![allow(missing_docs)]

use crate::{
    AccountStatus, Collection, CollectionKind, Conflict, ContactDate, ContactSummary, Error, Item,
    ItemRef, Occurrence, Reminder, TodoSummary,
};

/// Collections, and the changes to them and to what is in them.
#[zbus::proxy(
    interface = "io.github.leqitdev.Syzygy.Collections1",
    default_service = "io.github.leqitdev.Syzygy",
    default_path = "/io/github/leqitdev/Syzygy"
)]
pub trait Collections1 {
    /// Every calendar and address book, calendars first, each kind sorted
    /// by name.
    fn list(&self) -> Result<Vec<Collection>, Error>;

    /// Creates a local collection named `name`, colored `color` (`#rrggbb`,
    /// or empty for the default), and returns its id, derived from the name.
    fn create(&self, kind: CollectionKind, name: &str, color: &str) -> Result<String, Error>;

    /// Subscribes to the ICS feed at `url` (`https`, `http` or `webcal`) as a
    /// read-only calendar, fetches it once, and returns its id. It is
    /// refreshed with every sync pass once it is due.
    fn subscribe(&self, name: &str, url: &str, color: &str) -> Result<String, Error>;

    /// Deletes a local collection, or unsubscribes from a feed, with
    /// everything in it. A collection that syncs with an account is refused:
    /// remove the account, or the collection on the server.
    fn delete(&self, kind: CollectionKind, id: &str) -> Result<(), Error>;

    /// Renames and recolors a collection. An empty `color` keeps the one it
    /// has.
    fn update(&self, kind: CollectionKind, id: &str, name: &str, color: &str) -> Result<(), Error>;

    /// A collection appeared, disappeared, or changed its name, color or
    /// writability; `List` again.
    #[zbus(signal)]
    fn changed(&self) -> zbus::Result<()>;

    /// Items in one collection changed, whoever changed them: `syzygyd`, a
    /// sync, another app, or an editor.
    ///
    /// Revisions are per file, so an item that shares its file with a
    /// changed one is reported as modified too.
    #[zbus(signal)]
    fn items_changed(
        &self,
        kind: CollectionKind,
        collection: String,
        added: Vec<ItemRef>,
        modified: Vec<ItemRef>,
        removed: Vec<ItemRef>,
    ) -> zbus::Result<()>;
}

/// Events.
#[zbus::proxy(
    interface = "io.github.leqitdev.Syzygy.Calendar1",
    default_service = "io.github.leqitdev.Syzygy",
    default_path = "/io/github/leqitdev/Syzygy"
)]
pub trait Calendar1 {
    /// Every occurrence that overlaps the local dates from `from` up to, not
    /// including, `to` (`YYYY-MM-DD`), in the calendars named, or in all of
    /// them when none are. Series are expanded and overrides applied. Sorted
    /// all-day first, then by start.
    fn occurrences(
        &self,
        from: &str,
        to: &str,
        calendars: &[&str],
    ) -> Result<Vec<Occurrence>, Error>;

    /// The file holding the event or task `uid` in `calendar`.
    fn get(&self, calendar: &str, uid: &str) -> Result<Item, Error>;

    /// Replaces the file holding the event or task `uid` with `text`, an
    /// iCalendar document, and returns its new revision; with an empty
    /// `if_revision`, creates it. `text` must hold `uid`, and no other UID
    /// but those already sharing its file.
    fn put(
        &self,
        calendar: &str,
        uid: &str,
        text: &str,
        if_revision: &str,
    ) -> Result<String, Error>;

    /// Removes the event or task `uid`, and its file with it unless other
    /// items share the file.
    fn remove(&self, calendar: &str, uid: &str, if_revision: &str) -> Result<(), Error>;

    /// Deletes one instance of the series `uid`, named by its
    /// `recurrence_id` as `Occurrences` gave it, along with any override of
    /// it. Returns the file's new revision.
    fn exclude_occurrence(
        &self,
        calendar: &str,
        uid: &str,
        recurrence_id: &str,
        if_revision: &str,
    ) -> Result<String, Error>;

    /// Ends the series `uid` before the instance `recurrence_id`: "delete
    /// this and all following". Returns the file's new revision, or an empty
    /// string if the cut was at the first instance and the whole event went.
    fn truncate_series(
        &self,
        calendar: &str,
        uid: &str,
        recurrence_id: &str,
        if_revision: &str,
    ) -> Result<String, Error>;

    /// Splits the series `uid` at the instance `recurrence_id`, for editing
    /// "this and all following": the series ends before it, and a new series
    /// with a new UID carries on from it, overrides and all. Returns the new
    /// series' UID and the old file's new revision; the UID is empty if the
    /// cut was at the first instance, when the whole series is the one to
    /// edit.
    fn split_series(
        &self,
        calendar: &str,
        uid: &str,
        recurrence_id: &str,
        if_revision: &str,
    ) -> Result<(String, String), Error>;

    /// Removes the override of the instance `recurrence_id`, so the series'
    /// own instance shows again. Returns the file's new revision.
    fn delete_override(
        &self,
        calendar: &str,
        uid: &str,
        recurrence_id: &str,
        if_revision: &str,
    ) -> Result<String, Error>;

    /// The IANA name of the timezone local dates and times are read in, such
    /// as `Europe/Berlin`. When it changes, occurrences are worth fetching
    /// again.
    #[zbus(property)]
    fn timezone(&self) -> zbus::Result<String>;
}

/// Tasks.
#[zbus::proxy(
    interface = "io.github.leqitdev.Syzygy.Tasks1",
    default_service = "io.github.leqitdev.Syzygy",
    default_path = "/io/github/leqitdev/Syzygy"
)]
pub trait Tasks1 {
    /// Every task in the calendars named, or in all of them when none are,
    /// unfinished first, then by due date and priority.
    fn list(&self, calendars: &[&str]) -> Result<Vec<TodoSummary>, Error>;

    /// The file holding the task `uid` in `calendar`; the same as
    /// `Calendar1.Get`.
    fn get(&self, calendar: &str, uid: &str) -> Result<Item, Error>;

    /// The same as `Calendar1.Put`.
    fn put(
        &self,
        calendar: &str,
        uid: &str,
        text: &str,
        if_revision: &str,
    ) -> Result<String, Error>;

    /// The same as `Calendar1.Remove`.
    fn remove(&self, calendar: &str, uid: &str, if_revision: &str) -> Result<(), Error>;
}

/// Contacts.
#[zbus::proxy(
    interface = "io.github.leqitdev.Syzygy.Contacts1",
    default_service = "io.github.leqitdev.Syzygy",
    default_path = "/io/github/leqitdev/Syzygy"
)]
pub trait Contacts1 {
    /// Every contact in the address books named, or in all of them when none
    /// are, groups included, sorted by name.
    fn list(&self, books: &[&str]) -> Result<Vec<ContactSummary>, Error>;

    /// The contacts, not groups, whose name, nickname, email, phone number,
    /// organisation, category, or social or chat username or address
    /// contains `needle`, ignoring case and a leading `@`; phone numbers also
    /// match on their digits alone.
    fn search(&self, needle: &str, books: &[&str]) -> Result<Vec<ContactSummary>, Error>;

    /// The birthdays and anniversaries of the contacts in the address books
    /// named, or in all of them when none are, that fall on the dates from
    /// `from` up to, not including, `to` (`YYYY-MM-DD`). Sorted by date, then
    /// name.
    fn dates(&self, from: &str, to: &str, books: &[&str]) -> Result<Vec<ContactDate>, Error>;

    /// The file holding the contact `uid` in `book`.
    fn get(&self, book: &str, uid: &str) -> Result<Item, Error>;

    /// Replaces the file holding the contact `uid` with `text`, vCard text,
    /// and returns its new revision; with an empty `if_revision`, creates it.
    /// `text` must hold `uid`, and no other UID but those already sharing its
    /// file.
    fn put(&self, book: &str, uid: &str, text: &str, if_revision: &str) -> Result<String, Error>;

    /// Removes the contact `uid`, and its file with it unless other cards
    /// share the file.
    fn remove(&self, book: &str, uid: &str, if_revision: &str) -> Result<(), Error>;
}

pub use accounts::Accounts1Proxy;

/// In a module of its own: its `Changed` signal would otherwise clash with
/// `Collections1`'s in the types the proxy macro generates.
mod accounts {
    #![allow(missing_docs)]

    use crate::{Account, Error, Provider};

    /// Accounts: where calendars and address books sync from.
    #[zbus::proxy(
        interface = "io.github.leqitdev.Syzygy.Accounts1",
        default_service = "io.github.leqitdev.Syzygy",
        default_path = "/io/github/leqitdev/Syzygy"
    )]
    pub trait Accounts1 {
        /// Every account, enabled or not.
        fn list(&self) -> Result<Vec<Account>, Error>;

        /// The services an account can be made for.
        fn providers(&self) -> Result<Vec<Provider>, Error>;

        /// Adds an account that signs in with a password, and returns its id.
        /// With a `provider`, its manifest supplies the URL; without one, `url`
        /// is where discovery starts. An empty `display_name` takes the
        /// provider's name, or the user name.
        ///
        /// Unless another program owns sync, the account is synced before this
        /// answers, and one that cannot be reached or signed in to is not
        /// kept. The password is stored in the keyring, or cosmic-pim's
        /// encrypted fallback, and never leaves the daemon again.
        fn add_password(
            &self,
            provider: &str,
            display_name: &str,
            url: &str,
            username: &str,
            password: &str,
        ) -> Result<String, Error>;

        /// Replaces an account's password.
        fn set_password(&self, id: &str, password: &str) -> Result<(), Error>;

        /// Turns syncing an account on or off.
        fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), Error>;

        /// Removes an account and forgets its secret. Its collections stay as
        /// local ones when `keep_copies` is true, and are deleted otherwise;
        /// nothing on the server is touched either way.
        fn remove(&self, id: &str, keep_copies: bool) -> Result<(), Error>;

        /// An account was added, removed or changed.
        #[zbus(signal)]
        fn changed(&self) -> zbus::Result<()>;
    }
}

/// Sync.
#[zbus::proxy(
    interface = "io.github.leqitdev.Syzygy.Sync1",
    default_service = "io.github.leqitdev.Syzygy",
    default_path = "/io/github/leqitdev/Syzygy"
)]
pub trait Sync1 {
    /// Syncs one account, or every enabled one when `account` is empty, and
    /// answers when the pass is over. A pass already running is waited for
    /// rather than doubled.
    fn sync(&self, account: &str) -> Result<Vec<AccountStatus>, Error>;

    /// How each account's last pass went.
    fn status(&self) -> Result<Vec<AccountStatus>, Error>;

    /// Every conflict waiting for a decision.
    fn conflicts(&self) -> Result<Vec<Conflict>, Error>;

    /// Settles a conflict for this device's side. `merged`, if not empty, is
    /// the text to keep instead of the local one.
    fn keep_local(
        &self,
        kind: CollectionKind,
        collection: &str,
        href: &str,
        merged: &str,
    ) -> Result<(), Error>;

    /// Settles a conflict for the server's side.
    fn take_remote(&self, kind: CollectionKind, collection: &str, href: &str) -> Result<(), Error>;

    /// A pass ended.
    #[zbus(signal)]
    fn finished(&self, statuses: Vec<AccountStatus>) -> zbus::Result<()>;

    /// The bus name of whoever syncs: `syzygyd`'s own, or that of another
    /// sync owner running on the session (Slate's daemon), which `syzygyd`
    /// then defers to and forwards `Sync` to.
    #[zbus(property)]
    fn owner(&self) -> zbus::Result<String>;

    /// Whether a pass is running.
    #[zbus(property)]
    fn syncing(&self) -> zbus::Result<bool>;
}

/// Reminders: the alarms of events and tasks, fired as desktop
/// notifications.
#[zbus::proxy(
    interface = "io.github.leqitdev.Syzygy.Reminders1",
    default_service = "io.github.leqitdev.Syzygy",
    default_path = "/io/github/leqitdev/Syzygy"
)]
pub trait Reminders1 {
    /// The reminders due in the next `hours` hours (at most a week), soonest
    /// first, snoozed ones at the time they will go off again. Dismissed and
    /// fired ones are left out.
    fn upcoming(&self, hours: u32) -> Result<Vec<Reminder>, Error>;

    /// Has a reminder, fired or still coming, go off `seconds` from now
    /// instead.
    fn snooze(&self, id: &str, seconds: u32) -> Result<(), Error>;

    /// Has a reminder, fired or still coming, not go off again.
    fn dismiss(&self, id: &str) -> Result<(), Error>;

    /// A reminder went off. Several that went off while the machine slept or
    /// the daemon was not running are shown as one notification, and each
    /// is still announced here.
    #[zbus(signal)]
    fn fired(&self, reminder: Reminder) -> zbus::Result<()>;

    /// Someone clicked a reminder's notification: an app showing calendars
    /// may open the event or task.
    #[zbus(signal)]
    fn activated(&self, reminder: Reminder) -> zbus::Result<()>;

    /// Whether `syzygyd` fires reminders. It does not while Slate runs,
    /// which fires its own, so none goes off twice.
    #[zbus(property)]
    fn active(&self) -> zbus::Result<bool>;
}
