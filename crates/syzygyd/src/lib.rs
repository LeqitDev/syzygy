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
//!
//! A library as well as a binary, so the tests can run it in-process:
//! [`serve`] exports the interfaces on a connection, and the caller claims
//! [`syzygy_proto::BUS_NAME`] once it returns.

mod bus;
mod catalog;
mod wire;
mod worker;
mod write;

use std::path::PathBuf;
use std::time::Duration;

use cosmic_pim_core::store::watcher::{self, Watch};
use cosmic_pim_core::store::{contacts, index, vdir};
use syzygy_proto::{Error, OBJECT_PATH};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use zbus::Connection;
use zbus::object_server::SignalEmitter;

use crate::bus::{Calendar, Collections, Contacts, Tasks};
use crate::catalog::Changes;
use crate::worker::Handle;

/// Where the data lives, and how often to look at the clock's timezone.
#[derive(Clone, Debug)]
pub struct Options {
    /// The root of the calendar collections.
    pub calendars: PathBuf,
    /// The root of the address books.
    pub contacts: PathBuf,
    /// cosmic-pim's event index.
    pub index: PathBuf,
    /// How often to check whether the system timezone changed. cosmic-pim
    /// reads it through jiff, which caches it for five minutes, so a change
    /// shows up within that plus this.
    pub timezone_check: Duration,
}

impl Options {
    /// cosmic-pim's own locations, so the daemon sees what the apps see:
    /// `$XDG_DATA_HOME/calendars`, `$XDG_DATA_HOME/contacts` and
    /// `$XDG_CACHE_HOME/cosmic-pim/index.sqlite`. `COSMIC_PIM_CALENDAR_DIR`
    /// and `COSMIC_PIM_CONTACTS_DIR` move the first two, as they do for the
    /// apps.
    #[must_use]
    pub fn from_environment() -> Self {
        Self {
            calendars: vdir::default_root(),
            contacts: contacts::default_root(),
            index: index::default_path(),
            timezone_check: Duration::from_secs(60),
        }
    }
}

/// A running service. Dropping it stops following changes on disk; the
/// interfaces stay exported until the connection closes.
pub struct Service {
    follower: JoinHandle<()>,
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
        self.follower.abort();
    }
}

/// Opens the store, exports the four interfaces on `connection` at
/// [`OBJECT_PATH`], and follows changes on disk from then on. Claiming the
/// bus name is left to the caller.
///
/// # Errors
///
/// Fails if a root cannot be created or watched, the store cannot be opened,
/// or the interfaces cannot be exported.
pub async fn serve(connection: &Connection, options: Options) -> Result<Service, Error> {
    // Watch before the first scan, so nothing written in between goes
    // unnoticed.
    let (calendar_watch, calendar_changes) = watch(&options.calendars)?;
    let (contact_watch, contact_changes) = watch(&options.contacts)?;

    let (worker, stopped) = worker::spawn(&options).await?;
    let timezone = worker.run(|state| state.timezone()).await?;

    let server = connection.object_server();
    let exported = async {
        server
            .at(
                OBJECT_PATH,
                Collections {
                    worker: worker.clone(),
                },
            )
            .await?;
        server
            .at(
                OBJECT_PATH,
                Calendar {
                    worker: worker.clone(),
                    timezone,
                },
            )
            .await?;
        server
            .at(
                OBJECT_PATH,
                Tasks {
                    worker: worker.clone(),
                },
            )
            .await?;
        server
            .at(
                OBJECT_PATH,
                Contacts {
                    worker: worker.clone(),
                },
            )
            .await?;
        zbus::Result::Ok(())
    };
    exported.await?;

    let follower = tokio::spawn(follow(
        connection.clone(),
        worker,
        calendar_changes,
        contact_changes,
        options.timezone_check,
    ));

    Ok(Service {
        follower,
        stopped,
        _watches: [calendar_watch, contact_watch],
    })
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

async fn refresh(connection: &Connection, worker: &Handle) {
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
