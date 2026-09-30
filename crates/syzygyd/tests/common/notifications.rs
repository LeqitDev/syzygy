// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! A notification server for the reminder tests: it shows nothing, and
//! remembers everything it was asked to show and to close.

// The interface macro reads every argument, those this stand-in ignores too.
#![allow(clippy::used_underscore_binding)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use zbus::Connection;
use zbus::fdo::RequestNameFlags;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::OwnedValue;

use super::PrivateBus;

/// One notification as it was asked for.
#[derive(Clone, Debug)]
pub struct Shown {
    pub id: u32,
    pub summary: String,
    pub body: String,
    pub actions: Vec<String>,
}

#[derive(Default)]
struct Record {
    shown: Mutex<Vec<Shown>>,
    closed: Mutex<Vec<u32>>,
    next: AtomicU32,
}

struct Server(Arc<Record>);

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Server {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        _app_name: String,
        _replaces_id: u32,
        _app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        _hints: HashMap<String, OwnedValue>,
        _expire_timeout: i32,
    ) -> u32 {
        let id = self.0.next.fetch_add(1, Ordering::SeqCst) + 1;
        self.0.shown.lock().unwrap().push(Shown {
            id,
            summary,
            body,
            actions,
        });
        id
    }

    fn close_notification(&self, id: u32) {
        self.0.closed.lock().unwrap().push(id);
    }

    #[zbus(signal)]
    async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;
}

/// The stand-in, on a bus, under the real name.
pub struct Notifications {
    connection: Connection,
    record: Arc<Record>,
}

impl Notifications {
    pub async fn serve(bus: &PrivateBus) -> Self {
        let connection = bus.connect().await;
        let record = Arc::new(Record::default());
        connection
            .object_server()
            .at(
                "/org/freedesktop/Notifications",
                Server(Arc::clone(&record)),
            )
            .await
            .unwrap();
        connection
            .request_name_with_flags(
                "org.freedesktop.Notifications",
                RequestNameFlags::DoNotQueue.into(),
            )
            .await
            .unwrap();
        Self { connection, record }
    }

    /// Everything shown so far.
    pub fn shown(&self) -> Vec<Shown> {
        self.record.shown.lock().unwrap().clone()
    }

    /// Every notification the daemon closed.
    pub fn closed(&self) -> Vec<u32> {
        self.record.closed.lock().unwrap().clone()
    }

    /// Waits until at least `count` notifications were shown, and returns
    /// them all.
    pub async fn wait_for(&self, count: usize) -> Vec<Shown> {
        let deadline = tokio::time::Instant::now() + super::ANNOUNCED_WITHIN;
        loop {
            let shown = self.shown();
            if shown.len() >= count {
                return shown;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "only {} notifications were shown: {shown:?}",
                shown.len()
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Presses one of a notification's buttons, or the notification itself
    /// with `"default"`.
    pub async fn press(&self, id: u32, action: &str) {
        let emitter =
            SignalEmitter::new(&self.connection, "/org/freedesktop/Notifications").unwrap();
        Server::action_invoked(&emitter, id, action).await.unwrap();
    }
}
