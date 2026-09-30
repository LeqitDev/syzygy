// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! The four interfaces on the bus. Each call becomes a job for the store
//! worker; see `syzygy_proto` for what each promises.

use chrono::NaiveDate;
use syzygy_proto::{
    Collection, CollectionKind, ContactSummary, Error, Item, ItemRef, Occurrence, TodoSummary,
};
use zbus::object_server::SignalEmitter;

use crate::wire;
use crate::worker::Handle;

/// The widest range `Occurrences` answers, in days. Recurrence expansion is
/// capped per rule, not per query, so a caller asking for a century would
/// cost every series a full expansion.
const MAX_RANGE_DAYS: i64 = 3660;

/// `Collections1`.
pub struct Collections {
    pub(crate) worker: Handle,
}

#[zbus::interface(name = "io.github.leqitdev.Syzygy.Collections1")]
impl Collections {
    async fn list(&self) -> Result<Vec<Collection>, Error> {
        self.worker.run(|state| state.collections()).await
    }

    /// A collection appeared, went, or changed its name, color or
    /// writability.
    #[zbus(signal)]
    pub async fn changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    /// Items in one collection changed.
    #[zbus(signal)]
    pub async fn items_changed(
        emitter: &SignalEmitter<'_>,
        kind: CollectionKind,
        collection: &str,
        added: &[ItemRef],
        modified: &[ItemRef],
        removed: &[ItemRef],
    ) -> zbus::Result<()>;
}

/// `Calendar1`.
pub struct Calendar {
    pub(crate) worker: Handle,
    /// The zone the store was last seen in, so the property can be read
    /// without a trip to the worker.
    pub(crate) timezone: String,
}

#[zbus::interface(name = "io.github.leqitdev.Syzygy.Calendar1")]
impl Calendar {
    async fn occurrences(
        &self,
        from: &str,
        to: &str,
        calendars: Vec<String>,
    ) -> Result<Vec<Occurrence>, Error> {
        let (from, to) = (date_argument(from)?, date_argument(to)?);
        if to < from {
            return Err(Error::InvalidArgument(format!("{to} is before {from}")));
        }
        if (to - from).num_days() > MAX_RANGE_DAYS {
            return Err(Error::InvalidArgument(format!(
                "ranges are limited to {MAX_RANGE_DAYS} days"
            )));
        }
        self.worker
            .run(move |state| state.occurrences(from, to, &calendars))
            .await?
    }

    async fn get(&self, calendar: String, uid: String) -> Result<Item, Error> {
        get(&self.worker, CollectionKind::Calendar, calendar, uid).await
    }

    #[zbus(property)]
    fn timezone(&self) -> String {
        self.timezone.clone()
    }
}

/// `Tasks1`.
pub struct Tasks {
    pub(crate) worker: Handle,
}

#[zbus::interface(name = "io.github.leqitdev.Syzygy.Tasks1")]
impl Tasks {
    async fn list(&self, calendars: Vec<String>) -> Result<Vec<TodoSummary>, Error> {
        self.worker
            .run(move |state| state.todos(&calendars))
            .await?
    }

    async fn get(&self, calendar: String, uid: String) -> Result<Item, Error> {
        get(&self.worker, CollectionKind::Calendar, calendar, uid).await
    }
}

/// `Contacts1`.
pub struct Contacts {
    pub(crate) worker: Handle,
}

#[zbus::interface(name = "io.github.leqitdev.Syzygy.Contacts1")]
impl Contacts {
    async fn list(&self, books: Vec<String>) -> Result<Vec<ContactSummary>, Error> {
        self.worker
            .run(move |state| state.contacts(&books, None))
            .await?
    }

    async fn search(
        &self,
        needle: String,
        books: Vec<String>,
    ) -> Result<Vec<ContactSummary>, Error> {
        self.worker
            .run(move |state| state.contacts(&books, Some(&needle)))
            .await?
    }

    async fn get(&self, book: String, uid: String) -> Result<Item, Error> {
        get(&self.worker, CollectionKind::AddressBook, book, uid).await
    }
}

async fn get(
    worker: &Handle,
    kind: CollectionKind,
    collection: String,
    uid: String,
) -> Result<Item, Error> {
    worker
        .run(move |state| state.get(kind, &collection, &uid))
        .await?
}

fn date_argument(text: &str) -> Result<NaiveDate, Error> {
    wire::parse_date(text)
        .ok_or_else(|| Error::InvalidArgument(format!("“{text}” is not a date (YYYY-MM-DD)")))
}
