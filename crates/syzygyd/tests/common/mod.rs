// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! A throwaway session bus and data directories per test.
//!
//! The bus config has no service directories, so nothing on it can be
//! bus-activated by accident; the daemon runs in the test's own process.

// Each test binary uses its own part of this.
#![allow(dead_code)]

pub mod cosmic_accounts;
pub mod fixtures;
pub mod notifications;
pub mod servers;

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use futures_util::{Stream, StreamExt};
use syzygy_client::{Change, Client};
use syzygy_proto::BUS_NAME;
use tempfile::TempDir;
use zbus::Connection;
use zbus::fdo::RequestNameFlags;

/// How long a change may take to be announced: the watcher waits for 400 ms
/// of quiet, then the rescan, then the signal.
pub const ANNOUNCED_WITHIN: Duration = Duration::from_secs(10);

/// How long to listen for announcements that should not come.
pub const QUIET_FOR: Duration = Duration::from_millis(1500);

pub struct PrivateBus {
    child: Child,
    address: String,
    _dir: TempDir,
}

impl PrivateBus {
    pub fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("bus.conf");
        std::fs::write(
            &config,
            format!(
                r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path={}</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#,
                dir.path().join("socket").display()
            ),
        )
        .unwrap();

        let mut child = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon must be on PATH; run the tests inside `nix develop`");

        let mut address = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();

        Self {
            child,
            address: address.trim().to_owned(),
            _dir: dir,
        }
    }

    pub async fn connect(&self) -> Connection {
        zbus::connection::Builder::address(self.address.as_str())
            .unwrap()
            .build()
            .await
            .unwrap()
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Data directories laid out as cosmic-pim lays them out, empty until a test
/// fills them.
pub struct Data {
    dir: TempDir,
}

impl Data {
    pub fn new() -> Self {
        let data = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir_all(data.calendars()).unwrap();
        std::fs::create_dir_all(data.contacts()).unwrap();
        data
    }

    pub fn calendars(&self) -> PathBuf {
        self.dir.path().join("calendars")
    }

    pub fn contacts(&self) -> PathBuf {
        self.dir.path().join("contacts")
    }

    pub fn index(&self) -> PathBuf {
        self.dir.path().join("cache/index.sqlite")
    }

    /// Writes `text` to `relative` under the data directory, creating
    /// collection directories on the way.
    pub fn write(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.dir.path().join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    pub fn options(&self) -> syzygyd::Options {
        syzygyd::Options {
            calendars: self.calendars(),
            contacts: self.contacts(),
            index: self.index(),
            accounts: self.dir.path().join("config/accounts.toml"),
            secrets: self.dir.path().join("secrets"),
            providers: self.dir.path().join("config/providers"),
            // Never the developer's real keyring.
            keyring: false,
            timezone_check: Duration::from_secs(3600),
            // Tests ask for passes when they want them.
            sync_interval: Duration::from_secs(3600),
            sync_after_write: Duration::from_millis(200),
            follow_system: false,
            state: self.dir.path().join("state"),
            bridge_check: Duration::from_millis(200),
        }
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }
}

/// `syzygyd` serving a [`Data`] on a private bus, and a client beside it.
pub struct Harness {
    pub client: Client,
    pub data: Data,
    _service: syzygyd::Service,
    _server: Connection,
    bus: PrivateBus,
}

impl Harness {
    pub async fn start(data: Data) -> Self {
        Self::start_on(PrivateBus::start(), data).await
    }

    /// Starts the daemon on a bus a test has already put things on.
    pub async fn start_on(bus: PrivateBus, data: Data) -> Self {
        // The daemon's log, which nextest shows when a test fails.
        let _ = tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_env("SYZYGY_LOG")
                    .unwrap_or_else(|_| "syzygyd=debug".into()),
            )
            .with_test_writer()
            .try_init();
        let server = bus.connect().await;
        let service = syzygyd::serve(&server, data.options()).await.unwrap();
        server
            .request_name_with_flags(BUS_NAME, RequestNameFlags::DoNotQueue.into())
            .await
            .unwrap();
        let client = Client::with_connection(bus.connect().await).await.unwrap();
        Self {
            client,
            data,
            _service: service,
            _server: server,
            bus,
        }
    }

    /// Another connection to the bus the daemon is on.
    pub async fn connect(&self) -> Connection {
        self.bus.connect().await
    }
}

pub type Changes = Pin<Box<dyn Stream<Item = Change> + Send>>;

/// The next change that `wanted` accepts, skipping others.
pub async fn next_matching(changes: &mut Changes, wanted: impl Fn(&Change) -> bool) -> Change {
    let deadline = tokio::time::Instant::now() + ANNOUNCED_WITHIN;
    loop {
        let change = tokio::time::timeout_at(deadline, changes.next())
            .await
            .expect("no such change was announced in time")
            .expect("the change stream ended");
        if wanted(&change) {
            return change;
        }
    }
}

/// The next change, or a panic if none comes in time.
pub async fn next_change(changes: &mut Changes) -> Change {
    tokio::time::timeout(ANNOUNCED_WITHIN, changes.next())
        .await
        .expect("no change was announced in time")
        .expect("the change stream ended")
}

/// Asserts that nothing more is announced for a while.
pub async fn assert_quiet(changes: &mut Changes) {
    if let Ok(change) = tokio::time::timeout(QUIET_FOR, changes.next()).await {
        panic!("unexpected change: {change:?}");
    }
}
