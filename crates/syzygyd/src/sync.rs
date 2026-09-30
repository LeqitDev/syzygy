// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Sync passes: one at a time, run when they are due, and left to another
//! sync owner while one is running.
//!
//! cosmic-pim-sync does the work: a pass pushes each collection's queued
//! changes and pulls the server's, account by account. This module decides
//! when a pass runs and sees to it that only one does. Passes run on a
//! blocking thread, with an account store of their own that is re-read
//! before each, since the apps write `accounts.toml` too.
//!
//! A pass runs:
//! - every `sync_interval`, the first time at start;
//! - `sync_after_write` after a write queued an upload, later writes adding
//!   to the same pass;
//! - when NetworkManager reports the network up, and on resume from sleep;
//! - when a client asks, with `Sync1.Sync`, which waits for it.
//!
//! Slate's daemon keeps sync to itself while it runs, under
//! `com.magnetaros.Slate.Reminders`, and cannot be told otherwise; two
//! owners would push the same queues twice. So `syzygyd` defers while that
//! name has an owner: it runs no passes of its own, and forwards `Sync` to
//! Slate's `Background.Sync`. When the name goes, `syzygyd` takes over.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use cosmic_pim_accounts::{AccountStore, Registry};
use cosmic_pim_caldav::{FeedState, feed};
use cosmic_pim_core::store::vdir;
use futures_util::{Stream, StreamExt};
use syzygy_proto::{
    AccountStatus, BUS_NAME, CollectionKind, Conflict, ConflictKind, Error, OBJECT_PATH,
};
use tokio::sync::{Notify, watch};
use zbus::Connection;
use zbus::object_server::SignalEmitter;

use crate::worker::Handle;

/// The name Slate's daemon owns while it syncs.
pub const SLATE_OWNER: &str = "com.magnetaros.Slate.Reminders";

/// NetworkManager's `NM_STATE_CONNECTED_GLOBAL`.
const CONNECTED_GLOBAL: u32 = 70;

/// Slate's daemon's sync, as Slate itself calls it.
#[zbus::proxy(
    interface = "com.magnetaros.Slate.Background",
    default_service = "com.magnetaros.Slate.Reminders",
    default_path = "/com/magnetaros/Slate/Background"
)]
trait SlateBackground {
    /// One pass over every account: a line per account, and whether
    /// anything changed.
    fn sync(&self) -> zbus::Result<(Vec<String>, bool)>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager"
)]
trait NetworkManager {
    #[zbus(signal)]
    fn state_changed(&self, state: u32) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Login1 {
    #[zbus(signal)]
    fn prepare_for_sleep(&self, start: bool) -> zbus::Result<()>;
}

/// Where passes look, and the store they sync accounts from.
pub struct Syncer {
    connection: Connection,
    worker: Handle,
    calendars: PathBuf,
    contacts: PathBuf,
    providers: PathBuf,
    store: Arc<Mutex<AccountStore>>,
    /// Held for the length of a pass, whoever asked for it.
    pass: tokio::sync::Mutex<()>,
    statuses: Mutex<BTreeMap<String, AccountStatus>>,
    owner: watch::Sender<String>,
    syncing: watch::Sender<bool>,
    poke: Notify,
}

impl Syncer {
    /// A syncer over `store`, which only it uses. It owns sync until
    /// [`Self::follow_owner`] finds out otherwise.
    pub fn new(
        connection: Connection,
        worker: Handle,
        options: &crate::Options,
        store: AccountStore,
    ) -> Arc<Self> {
        Arc::new(Self {
            connection,
            worker,
            calendars: options.calendars.clone(),
            contacts: options.contacts.clone(),
            providers: options.providers.clone(),
            store: Arc::new(Mutex::new(store)),
            pass: tokio::sync::Mutex::new(()),
            statuses: Mutex::new(BTreeMap::new()),
            owner: watch::Sender::new(BUS_NAME.to_owned()),
            syncing: watch::Sender::new(false),
            poke: Notify::new(),
        })
    }

    /// The bus name of whoever syncs.
    pub fn owner(&self) -> String {
        self.owner.borrow().clone()
    }

    /// Whether a pass is running here.
    pub fn syncing(&self) -> bool {
        *self.syncing.borrow()
    }

    /// Whether another program owns sync.
    pub fn deferring(&self) -> bool {
        *self.owner.borrow() != BUS_NAME
    }

    /// How each account's last pass went.
    pub fn statuses(&self) -> Vec<AccountStatus> {
        lock(&self.statuses).values().cloned().collect()
    }

    /// Drops what is known about an account that is gone.
    pub fn forget(&self, account: &str) {
        lock(&self.statuses).remove(account);
    }

    /// Asks for a pass soon, because a write queued an upload.
    pub fn poke(&self) {
        self.poke.notify_one();
    }

    /// Runs a pass over one account, or all, and answers with how it went;
    /// or has the sync owner run one, when that is another program.
    pub async fn sync(&self, account: Option<String>) -> Result<Vec<AccountStatus>, Error> {
        if self.deferring() {
            match self.delegate().await {
                Ok(statuses) => return Ok(statuses),
                Err(error) => {
                    tracing::warn!(%error, "the sync owner did not answer; syncing here");
                }
            }
        }

        let _pass = self.pass.lock().await;
        self.set_syncing(true).await;
        let result = self.run_pass(account).await;
        self.set_syncing(false).await;
        let statuses = result?;
        self.finished(&statuses).await;
        crate::refresh(&self.connection, &self.worker).await;
        Ok(statuses)
    }

    async fn run_pass(&self, account: Option<String>) -> Result<Vec<AccountStatus>, Error> {
        let store = Arc::clone(&self.store);
        let calendars = self.calendars.clone();
        let contacts = self.contacts.clone();
        let providers = self.providers.clone();
        tokio::task::spawn_blocking(move || {
            let mut store = lock(&store);
            store
                .reload()
                .map_err(|error| Error::Failed(format!("cannot read the accounts: {error}")))?;
            // Reloaded each pass, so a manifest dropped in applies without a
            // restart.
            let registry = Registry::load_from(&providers);
            let reports = match &account {
                None => {
                    let reports =
                        cosmic_pim_sync::sync_all(&mut store, &registry, &calendars, &contacts);
                    refresh_feeds(&calendars);
                    reports
                }
                Some(id) => vec![
                    cosmic_pim_sync::sync_account(&mut store, &registry, id, &calendars, &contacts)
                        .map_err(|error| match error {
                            cosmic_pim_sync::Error::Account(
                                cosmic_pim_accounts::Error::UnknownAccount(id),
                            ) => Error::NotFound(format!("no account {id}")),
                            other => Error::Failed(other.to_string()),
                        })?,
                ],
            };
            let now = now();
            Ok(reports.iter().map(|report| status(report, &now)).collect())
        })
        .await
        .map_err(|error| Error::Failed(format!("the sync pass failed: {error}")))?
    }

    /// Has Slate's daemon run a pass. Its report is lines of text for
    /// people, so the statuses say who synced and when, and nothing more.
    async fn delegate(&self) -> Result<Vec<AccountStatus>, Error> {
        let slate = SlateBackgroundProxy::new(&self.connection).await?;
        let (lines, _) = slate.sync().await?;
        for line in &lines {
            tracing::info!(line, "Slate's daemon synced");
        }

        let store = Arc::clone(&self.store);
        let enabled = tokio::task::spawn_blocking(move || {
            let mut store = lock(&store);
            if let Err(error) = store.reload() {
                tracing::warn!(%error, "cannot read the accounts");
            }
            store
                .enabled()
                .map(|account| account.id.clone())
                .collect::<Vec<_>>()
        })
        .await
        .map_err(|error| Error::Failed(error.to_string()))?;

        let now = now();
        let statuses: Vec<AccountStatus> = enabled
            .into_iter()
            .map(|account| AccountStatus {
                account,
                last_sync: now.clone(),
                synced_by: SLATE_OWNER.to_owned(),
                ..AccountStatus::default()
            })
            .collect();
        self.finished(&statuses).await;
        Ok(statuses)
    }

    /// Records statuses and says a pass is over; a pass with no account in
    /// it, as at start with none set up, is not worth a signal.
    async fn finished(&self, statuses: &[AccountStatus]) {
        if statuses.is_empty() {
            return;
        }
        {
            let mut known = lock(&self.statuses);
            for status in statuses {
                known.insert(status.account.clone(), status.clone());
            }
        }
        let emitted = async {
            let emitter = SignalEmitter::new(&self.connection, OBJECT_PATH)?;
            crate::bus::Sync::finished(&emitter, statuses).await
        };
        if let Err(error) = emitted.await {
            tracing::warn!(%error, "cannot announce the end of a pass");
        }
    }

    async fn set_syncing(&self, syncing: bool) {
        self.syncing.send_replace(syncing);
        self.announce(|sync, emitter| Box::pin(sync.syncing_changed(emitter)))
            .await;
    }

    async fn set_owner(&self, slate: bool) {
        let owner = if slate { SLATE_OWNER } else { BUS_NAME };
        if self.owner.send_replace(owner.to_owned()) == owner {
            return;
        }
        tracing::info!(owner, "sync owner changed");
        self.announce(|sync, emitter| Box::pin(sync.owner_changed(emitter)))
            .await;
    }

    /// Sends a `PropertiesChanged` for one of `Sync1`'s properties.
    async fn announce<F>(&self, changed: F)
    where
        F: for<'a> FnOnce(
            &'a crate::bus::Sync,
            &'a SignalEmitter<'a>,
        ) -> Pin<Box<dyn Future<Output = zbus::Result<()>> + Send + 'a>>,
    {
        let result = async {
            let sync = self
                .connection
                .object_server()
                .interface::<_, crate::bus::Sync>(OBJECT_PATH)
                .await?;
            let emitter = sync.signal_emitter().clone();
            let sync = sync.get().await;
            changed(&sync, &emitter).await
        };
        if let Err(error) = result.await {
            tracing::debug!(%error, "cannot announce a sync property");
        }
    }

    /// Finds out who owns sync now, and keeps finding out in the background.
    /// Returns once the first answer is in.
    pub async fn follow_owner(self: &Arc<Self>) {
        let watched = async {
            let dbus = zbus::fdo::DBusProxy::new(&self.connection).await?;
            // Subscribed before asking, so no change falls in between.
            let changes = dbus
                .receive_name_owner_changed_with_args(&[(0, SLATE_OWNER)])
                .await?;
            let owned = dbus
                .name_has_owner(zbus::names::BusName::try_from(SLATE_OWNER)?)
                .await?;
            zbus::Result::Ok((owned, changes))
        };
        match watched.await {
            Ok((owned, mut changes)) => {
                self.set_owner(owned).await;
                let syncer = Arc::clone(self);
                tokio::spawn(async move {
                    while let Some(change) = changes.next().await {
                        if let Ok(args) = change.args() {
                            syncer.set_owner(args.new_owner.is_some()).await;
                        }
                    }
                });
            }
            Err(error) => {
                tracing::warn!(%error, "cannot tell whether Slate's daemon runs; syncing here");
            }
        }
    }

    /// Runs passes when they are due, for as long as the task lives.
    pub async fn schedule(
        self: Arc<Self>,
        interval: Duration,
        after_write: Duration,
        system: Option<Connection>,
    ) {
        let mut network = network_up(system.as_ref()).await;
        let mut resumes = resumed(system.as_ref()).await;
        let mut clock = tokio::time::interval(interval);
        clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                _ = clock.tick() => self.scheduled("timer").await,
                () = self.poke.notified() => {
                    tokio::time::sleep(after_write).await;
                    self.scheduled("write").await;
                }
                Some(()) = network.next() => self.scheduled("network").await,
                Some(()) = resumes.next() => self.scheduled("resume").await,
            }
        }
    }

    async fn scheduled(&self, why: &str) {
        if self.deferring() {
            tracing::debug!(why, "the sync owner runs its own passes");
            return;
        }
        tracing::debug!(why, "sync pass");
        if let Err(error) = self.sync(None).await {
            tracing::warn!(%error, why, "sync pass failed");
        }
    }

    /// Every conflict in every collection of both kinds.
    pub async fn conflicts(&self) -> Result<Vec<Conflict>, Error> {
        let roots = [
            (CollectionKind::Calendar, self.calendars.clone()),
            (CollectionKind::AddressBook, self.contacts.clone()),
        ];
        tokio::task::spawn_blocking(move || {
            roots
                .iter()
                .flat_map(|(kind, root)| {
                    cosmic_pim_sync::conflicts(root)
                        .into_iter()
                        .map(|(collection, conflict)| wire_conflict(*kind, collection, conflict))
                })
                .collect()
        })
        .await
        .map_err(|error| Error::Failed(error.to_string()))
    }

    /// Settles a conflict one way or the other.
    pub async fn settle(
        &self,
        kind: CollectionKind,
        collection: String,
        href: String,
        resolution: Resolution,
    ) -> Result<(), Error> {
        let root = self.root(kind);
        let (collection_name, href_name) = (collection.clone(), href.clone());
        let settled = tokio::task::spawn_blocking(move || match resolution {
            Resolution::KeepLocal(merged) => {
                cosmic_pim_sync::conflict::keep_local(&root, &collection, &href, merged.as_deref())
            }
            Resolution::TakeRemote => {
                cosmic_pim_sync::conflict::take_remote(&root, &collection, &href)
            }
        })
        .await
        .map_err(|error| Error::Failed(error.to_string()))?
        .map_err(|error| Error::Failed(error.to_string()))?;
        if !settled {
            return Err(Error::NotFound(format!(
                "no conflict at {href_name} in {collection_name}"
            )));
        }
        crate::refresh(&self.connection, &self.worker).await;
        // Keeping the local side queues it for the server again.
        self.poke();
        Ok(())
    }

    /// Fetches one feed now, due or not.
    pub async fn fetch_feed(&self, collection: PathBuf) -> Result<(), Error> {
        tokio::task::spawn_blocking(move || feed::refresh(&collection, now_ms()))
            .await
            .map_err(|error| Error::Failed(error.to_string()))?
            .map_err(|error| Error::Failed(format!("cannot fetch the feed: {error}")))?;
        crate::refresh(&self.connection, &self.worker).await;
        Ok(())
    }

    fn root(&self, kind: CollectionKind) -> PathBuf {
        match kind {
            CollectionKind::Calendar => self.calendars.clone(),
            CollectionKind::AddressBook => self.contacts.clone(),
        }
    }
}

/// How a conflict is settled.
pub enum Resolution {
    /// For this device's side, or for the merged text given in its place.
    KeepLocal(Option<String>),
    /// For the server's side.
    TakeRemote,
}

/// Refreshes every feed subscription that is due.
fn refresh_feeds(calendars: &Path) {
    let now = now_ms();
    for meta in vdir::collections(calendars) {
        if !feed::is_feed(&meta.path) {
            continue;
        }
        if FeedState::load(&meta.path).is_some_and(|state| !state.due(now)) {
            continue;
        }
        if let Err(error) = feed::refresh(&meta.path, now) {
            tracing::warn!(feed = meta.id, %error, "cannot refresh a feed");
        }
    }
}

fn status(report: &cosmic_pim_sync::AccountReport, now: &str) -> AccountStatus {
    let tally = report.tally();
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    AccountStatus {
        account: report.account_id.clone(),
        last_sync: now.to_owned(),
        synced_by: BUS_NAME.to_owned(),
        fetched: count(tally.fetched),
        deleted: count(tally.deleted),
        pushed: count(tally.pushed),
        failed: count(tally.failed),
        conflicts: count(tally.conflicts),
        held: count(tally.held),
        error: tally.account_error.unwrap_or_default(),
        contacts_error: tally.contacts_unavailable.unwrap_or_default(),
    }
}

fn wire_conflict(
    kind: CollectionKind,
    collection: String,
    conflict: cosmic_pim_caldav::Conflict,
) -> Conflict {
    Conflict {
        kind,
        collection,
        href: conflict.href,
        conflict: match conflict.kind {
            cosmic_pim_caldav::ConflictKind::BothEdited => ConflictKind::BothEdited,
            cosmic_pim_caldav::ConflictKind::DeletedOnServer => ConflictKind::DeletedOnServer,
            cosmic_pim_caldav::ConflictKind::DeletedHere => ConflictKind::DeletedHere,
        },
        local: conflict.local,
        remote: conflict.remote,
    }
}

type Events = Pin<Box<dyn Stream<Item = ()> + Send>>;

/// Each time NetworkManager says the machine is online.
async fn network_up(system: Option<&Connection>) -> Events {
    let stream = async {
        let manager = NetworkManagerProxy::new(system?).await.ok()?;
        manager.receive_state_changed().await.ok()
    };
    match stream.await {
        Some(changes) => Box::pin(changes.filter_map(|change| async move {
            (change.args().ok()?.state == CONNECTED_GLOBAL).then_some(())
        })),
        None => Box::pin(futures_util::stream::pending()),
    }
}

/// Each time the machine wakes from sleep.
async fn resumed(system: Option<&Connection>) -> Events {
    let stream = async {
        let login = Login1Proxy::new(system?).await.ok()?;
        login.receive_prepare_for_sleep().await.ok()
    };
    match stream.await {
        Some(changes) => Box::pin(
            changes.filter_map(|change| async move { (!change.args().ok()?.start).then_some(()) }),
        ),
        None => Box::pin(futures_util::stream::pending()),
    }
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

/// A lock whose holder panicking poisons nothing that matters: the data
/// behind it is re-read before use.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
