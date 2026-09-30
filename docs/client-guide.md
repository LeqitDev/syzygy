# Using syzygy from an app

This guide is for authors of apps, applets and tools that show or change the user's
calendars, tasks and contacts on COSMIC. It covers the Rust crate `syzygy-client`. Apps in
other languages speak the same contract over D-Bus, described in
[`dbus-api.md`](dbus-api.md).

## What syzygy gives you

`syzygyd` is one service on the session bus, `io.github.leqitdev.Syzygy`, that owns:

- **calendars and tasks:** events expanded into occurrences, series and overrides
  applied, and tasks with their status, dates and hierarchy;
- **contacts**, with search;
- **accounts** on CalDAV and CardDAV servers, synced in the background, with their
  passwords and tokens kept inside the daemon;
- **reminders**, fired as desktop notifications;
- **change announcements** for all of it, whoever made the change: your app, another
  one, a sync, or someone editing a file by hand.

You don't start it. The first call through the bus starts it, and the desktop session
starts it at login so syncing and reminders run with no app open.

The data stays where cosmic-pim keeps it: `.ics` and `.vcf` files under
`~/.local/share/calendars` and `~/.local/share/contacts`. Slate, Circle and khal see
the same data, and your app sees their changes.

**Flatpak.** A sandboxed app needs `--talk-name=io.github.leqitdev.Syzygy` and nothing
else: no filesystem access, keyring or network for its calendar data.

## Concepts

- **Collections** are calendars and address books. A collection is named by its kind
  (`CollectionKind::Calendar` or `CollectionKind::AddressBook`) and its id, the name of
  its directory. A calendar and an address book may share an id. A calendar can hold
  events, tasks, or both.
- **Items** are events, tasks and contacts, named by the collection they live in and
  their UID.
- **Items travel as text.** Reading an item gives you the whole file that holds it,
  byte for byte (iCalendar or vCard), with a **revision**, a hash of those bytes. You
  write an item by sending the whole new text with the revision you read. There's no
  field-by-field wire model to lose what it doesn't know about. The `model` feature
  parses and edits the text with cosmic-pim's own model, keeping the rest intact.
- **One file, several items.** A series and the overrides of its instances always share
  one file, and some servers keep several tasks in one. So you pick your item out by
  UID, and a revision belongs to the file.
- **Time.** Listings give times as `When`:
  - `When::Date`: an all-day date;
  - `When::Zoned`: a moment, with the offset of the zone syzygyd reads dates in;
  - `When::Floating`: a wall-clock time that means the same wherever the viewer is.

  Date ranges are local dates, `from` inclusive, `to` exclusive.
- **Filters.** Calls that take a list of collection ids read all collections when the
  list is empty.

## Setting up

`syzygy-client` isn't on crates.io yet. Depend on it from the repository, or from a
checkout:

```toml
[dependencies]
syzygy-client = { git = "<repository>", features = ["model"] }
# or: syzygy-client = { path = "../syzygy/crates/syzygy-client", features = ["model"] }
chrono = "0.4"
futures-util = "0.3"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

- **Rust 1.98.1 or newer** (edition 2024), like cosmic-pim.
- **The `model` feature** is optional. It pulls in `cosmic-pim-core` 2 from crates.io to
  parse and edit items with cosmic-pim's model types. Without it you get the item text
  and bring your own iCalendar and vCard handling. For its model types (`Todo`, `Event`,
  `Contact`), depend on `cosmic-pim-core = "2"` yourself.
- **Tokio.** The client talks D-Bus through zbus built for tokio, so its calls must run
  inside a tokio runtime. A libcosmic app already has one. If something else in your
  app turns on zbus's default async-io backend too, zbus still uses tokio for its
  sockets and tasks.
- **chrono** types (`NaiveDate`, `DateTime`) appear in the API.

Connect once, and clone the `Client` wherever it's needed; clones share the connection:

```rust
use syzygy_client::Client;

let client = Client::connect().await?;
```

`Client::with_connection` takes a `zbus::Connection` you already have, on any bus. That
suits tests that run a private bus, as syzygy's own tests do.

The repository has three runnable examples in `crates/syzygy-client/examples/`:
`agenda` (the week ahead), `watch` (every change as it happens) and `edit` (create,
rename and remove a task, with the `model` feature):

```sh
cargo run -p syzygy-client --example agenda
cargo run -p syzygy-client --example watch
cargo run -p syzygy-client --features model --example edit
```

## Reading

```rust
use chrono::{Days, Local};
use syzygy_client::{CollectionKind, When};

// Calendars first, then address books, each sorted by name.
for collection in client.collections().await? {
    let kind = match collection.kind {
        CollectionKind::Calendar => "calendar",
        CollectionKind::AddressBook => "address book",
    };
    println!("{kind} {} ({}), {}", collection.name, collection.id, collection.color);
}

// Occurrences in the week ahead, in every calendar.
let today = Local::now().date_naive();
for occurrence in client.occurrences(today, today + Days::new(7), &[]).await? {
    if let When::Date(day) = occurrence.start {
        println!("{day}: {} (all day)", occurrence.summary);
    }
}

// Open tasks in one calendar.
for todo in client.todos(&["personal"]).await? {
    println!("{} due {:?}", todo.summary, todo.due);
}

// Contacts: all of them, or a search.
let found = client.search_contacts("ada", &[]).await?;

// The file behind an item, and its revision.
let item = client.calendar_item("personal", "dentist").await?;
println!("{} bytes at revision {}", item.text.len(), item.revision);
```

- **Occurrences** come sorted all-day first, then by start. That suits one day's view.
  For several days, sort by day yourself; a stable sort keeps all-day ones first within
  each day. The `agenda` example does this.
- An occurrence of a series carries `recurrence_id`, the instance's original start, which
  the [series calls](#recurring-events) take.
- Each occurrence, task and contact carries the `revision` of its file, so you can write
  right after listing without a `calendar_item` round trip. You still need the item's
  text, though.
- `todos` returns unfinished tasks first, then by due date and priority.
- `contacts` includes groups (`is_group`); `search_contacts` leaves them out.

## Staying current

`changes()` is one stream of everything syzygyd announces. Subscribe **before** your
first read, so nothing that happens in between is missed:

```rust
use futures_util::StreamExt;
use syzygy_client::Change;

let mut changes = client.changes().await?;
// ...then read what you show...
while let Some(change) = changes.next().await {
    match change {
        Change::Items { kind, collection, added, modified, removed } => {
            // Re-read these items, or the whole collection's listing.
        }
        Change::Collections => { /* list collections again */ }
        Change::Timezone(_) => { /* re-fetch occurrences: local dates moved */ }
        Change::Accounts => { /* list accounts again */ }
        Change::Synced(statuses) => { /* a pass ended; show its outcome */ }
        Change::SyncOwner(owner) => { /* who syncs now */ }
        Change::ReminderFired(reminder) => {}
        Change::ReminderActivated(reminder) => { /* the user clicked it: open it */ }
    }
}
```

- `Items` names the collection and the UIDs added, modified and removed, whoever changed
  them. An item that shares a file with a changed one is reported as modified too.
- Your own writes are announced like anyone else's, **once**. The simplest correct app
  re-reads on the announcement rather than patching its own state after a write.
- Changes of one kind arrive in the order they happened, but kinds aren't ordered
  against each other. For example, the `Items` a sync pass brought can arrive before its
  `Synced`.

## Writing

Every write names the revision of the file it was made from, and syzygyd refuses it with
`Error::Conflict` if the file has changed since. Then read again, make your edit again
on what's there now, and retry. Nobody's change is overwritten unseen, whether it came
from another app, a sync, or an editor.

**Editing with the `model` feature.** `ItemModel` parses an `Item` and writes an edit
back through cosmic-pim's patchers. They change the lines the model covers and leave
every other byte of the file alone: vendor properties, parameters, components it
doesn't know.

```rust
use syzygy_client::{Client, Error, ItemModel};

/// Renames a task, and returns the file's new revision.
async fn rename(client: &Client, calendar: &str, uid: &str, to: &str) -> Result<String, Error> {
    let mut attempts = 3;
    loop {
        let item = client.calendar_item(calendar, uid).await?;
        let mut todo = item
            .todo(calendar, uid)
            .ok_or_else(|| Error::NotFound(format!("no task {uid}")))?;
        todo.summary = to.into();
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
```

`ItemModel` has `events` (the event and its overrides), `todo` and `contact` to read,
and `with_event`, `with_todo` and `with_contact` to write.

**Creating.** Build the item with cosmic-pim's `draft` constructors, which give it a
fresh UID. Turn it into a file's text with `new_event`, `new_todo` or `new_contact`,
and put it with no revision. A create is refused with `Conflict` if the UID is
already there.

```rust
use cosmic_pim_core::model::Todo;
use syzygy_client::new_todo;

let mut todo = Todo::draft("personal");
todo.summary = "Try syzygy".into();
let revision = client
    .put_calendar_item("personal", &todo.uid, &new_todo(&todo), None)
    .await?;
```

**Without the model**, send any iCalendar or vCard text you make yourself. It must hold
the UID you name, and no other UIDs than those already sharing the file.

**Removing** also takes the revision: `remove_calendar_item(calendar, uid, &revision)`
and `remove_contact_item(book, uid, &revision)`. Only the item goes. Its file goes too
unless other items share it.

Tasks live in calendars and use the same calls as events. Contacts use
`put_contact_item` and `remove_contact_item`.

A feed subscription, or a directory the user can't write, is read-only
(`Collection::read_only`). Writes to it are refused with `Error::ReadOnly`.

## Recurring events

A calendar app's three "which occurrences?" choices map to calls that take the
occurrence's `recurrence_id` and the file's revision:

| The user wants to | Call | Returns |
|---|---|---|
| delete this occurrence | `exclude_occurrence` | the new revision |
| delete this and all following | `truncate_series` | the new revision, or `None` if it was the first occurrence and the whole event is gone |
| edit this and all following | `split_series` | the UID of a new series starting at this occurrence, or `None` if it was the first: edit the whole series. Read the new series with `calendar_item`, edit it, and put it |
| undo an edit to one occurrence | `delete_override` | the new revision |

```rust
use syzygy_client::Occurrence;

async fn delete_this_one(client: &Client, occurrence: &Occurrence) -> Result<(), Error> {
    if let Some(instance) = occurrence.recurrence_id {
        client
            .exclude_occurrence(&occurrence.calendar, &occurrence.uid, instance, &occurrence.revision)
            .await?;
    }
    Ok(())
}
```

To edit one occurrence alone, add or change its override in the file, with
`ItemModel::events` and `with_event`, and put it like any edit.

## Collections

```rust
use syzygy_client::CollectionKind;

let id = client
    .create_collection(CollectionKind::Calendar, "Garden", Some("#2ec27e"))
    .await?;
client
    .update_collection(CollectionKind::Calendar, &id, "Allotment", None)
    .await?;
let holidays = client
    .subscribe("Holidays", "https://example.org/holidays.ics", None)
    .await?;
client.delete_collection(CollectionKind::Calendar, &id).await?;
```

- A subscription is a read-only calendar, fetched once when made and then with sync
  passes when it's due.
- `delete_collection` deletes a local collection, or a subscription, with everything in
  it. It refuses one that syncs with an account: remove the account, or the collection
  on the server.

## Accounts and sync

Most apps only read what syncs. A settings app can manage accounts:

```rust
// Server accounts with a password (usually an app password).
let providers = client.providers().await?;
let id = client
    .add_password_account(Some("fastmail"), None, None, "ada@example.org", "app-password")
    .await?;
```

- `add_password_account` takes a provider id from `providers()`, whose manifest knows
  the server, or a `url` to discover from.
- Unless another program owns sync, the account is synced before the call returns, and
  refused with `Error::Failed` if that fails.
- The password stays in syzygyd, in the keyring or cosmic-pim's encrypted fallback.
  No client can read it back.
- Accounts the user added in COSMIC Accounts (Google, for instance) show up by
  themselves, with `managed_by` naming COSMIC Accounts. They're changed and removed
  there, and syzygy refuses to with `Error::ReadOnly`.
- `set_account_password`, `set_account_enabled` and `remove_account(id, keep_copies)`
  do what they say. `keep_copies` keeps the account's collections as local ones.

Sync runs by itself: on a timer, after writes that need uploading, when the network comes
back, and on resume. `sync(None)` asks for a pass now and returns how it went.
`sync_status()` tells how each account's last pass went.

`sync_owner()` names who runs the passes. While Slate's own daemon runs, syzygyd defers
to it, and `sync` is passed on to it. The owner changes are announced as
`Change::SyncOwner`.

When both sides changed the same item, the pass holds it as a conflict instead of
choosing. `conflicts()` lists them with both texts. Settle each with `take_remote`, or
with `keep_local`, optionally with a merged text of your own.

## Reminders

syzygyd fires the alarms of events and tasks as desktop notifications, with Open and
Snooze buttons. It doesn't while Slate runs, which fires its own; `reminders_active()`
says whether syzygyd does.

- A calendar app should listen for `Change::ReminderActivated`. The user clicked the
  notification, so open the event or task it names.
- `upcoming_reminders(hours)` lists what's coming, up to a week ahead, including
  snoozed ones at their new time.
- `snooze_reminder(id, duration)` and `dismiss_reminder(id)` work on any reminder that
  listing gives, fired or still coming.

## Errors

Every call returns `syzygy_client::Error`:

| Variant | Means |
|---|---|
| `ZBus` | The bus failed, or syzygyd couldn't be started |
| `NotFound` | No such collection, item, account or reminder |
| `InvalidArgument` | A malformed argument |
| `InvalidData` | A stored file couldn't be read as what it should be |
| `ReadOnly` | The collection, item or account can't be changed here |
| `Conflict` | The file changed since your revision, or the UID to create exists: read again and retry |
| `Failed` | Anything else, such as a store that couldn't be written or a server that couldn't be reached |

The messages are English, for logs and developers. Word what you show users yourself.

## Tools

`syzygyctl` is a small client of its own, useful while developing:

- `syzygyctl watch` prints every change;
- `syzygyctl item calendar personal <uid>` prints a file with its revision;
- `syzygyctl put` writes one from stdin;
- `agenda`, `todos`, `contacts`, `accounts`, `reminders` and more list things.

`busctl --user introspect io.github.leqitdev.Syzygy /io/github/leqitdev/Syzygy` shows
the raw interfaces.
