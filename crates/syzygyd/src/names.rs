// SPDX-License-Identifier: GPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Whether a name on the session bus has an owner, as it changes.

use futures_util::StreamExt;
use tokio::sync::watch;
use zbus::Connection;
use zbus::fdo::DBusProxy;
use zbus::names::BusName;

/// The name Slate's daemon owns; whoever holds it syncs and fires Slate's
/// reminders.
pub const SLATE_DAEMON: &str = "com.magnetaros.Slate.Reminders";

/// The name the Slate app owns while it runs. With no daemon beside it, the
/// app fires reminders itself.
pub const SLATE_APP: &str = "com.magnetaros.Slate";

/// Follows whether `name` has an owner. The receiver holds the answer once
/// this returns, and follows it from then on; if the bus cannot be asked, it
/// holds `false` and never changes.
pub async fn follow(connection: &Connection, name: &'static str) -> watch::Receiver<bool> {
    let (sender, receiver) = watch::channel(false);
    let watched = async {
        let dbus = DBusProxy::new(connection).await?;
        // Subscribed before asking, so no change falls in between.
        let changes = dbus
            .receive_name_owner_changed_with_args(&[(0, name)])
            .await?;
        let owned = dbus.name_has_owner(BusName::try_from(name)?).await?;
        zbus::Result::Ok((owned, changes))
    };
    match watched.await {
        Ok((owned, mut changes)) => {
            sender.send_replace(owned);
            tokio::spawn(async move {
                while let Some(change) = changes.next().await {
                    if let Ok(args) = change.args() {
                        sender.send_replace(args.new_owner.is_some());
                    }
                }
            });
        }
        Err(error) => {
            tracing::warn!(name, %error, "cannot tell whether a name is owned; taking it for unowned");
        }
    }
    receiver
}
