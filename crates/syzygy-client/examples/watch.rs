// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Everything syzygyd announces, as it happens, whoever made the change.
//!
//! ```sh
//! cargo run -p syzygy-client --example watch
//! ```

use futures_util::StreamExt;
use syzygy_client::{Change, Client, Error, ItemRef};

#[tokio::main]
async fn main() -> Result<(), Error> {
    let client = Client::connect().await?;
    let mut changes = client.changes().await?;
    while let Some(change) = changes.next().await {
        match change {
            Change::Items {
                kind,
                collection,
                added,
                modified,
                removed,
            } => {
                println!("{kind:?} {collection}:");
                for (what, items) in [
                    ("added", added),
                    ("modified", modified),
                    ("removed", removed),
                ] {
                    for ItemRef { kind, uid } in items {
                        println!("  {what} {kind:?} {uid}");
                    }
                }
            }
            Change::Collections => println!("collections changed; list them again"),
            Change::Timezone(zone) => println!("dates are now read in {zone}"),
            Change::Accounts => println!("accounts changed"),
            Change::Synced(statuses) => println!("a sync pass ended: {statuses:?}"),
            Change::SyncOwner(owner) => println!("{owner} syncs now"),
            Change::ReminderFired(reminder) => println!("reminder: {}", reminder.summary),
            Change::ReminderActivated(reminder) => {
                println!("open {} in {}", reminder.uid, reminder.calendar);
            }
        }
    }
    Ok(())
}
