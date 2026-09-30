// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 Markus Hamacher

//! Creates a task, renames it, marks it done, and removes it again, in the
//! first calendar that can be written to.
//!
//! ```sh
//! cargo run -p syzygy-client --features model --example edit
//! ```

use syzygy_client::{Client, CollectionKind, Error, Todo};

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

    // A new task, in a file of its own, with a fresh UID.
    let uid = client
        .create_todo(&calendar, &Todo::new("Try syzygy"))
        .await?;
    println!("created {uid} in {calendar}");

    // The closure gets the task as it is now. Only the fields it changes are
    // written, and every other line of the file stays as it was, including
    // what the client's types don't know. If another app or a sync changed
    // the file in between, the task is read again and the closure runs again.
    client
        .edit_todo(&calendar, &uid, |todo| {
            todo.summary = "Tried syzygy".into();
            todo.priority = Some(1);
        })
        .await?;
    println!(
        "renamed it: {}",
        client.todo(&calendar, &uid).await?.summary
    );

    client.set_todo_done(&calendar, &uid, true).await?;
    println!("marked it done");

    client.remove_todo(&calendar, &uid).await?;
    println!("removed it");
    Ok(())
}
