// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! The interfaces on the bus. Each call becomes a job for the store worker,
//! the syncer, or the account store; see `syzygy_proto` for what each
//! promises. A write announces the changes it made before it answers, and
//! one that queued an upload asks the syncer for a pass.

use std::sync::Arc;

use chrono::{DateTime, NaiveDate, Utc};
use syzygy_proto::{
    Account, AccountStatus, Collection, CollectionKind, Conflict, ContactDate, ContactSummary,
    Error, Item, ItemRef, Occurrence, Provider, Reminder, TodoSummary,
};
use zbus::object_server::SignalEmitter;

use crate::accounts::Accounts as AccountStore;
use crate::sync::{Resolution, Syncer};
use crate::wire;
use crate::worker::Handle;
use crate::write::{SeriesEdit, Written};

/// The widest range `Occurrences` answers, in days. Recurrence expansion is
/// capped per rule, not per query, so a caller asking for a century would
/// cost every series a full expansion.
const MAX_RANGE_DAYS: i64 = 3660;

/// What every interface reaches: the store worker and the syncer.
#[derive(Clone)]
pub struct Shared {
    pub(crate) worker: Handle,
    pub(crate) syncer: Arc<Syncer>,
}

impl Shared {
    /// Announces what a write did, and asks for a pass if it queued an
    /// upload.
    async fn written<T>(&self, emitter: &SignalEmitter<'_>, written: Written<T>) -> T {
        crate::announce(emitter, &written.changes).await;
        if written.queued {
            self.syncer.poke();
        }
        written.value
    }
}

/// `Collections1`.
pub struct Collections(pub(crate) Shared);

#[zbus::interface(name = "io.github.leqitdev.Syzygy.Collections1")]
impl Collections {
    async fn list(&self) -> Result<Vec<Collection>, Error> {
        self.0.worker.run(|state| state.collections()).await
    }

    async fn create(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        kind: CollectionKind,
        name: String,
        color: String,
    ) -> Result<String, Error> {
        let (id, changes) = self
            .0
            .worker
            .run(move |state| state.create_collection(kind, &name, &color))
            .await??;
        crate::announce(&emitter, &changes).await;
        Ok(id)
    }

    async fn subscribe(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        name: String,
        url: String,
        color: String,
    ) -> Result<String, Error> {
        let (id, path) = self
            .0
            .worker
            .run(move |state| state.subscribe(&name, &url, &color))
            .await??;
        if let Err(error) = self.0.syncer.fetch_feed(path).await {
            // A feed that cannot be fetched now is most likely a mistyped
            // URL; keeping an empty subscription would hide that.
            let doomed = id.clone();
            let changes = self
                .0
                .worker
                .run(move |state| state.delete_collection(CollectionKind::Calendar, &doomed))
                .await?;
            if let Ok(changes) = changes {
                crate::announce(&emitter, &changes).await;
            }
            return Err(error);
        }
        Ok(id)
    }

    async fn delete(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        kind: CollectionKind,
        id: String,
    ) -> Result<(), Error> {
        let changes = self
            .0
            .worker
            .run(move |state| state.delete_collection(kind, &id))
            .await??;
        crate::announce(&emitter, &changes).await;
        Ok(())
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
            .0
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
    pub(crate) shared: Shared,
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
        let (from, to) = range_arguments(from, to)?;
        self.shared
            .worker
            .run(move |state| state.occurrences(from, to, &calendars))
            .await?
    }

    async fn get(&self, calendar: String, uid: String) -> Result<Item, Error> {
        get(&self.shared, CollectionKind::Calendar, calendar, uid).await
    }

    async fn put(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        calendar: String,
        uid: String,
        text: String,
        if_revision: String,
    ) -> Result<String, Error> {
        let kind = CollectionKind::Calendar;
        put(
            &self.shared,
            &emitter,
            kind,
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
        let kind = CollectionKind::Calendar;
        remove(&self.shared, &emitter, kind, calendar, uid, if_revision).await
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
            &self.shared,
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
            &self.shared,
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
            &self.shared,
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
            &self.shared,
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
pub struct Tasks(pub(crate) Shared);

#[zbus::interface(name = "io.github.leqitdev.Syzygy.Tasks1")]
impl Tasks {
    async fn list(&self, calendars: Vec<String>) -> Result<Vec<TodoSummary>, Error> {
        self.0
            .worker
            .run(move |state| state.todos(&calendars))
            .await?
    }

    async fn get(&self, calendar: String, uid: String) -> Result<Item, Error> {
        get(&self.0, CollectionKind::Calendar, calendar, uid).await
    }

    async fn put(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        calendar: String,
        uid: String,
        text: String,
        if_revision: String,
    ) -> Result<String, Error> {
        let kind = CollectionKind::Calendar;
        put(&self.0, &emitter, kind, calendar, uid, text, if_revision).await
    }

    async fn remove(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        calendar: String,
        uid: String,
        if_revision: String,
    ) -> Result<(), Error> {
        let kind = CollectionKind::Calendar;
        remove(&self.0, &emitter, kind, calendar, uid, if_revision).await
    }
}

/// `Contacts1`.
pub struct Contacts(pub(crate) Shared);

#[zbus::interface(name = "io.github.leqitdev.Syzygy.Contacts1")]
impl Contacts {
    async fn list(&self, books: Vec<String>) -> Result<Vec<ContactSummary>, Error> {
        self.0
            .worker
            .run(move |state| state.contacts(&books, None))
            .await?
    }

    async fn search(
        &self,
        needle: String,
        books: Vec<String>,
    ) -> Result<Vec<ContactSummary>, Error> {
        self.0
            .worker
            .run(move |state| state.contacts(&books, Some(&needle)))
            .await?
    }

    async fn dates(
        &self,
        from: &str,
        to: &str,
        books: Vec<String>,
    ) -> Result<Vec<ContactDate>, Error> {
        let (from, to) = range_arguments(from, to)?;
        self.0
            .worker
            .run(move |state| state.dates(&books, from, to))
            .await?
    }

    async fn get(&self, book: String, uid: String) -> Result<Item, Error> {
        get(&self.0, CollectionKind::AddressBook, book, uid).await
    }

    async fn put(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        book: String,
        uid: String,
        text: String,
        if_revision: String,
    ) -> Result<String, Error> {
        let kind = CollectionKind::AddressBook;
        put(&self.0, &emitter, kind, book, uid, text, if_revision).await
    }

    async fn remove(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        book: String,
        uid: String,
        if_revision: String,
    ) -> Result<(), Error> {
        let kind = CollectionKind::AddressBook;
        remove(&self.0, &emitter, kind, book, uid, if_revision).await
    }
}

/// `Accounts1`.
pub struct Accounts {
    pub(crate) shared: Shared,
    pub(crate) accounts: Arc<AccountStore>,
}

#[zbus::interface(name = "io.github.leqitdev.Syzygy.Accounts1")]
impl Accounts {
    async fn list(&self) -> Result<Vec<Account>, Error> {
        self.blocking(AccountStore::list).await
    }

    async fn providers(&self) -> Result<Vec<Provider>, Error> {
        self.blocking(|accounts| Ok(accounts.providers())).await
    }

    async fn add_password(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        provider: String,
        display_name: String,
        url: String,
        username: String,
        password: String,
    ) -> Result<String, Error> {
        let id = self
            .blocking(move |accounts| {
                accounts.add_password(&provider, &display_name, &url, &username, &password)
            })
            .await?;

        let syncer = &self.shared.syncer;
        if syncer.deferring() {
            // The sync owner decides whether the account works; ask it to
            // look now rather than at its next pass.
            if let Err(error) = syncer.sync(None).await {
                tracing::warn!(%error, "the sync owner did not take the new account");
            }
        } else {
            let refusal = match syncer.sync(Some(id.clone())).await {
                Ok(statuses) => statuses
                    .into_iter()
                    .find(|status| !status.error.is_empty())
                    .map(|status| {
                        Error::Failed(format!("cannot sync the account: {}", status.error))
                    }),
                Err(error) => Some(error),
            };
            if let Some(refusal) = refusal {
                let doomed = id.clone();
                let removed = self
                    .blocking(move |accounts| accounts.remove(&doomed, false))
                    .await;
                if let Err(error) = removed {
                    tracing::warn!(%error, "cannot take back an account that does not work");
                }
                syncer.forget(&id);
                return Err(refusal);
            }
        }
        Self::changed(&emitter).await?;
        Ok(id)
    }

    async fn set_password(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        id: String,
        password: String,
    ) -> Result<(), Error> {
        self.blocking(move |accounts| accounts.set_password(&id, &password))
            .await?;
        Self::changed(&emitter).await?;
        Ok(())
    }

    async fn set_enabled(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        id: String,
        enabled: bool,
    ) -> Result<(), Error> {
        self.blocking(move |accounts| accounts.set_enabled(&id, enabled))
            .await?;
        Self::changed(&emitter).await?;
        Ok(())
    }

    async fn remove(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        id: String,
        keep_copies: bool,
    ) -> Result<(), Error> {
        let gone = id.clone();
        self.blocking(move |accounts| accounts.remove(&gone, keep_copies))
            .await?;
        self.shared.syncer.forget(&id);
        Self::changed(&emitter).await?;
        let changes = self
            .shared
            .worker
            .run(crate::worker::State::refresh)
            .await?;
        crate::announce(&emitter, &changes).await;
        Ok(())
    }

    /// An account was added, removed or changed.
    #[zbus(signal)]
    pub async fn changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

impl Accounts {
    async fn blocking<T: Send + 'static>(
        &self,
        job: impl FnOnce(&AccountStore) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let accounts = Arc::clone(&self.accounts);
        tokio::task::spawn_blocking(move || job(&accounts))
            .await
            .map_err(|error| Error::Failed(error.to_string()))?
    }
}

/// `Sync1`.
pub struct Sync(pub(crate) Shared);

#[zbus::interface(name = "io.github.leqitdev.Syzygy.Sync1")]
impl Sync {
    async fn sync(&self, account: String) -> Result<Vec<AccountStatus>, Error> {
        let account = (!account.is_empty()).then_some(account);
        self.0.syncer.sync(account).await
    }

    fn status(&self) -> Vec<AccountStatus> {
        self.0.syncer.statuses()
    }

    async fn conflicts(&self) -> Result<Vec<Conflict>, Error> {
        self.0.syncer.conflicts().await
    }

    async fn keep_local(
        &self,
        kind: CollectionKind,
        collection: String,
        href: String,
        merged: String,
    ) -> Result<(), Error> {
        let merged = (!merged.is_empty()).then_some(merged);
        self.0
            .syncer
            .settle(kind, collection, href, Resolution::KeepLocal(merged))
            .await
    }

    async fn take_remote(
        &self,
        kind: CollectionKind,
        collection: String,
        href: String,
    ) -> Result<(), Error> {
        self.0
            .syncer
            .settle(kind, collection, href, Resolution::TakeRemote)
            .await
    }

    /// A pass ended.
    #[zbus(signal)]
    pub async fn finished(
        emitter: &SignalEmitter<'_>,
        statuses: &[AccountStatus],
    ) -> zbus::Result<()>;

    #[zbus(property)]
    fn owner(&self) -> String {
        self.0.syncer.owner()
    }

    #[zbus(property)]
    fn syncing(&self) -> bool {
        self.0.syncer.syncing()
    }
}

async fn get(
    shared: &Shared,
    kind: CollectionKind,
    collection: String,
    uid: String,
) -> Result<Item, Error> {
    shared
        .worker
        .run(move |state| state.get(kind, &collection, &uid))
        .await?
}

async fn put(
    shared: &Shared,
    emitter: &SignalEmitter<'_>,
    kind: CollectionKind,
    collection: String,
    uid: String,
    text: String,
    if_revision: String,
) -> Result<String, Error> {
    let written = shared
        .worker
        .run(move |state| state.put(kind, &collection, &uid, &text, &if_revision))
        .await??;
    Ok(shared.written(emitter, written).await)
}

async fn remove(
    shared: &Shared,
    emitter: &SignalEmitter<'_>,
    kind: CollectionKind,
    collection: String,
    uid: String,
    if_revision: String,
) -> Result<(), Error> {
    let written = shared
        .worker
        .run(move |state| state.remove(kind, &collection, &uid, &if_revision))
        .await??;
    shared.written(emitter, written).await;
    Ok(())
}

/// A series edit, answering with the new series' UID (or empty) and the
/// edited file's revision (or empty).
async fn series(
    shared: &Shared,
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
    let written = shared
        .worker
        .run(move |state| state.edit_series(edit, &calendar, &uid, instance, &if_revision))
        .await??;
    let outcome = shared.written(emitter, written).await;
    Ok((outcome.successor.unwrap_or_default(), outcome.revision))
}

/// A date range's two ends, `from` up to, not including, `to`.
fn range_arguments(from: &str, to: &str) -> Result<(NaiveDate, NaiveDate), Error> {
    let (from, to) = (date_argument(from)?, date_argument(to)?);
    if to < from {
        return Err(Error::InvalidArgument(format!("{to} is before {from}")));
    }
    if (to - from).num_days() > MAX_RANGE_DAYS {
        return Err(Error::InvalidArgument(format!(
            "ranges are limited to {MAX_RANGE_DAYS} days"
        )));
    }
    Ok((from, to))
}

fn date_argument(text: &str) -> Result<NaiveDate, Error> {
    wire::parse_date(text)
        .ok_or_else(|| Error::InvalidArgument(format!("“{text}” is not a date (YYYY-MM-DD)")))
}

/// `Reminders1`.
pub struct Reminders(pub(crate) Arc<crate::reminders::Reminders>);

#[zbus::interface(name = "io.github.leqitdev.Syzygy.Reminders1")]
impl Reminders {
    async fn upcoming(&self, hours: u32) -> Result<Vec<Reminder>, Error> {
        self.0.upcoming(hours).await
    }

    async fn snooze(&self, id: String, seconds: u32) -> Result<(), Error> {
        self.0.snooze(&id, seconds).await
    }

    async fn dismiss(&self, id: String) -> Result<(), Error> {
        self.0.dismiss(&id).await
    }

    /// A reminder went off.
    #[zbus(signal)]
    pub async fn fired(emitter: &SignalEmitter<'_>, reminder: &Reminder) -> zbus::Result<()>;

    /// Someone clicked a reminder's notification.
    #[zbus(signal)]
    pub async fn activated(emitter: &SignalEmitter<'_>, reminder: &Reminder) -> zbus::Result<()>;

    #[zbus(property)]
    fn active(&self) -> bool {
        self.0.active()
    }
}
