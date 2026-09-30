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

    /// Creates a local collection named `name`, colored `color` (`#rrggbb`,
    /// or empty for the default), and returns its id, derived from the name.
    fn create(&self, kind: CollectionKind, name: &str, color: &str) -> Result<String, Error>;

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
    /// organisation or category contains `needle`, ignoring case; phone
    /// numbers also match on their digits alone.
    fn search(&self, needle: &str, books: &[&str]) -> Result<Vec<ContactSummary>, Error>;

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
