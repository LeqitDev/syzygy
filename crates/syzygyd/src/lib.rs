// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! `syzygyd`, the service that owns the user's calendars, tasks and contacts
//! on COSMIC and serves them on the session bus.
//!
//! The data stays where cosmic-pim keeps it: vdir collections under
//! `$XDG_DATA_HOME/calendars` and `$XDG_DATA_HOME/contacts` are the source of
//! truth, and cosmic-pim's SQLite index is a cache shared with every other
//! process that reads them. The daemon is the main writer, not the only one;
//! changes made by other processes are picked up and announced like its own.
//! Accounts are cosmic-pim's too, in `accounts.toml` and the keyring, and
//! the daemon syncs them unless Slate's daemon already does.
//!
//! A library as well as a binary, so the tests can run it in-process:
//! [`serve`] exports the interfaces on a connection, and the caller claims
//! [`syzygy_proto::BUS_NAME`] once it returns.

mod accounts;
mod bridge;
mod bus;
mod catalog;
mod names;
mod reminders;
mod sync;
mod wire;
mod worker;
mod write;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use cosmic_pim_accounts::{AccountStore, SecretStore};
use cosmic_pim_core::store::watcher::{self, Watch};
use cosmic_pim_core::store::{contacts, index, vdir};
use syzygy_proto::{Error, OBJECT_PATH};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use zbus::Connection;
use zbus::object_server::SignalEmitter;

use crate::bus::{Calendar, Collections, Contacts, Shared, Tasks};
use crate::catalog::Changes;
use crate::sync::Syncer;
use crate::worker::Handle;

/// Where the data lives, and how the daemon keeps it current.
#[derive(Clone, Debug)]
pub struct Options {
    /// The root of the calendar collections.
    pub calendars: PathBuf,
    /// The root of the address books.
    pub contacts: PathBuf,
    /// cosmic-pim's event index.
    pub index: PathBuf,
    /// cosmic-pim's `accounts.toml`.
    pub accounts: PathBuf,
    /// Where cosmic-pim's secret store keeps its encrypted fallback and its
    /// record of which backend holds each secret.
    pub secrets: PathBuf,
    /// Provider manifests beyond cosmic-pim's built-in ones.
    pub providers: PathBuf,
    /// Whether secrets go to the keyring (with cosmic-pim's fallback when it
    /// is locked or missing), or only ever to the fallback.
    pub keyring: bool,
    /// How often to check whether the system timezone changed. cosmic-pim
    /// reads it through jiff, which caches it for five minutes, so a change
    /// shows up within that plus this.
    pub timezone_check: Duration,
    /// How often to sync on the daemon's own account.
    pub sync_interval: Duration,
    /// How long after a write that queued an upload to sync it.
    pub sync_after_write: Duration,
    /// Whether to follow NetworkManager and logind on the system bus, to sync
    /// when the network comes up and the machine wakes.
    pub follow_system: bool,
    /// Where the daemon keeps its own state: which reminders fired.
    pub state: PathBuf,
    /// How often to look at COSMIC Accounts for changes it did not announce,
    /// and for tokens to renew.
    pub bridge_check: Duration,
}

impl Options {
    /// cosmic-pim's own locations, so the daemon sees what the apps see:
    /// `$XDG_DATA_HOME/calendars`, `$XDG_DATA_HOME/contacts`,
    /// `$XDG_CACHE_HOME/cosmic-pim/index.sqlite` and
    /// `$XDG_CONFIG_HOME/cosmic-pim/accounts.toml`.
    /// `COSMIC_PIM_CALENDAR_DIR`, `COSMIC_PIM_CONTACTS_DIR` and
    /// `COSMIC_PIM_CONFIG_DIR` move them, as they do for the apps.
    /// `SYZYGY_SYNC_INTERVAL` sets the minutes between sync passes, and
    /// `COSMIC_PIM_NO_KEYRING` keeps secrets out of the keyring, as it does
    /// for the apps.
    #[must_use]
    pub fn from_environment() -> Self {
        Self {
            calendars: vdir::default_root(),
            contacts: contacts::default_root(),
            index: index::default_path(),
            accounts: cosmic_pim_accounts::account::default_config_path(),
            secrets: cosmic_pim_accounts::account::default_secret_dir(),
            providers: cosmic_pim_accounts::provider::default_provider_dir(),
            keyring: true,
            timezone_check: Duration::from_secs(60),
            sync_interval: sync_interval(),
            sync_after_write: Duration::from_secs(10),
            follow_system: true,
            state: dirs::state_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("syzygy"),
            bridge_check: Duration::from_mins(1),
        }
    }
}

/// How often to sync: `SYZYGY_SYNC_INTERVAL` minutes, or five.
fn sync_interval() -> Duration {
    const DEFAULT: Duration = Duration::from_mins(5);
    match std::env::var("SYZYGY_SYNC_INTERVAL") {
        Err(_) => DEFAULT,
        Ok(text) => match text.trim().parse::<u64>() {
            Ok(minutes) if minutes > 0 => Duration::from_mins(minutes),
            _ => {
                tracing::warn!(
                    text,
                    "SYZYGY_SYNC_INTERVAL is not a number of minutes; syncing every five"
                );
                DEFAULT
            }
        },
    }
}

/// A running service. Dropping it stops following changes on disk and
/// syncing; the interfaces stay exported until the connection closes.
pub struct Service {
    tasks: Vec<JoinHandle<()>>,
    stopped: oneshot::Receiver<()>,
    _watches: [Watch; 2],
}

impl Service {
    /// Resolves if the store worker stops, which only a bug makes it do.
    /// Nothing can be answered after that, so the daemon should exit.
    pub async fn stopped(&mut self) {
        let _ = (&mut self.stopped).await;
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// Opens the store and the accounts, exports the interfaces on `connection`
/// at [`OBJECT_PATH`], follows changes on disk, and syncs from then on.
/// Claiming the bus name is left to the caller.
///
/// # Errors
///
/// Fails if a root cannot be created or watched, the store or the accounts
/// cannot be opened, or the interfaces cannot be exported.
pub async fn serve(connection: &Connection, options: Options) -> Result<Service, Error> {
    // Watch before the first scan, so nothing written in between goes
    // unnoticed.
    let (calendar_watch, calendar_changes) = watch(&options.calendars)?;
    let (contact_watch, contact_changes) = watch(&options.contacts)?;

    let (worker, stopped) = worker::spawn(&options).await?;
    let timezone = worker.run(|state| state.timezone()).await?;

    // Two handles on the one file: passes hold theirs for a whole network
    // round, and changing an account should not wait for that.
    let pass_accounts = open_accounts(&options).await?;
    let accounts = Arc::new(accounts::Accounts::new(
        open_accounts(&options).await?,
        &options,
    ));
    let syncer = Syncer::new(connection.clone(), worker.clone(), &options, pass_accounts);
    let reminders = reminders::Reminders::new(connection.clone(), worker.clone(), &options.state);
    let shared = Shared {
        worker: worker.clone(),
        syncer: Arc::clone(&syncer),
    };

    let server = connection.object_server();
    let exported = async {
        server.at(OBJECT_PATH, Collections(shared.clone())).await?;
        let calendar = Calendar {
            shared: shared.clone(),
            timezone,
        };
        server.at(OBJECT_PATH, calendar).await?;
        server.at(OBJECT_PATH, Tasks(shared.clone())).await?;
        server.at(OBJECT_PATH, Contacts(shared.clone())).await?;
        let accounts = bus::Accounts {
            shared: shared.clone(),
            accounts,
        };
        server.at(OBJECT_PATH, accounts).await?;
        server.at(OBJECT_PATH, bus::Sync(shared.clone())).await?;
        server
            .at(OBJECT_PATH, bus::Reminders(Arc::clone(&reminders)))
            .await?;
        zbus::Result::Ok(())
    };
    exported.await?;

    let worker_for_bridge = worker.clone();
    let follower = tokio::spawn(follow(
        connection.clone(),
        worker,
        calendar_changes,
        contact_changes,
        options.timezone_check,
    ));

    // Who owns sync is settled before the first scheduled pass could run.
    let slate_daemon = names::follow(connection, names::SLATE_DAEMON).await;
    let slate_app = names::follow(connection, names::SLATE_APP).await;
    syncer.follow_owner(slate_daemon.clone()).await;
    let system = if options.follow_system {
        match Connection::system().await {
            Ok(system) => Some(system),
            Err(error) => {
                tracing::warn!(%error, "no system bus; network and resume are not followed");
                None
            }
        }
    } else {
        None
    };
    let scheduler = tokio::spawn(Arc::clone(&syncer).schedule(
        options.sync_interval,
        options.sync_after_write,
        system.clone(),
    ));
    let reminding = tokio::spawn(reminders.run(slate_daemon, slate_app, system));

    let cosmic_accounts = names::follow(connection, bridge::COSMIC_ACCOUNTS).await;
    let bridge = bridge::Bridge::new(
        connection.clone(),
        open_accounts(&options).await?,
        &options,
        Arc::clone(&syncer),
        worker_for_bridge,
    );
    let bridging = tokio::spawn(bridge.run(cosmic_accounts, options.bridge_check));

    Ok(Service {
        tasks: vec![follower, scheduler, reminding, bridging],
        stopped,
        _watches: [calendar_watch, contact_watch],
    })
}

/// The account store as cosmic-pim's apps open it, under the same service
/// name, so their secrets and the daemon's are one set.
async fn open_accounts(options: &Options) -> Result<AccountStore, Error> {
    let (accounts, secrets, keyring) = (
        options.accounts.clone(),
        options.secrets.clone(),
        options.keyring,
    );
    tokio::task::spawn_blocking(move || {
        // Opening probes the keyring, which can take seconds when it is
        // locked.
        let secrets = if keyring {
            SecretStore::open("cosmic-pim", &secrets)
        } else {
            SecretStore::open_envelope_only("cosmic-pim", &secrets)
        };
        if let Some(reason) = secrets.fallback_reason() {
            tracing::info!(reason, "secrets go to cosmic-pim's encrypted fallback");
        }
        AccountStore::open(&accounts, secrets)
    })
    .await
    .map_err(|error| Error::Failed(error.to_string()))?
    .map_err(|error| Error::Failed(format!("cannot open the accounts: {error}")))
}

fn watch(root: &std::path::Path) -> Result<(Watch, mpsc::Receiver<()>), Error> {
    watcher::watch(root)
        .map_err(|error| Error::Failed(format!("cannot watch {}: {error}", root.display())))
}

/// Turns settled bursts of file changes into signals, and keeps an eye on
/// the timezone.
async fn follow(
    connection: Connection,
    worker: Handle,
    mut calendar_changes: mpsc::Receiver<()>,
    mut contact_changes: mpsc::Receiver<()>,
    timezone_check: Duration,
) {
    let mut clock = tokio::time::interval(timezone_check);
    clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // The first tick is immediate, and the zone was just read.
    clock.tick().await;

    loop {
        tokio::select! {
            Some(()) = calendar_changes.recv() => refresh(&connection, &worker).await,
            Some(()) = contact_changes.recv() => refresh(&connection, &worker).await,
            _ = clock.tick() => check_timezone(&connection, &worker).await,
        }
    }
}

/// Rescans and announces what changed.
pub(crate) async fn refresh(connection: &Connection, worker: &Handle) {
    let Ok(changes) = worker.run(worker::State::refresh).await else {
        return;
    };
    match SignalEmitter::new(connection, OBJECT_PATH) {
        Ok(emitter) => announce(&emitter, &changes).await,
        Err(error) => tracing::warn!(%error, "cannot announce changes"),
    }
}

/// Emits the signals for what a rescan or a write found. A signal that
/// cannot be sent is logged: the change itself has happened either way.
pub(crate) async fn announce(emitter: &SignalEmitter<'_>, changes: &Changes) {
    if changes.is_empty() {
        return;
    }
    if let Err(error) = emit(emitter, changes).await {
        tracing::warn!(%error, "cannot announce changes");
    }
}

async fn emit(emitter: &SignalEmitter<'_>, changes: &Changes) -> zbus::Result<()> {
    if changes.collections {
        Collections::changed(emitter).await?;
    }
    for items in &changes.items {
        tracing::debug!(
            collection = items.collection,
            added = items.added.len(),
            modified = items.modified.len(),
            removed = items.removed.len(),
            "items changed"
        );
        Collections::items_changed(
            emitter,
            items.kind,
            &items.collection,
            &items.added,
            &items.modified,
            &items.removed,
        )
        .await?;
    }
    Ok(())
}

async fn check_timezone(connection: &Connection, worker: &Handle) {
    let Ok(Some(timezone)) = worker.run(worker::State::check_timezone).await else {
        return;
    };
    let result = async {
        let calendar = connection
            .object_server()
            .interface::<_, Calendar>(OBJECT_PATH)
            .await?;
        calendar.get_mut().await.timezone = timezone;
        calendar
            .get()
            .await
            .timezone_changed(calendar.signal_emitter())
            .await
    };
    if let Err(error) = result.await {
        tracing::warn!(%error, "cannot announce the new timezone");
    }
}
