// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Creates a task, renames it, and removes it again, in the first calendar
//! that can be written to.
//!
//! ```sh
//! cargo run -p syzygy-client --features model --example edit
//! ```

use cosmic_pim_core::model::Todo;
use syzygy_client::{Client, CollectionKind, Error, ItemModel, new_todo};

#[tokio::main]
async fn main() -> Result<(), Error> {
    let client = Client::connect().await?;
    let Some(calendar) = client
        .collections()
        .await?
        .into_iter()
        .find(|c| c.kind == CollectionKind::Calendar && !c.read_only)
    else {
        println!("no calendar can be written to");
        return Ok(());
    };
    let calendar = calendar.id;

    // A new task, with a fresh UID, written as a file of its own. No
    // revision: it is created, and refused if the UID is already there.
    let mut todo = Todo::draft(&calendar);
    todo.summary = "Try syzygy".into();
    let uid = todo.uid.clone();
    client
        .put_calendar_item(&calendar, &uid, &new_todo(&todo), None)
        .await?;
    println!("created {uid} in {calendar}");

    let revision = rename(&client, &calendar, &uid, "Tried syzygy").await?;
    println!("renamed it");

    client
        .remove_calendar_item(&calendar, &uid, &revision)
        .await?;
    println!("removed it");
    Ok(())
}

/// Renames a task, and returns the file's new revision.
///
/// The write names the revision the task was read at. If anyone changed the
/// file in between, another app or a sync, it is refused with a conflict,
/// and the edit is made again on what is there now.
async fn rename(client: &Client, calendar: &str, uid: &str, to: &str) -> Result<String, Error> {
    let mut attempts = 3;
    loop {
        let item = client.calendar_item(calendar, uid).await?;
        let mut todo = item
            .todo(calendar, uid)
            .ok_or_else(|| Error::NotFound(format!("no task {uid}")))?;
        todo.summary = to.into();
        // Changes the SUMMARY line and leaves every other byte of the file,
        // including what cosmic-pim's model does not know, as it was.
        let text = item.with_todo(&todo);
        match client
            .put_calendar_item(calendar, uid, &text, Some(&item.revision))
            .await
        {
            Err(Error::Conflict(_)) if attempts > 1 => attempts -= 1,
            result => return result,
        }
    }
}
