// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! The four interfaces on the bus. Each call becomes a job for the store
//! worker; see `syzygy_proto` for what each promises. A write announces the
//! changes it made before it answers.

use chrono::{DateTime, NaiveDate, Utc};
use syzygy_proto::{
    Collection, CollectionKind, ContactSummary, Error, Item, ItemRef, Occurrence, TodoSummary,
};
use zbus::object_server::SignalEmitter;

use crate::wire;
use crate::worker::Handle;
use crate::write::SeriesEdit;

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

    async fn create(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        kind: CollectionKind,
        name: String,
        color: String,
    ) -> Result<String, Error> {
        let (id, changes) = self
            .worker
            .run(move |state| state.create_collection(kind, &name, &color))
            .await??;
        crate::announce(&emitter, &changes).await;
        Ok(id)
    }

    async fn update(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        kind: CollectionKind,
        id: String,
        name: String,
        color: String,
    ) -> Result<(), Error> {
        let changes = self
            .worker
            .run(move |state| state.update_collection(kind, &id, &name, &color))
            .await??;
        crate::announce(&emitter, &changes).await;
        Ok(())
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

    async fn put(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        calendar: String,
        uid: String,
        text: String,
        if_revision: String,
    ) -> Result<String, Error> {
        put(
            &self.worker,
            &emitter,
            CollectionKind::Calendar,
            calendar,
            uid,
            text,
            if_revision,
        )
        .await
    }

    async fn remove(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        calendar: String,
        uid: String,
        if_revision: String,
    ) -> Result<(), Error> {
        remove(
            &self.worker,
            &emitter,
            CollectionKind::Calendar,
            calendar,
            uid,
            if_revision,
        )
        .await
    }

    async fn exclude_occurrence(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        calendar: String,
        uid: String,
        recurrence_id: &str,
        if_revision: String,
    ) -> Result<String, Error> {
        let edit = SeriesEdit::Exclude;
        let edited = series(
            &self.worker,
            &emitter,
            edit,
            calendar,
            uid,
            recurrence_id,
            if_revision,
        );
        Ok(edited.await?.1)
    }

    async fn truncate_series(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        calendar: String,
        uid: String,
        recurrence_id: &str,
        if_revision: String,
    ) -> Result<String, Error> {
        let edit = SeriesEdit::Truncate;
        let edited = series(
            &self.worker,
            &emitter,
            edit,
            calendar,
            uid,
            recurrence_id,
            if_revision,
        );
        Ok(edited.await?.1)
    }

    async fn split_series(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        calendar: String,
        uid: String,
        recurrence_id: &str,
        if_revision: String,
    ) -> Result<(String, String), Error> {
        let edit = SeriesEdit::Split;
        series(
            &self.worker,
            &emitter,
            edit,
            calendar,
            uid,
            recurrence_id,
            if_revision,
        )
        .await
    }

    async fn delete_override(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        calendar: String,
        uid: String,
        recurrence_id: &str,
        if_revision: String,
    ) -> Result<String, Error> {
        let edit = SeriesEdit::DeleteOverride;
        let edited = series(
            &self.worker,
            &emitter,
            edit,
            calendar,
            uid,
            recurrence_id,
            if_revision,
        );
        Ok(edited.await?.1)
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

    async fn put(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        calendar: String,
        uid: String,
        text: String,
        if_revision: String,
    ) -> Result<String, Error> {
        put(
            &self.worker,
            &emitter,
            CollectionKind::Calendar,
            calendar,
            uid,
            text,
            if_revision,
        )
        .await
    }

    async fn remove(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        calendar: String,
        uid: String,
        if_revision: String,
    ) -> Result<(), Error> {
        remove(
            &self.worker,
            &emitter,
            CollectionKind::Calendar,
            calendar,
            uid,
            if_revision,
        )
        .await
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

    async fn put(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        book: String,
        uid: String,
        text: String,
        if_revision: String,
    ) -> Result<String, Error> {
        put(
            &self.worker,
            &emitter,
            CollectionKind::AddressBook,
            book,
            uid,
            text,
            if_revision,
        )
        .await
    }

    async fn remove(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        book: String,
        uid: String,
        if_revision: String,
    ) -> Result<(), Error> {
        remove(
            &self.worker,
            &emitter,
            CollectionKind::AddressBook,
            book,
            uid,
            if_revision,
        )
        .await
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

async fn put(
    worker: &Handle,
    emitter: &SignalEmitter<'_>,
    kind: CollectionKind,
    collection: String,
    uid: String,
    text: String,
    if_revision: String,
) -> Result<String, Error> {
    let (revision, changes) = worker
        .run(move |state| state.put(kind, &collection, &uid, &text, &if_revision))
        .await??;
    crate::announce(emitter, &changes).await;
    Ok(revision)
}

async fn remove(
    worker: &Handle,
    emitter: &SignalEmitter<'_>,
    kind: CollectionKind,
    collection: String,
    uid: String,
    if_revision: String,
) -> Result<(), Error> {
    let changes = worker
        .run(move |state| state.remove(kind, &collection, &uid, &if_revision))
        .await??;
    crate::announce(emitter, &changes).await;
    Ok(())
}

/// A series edit, answering with the new series' UID (or empty) and the
/// edited file's revision (or empty).
async fn series(
    worker: &Handle,
    emitter: &SignalEmitter<'_>,
    edit: SeriesEdit,
    calendar: String,
    uid: String,
    recurrence_id: &str,
    if_revision: String,
) -> Result<(String, String), Error> {
    let instance = DateTime::parse_from_rfc3339(recurrence_id)
        .map(|moment| moment.with_timezone(&Utc))
        .map_err(|_| {
            Error::InvalidArgument(format!(
                "“{recurrence_id}” is not a recurrence id as Occurrences gives them"
            ))
        })?;
    let outcome = worker
        .run(move |state| state.edit_series(edit, &calendar, &uid, instance, &if_revision))
        .await??;
    crate::announce(emitter, &outcome.changes).await;
    Ok((outcome.successor.unwrap_or_default(), outcome.revision))
}

fn date_argument(text: &str) -> Result<NaiveDate, Error> {
    wire::parse_date(text)
        .ok_or_else(|| Error::InvalidArgument(format!("“{text}” is not a date (YYYY-MM-DD)")))
}
