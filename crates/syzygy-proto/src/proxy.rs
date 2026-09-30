// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! zbus proxies for the four interfaces. Method calls answer with
//! [`Error`](crate::Error), whose variants are the error names `syzygyd`
//! sends.

// The macro generates the proxy structs and signal types; their docs are the
// traits'.
#![allow(missing_docs)]

use crate::{
    Collection, CollectionKind, ContactSummary, Error, Item, ItemRef, Occurrence, TodoSummary,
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
    /// organisation or category contains `needle`, ignoring case; phone
    /// numbers also match on their digits alone.
    fn search(&self, needle: &str, books: &[&str]) -> Result<Vec<ContactSummary>, Error>;

    /// The file holding the contact `uid` in `book`.
    fn get(&self, book: &str, uid: &str) -> Result<Item, Error>;
}
