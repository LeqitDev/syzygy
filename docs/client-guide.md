# Using syzygy from an app

This guide is for authors of apps, applets and tools that show or change the user's
calendars, tasks and contacts on COSMIC. It covers the Rust crate `syzygy-client`. Apps in
other languages speak the same contract over D-Bus, described in
[`dbus-api.md`](dbus-api.md).

## What syzygy gives you

`syzygyd` is one service on the session bus, `io.github.leqitdev.Syzygy`, that owns:

- **calendars and tasks:** events expanded into occurrences, series and overrides
  applied, and tasks with their status, dates and hierarchy;
- **contacts**, with search, and their birthdays and anniversaries by date;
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
- **Two levels.** Listings give small summaries: `Occurrence`, `TodoSummary`,
  `ContactSummary`. With the `model` feature, the client also reads and edits whole items
  field by field, as syzygy's own `Event`, `Todo` and `Contact`. An edit changes the lines
  of the fields it changed and leaves every other byte of the file as it was, including
  what those types don't carry.
- **Items travel as text.** Underneath, the bus carries each item as the whole file that
  holds it, byte for byte (iCalendar or vCard), with a **revision**, a hash of those
  bytes. Every write names the revision it was made from, and is refused if the file
  changed since. The `model` calls handle all of this for you; [Files and
  revisions](#files-and-revisions) is for apps that bring their own iCalendar or vCard
  handling.
- **Time.** Listings give times as `When`, as the user sees them:
  - `When::Date`: an all-day date;
  - `When::Zoned`: a moment, with the offset of the zone syzygyd reads dates in;
  - `When::Floating`: a wall-clock time that means the same wherever the viewer is.

  Whole items give `Time`, as the item stores it, with its own timezone: an event set
  in Athens stays in Athens when a user in Berlin edits it. `Client::local_timezone`
  gives the zone syzygyd reads dates in, for times the user means as local.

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
- **The `model` feature** adds reading and editing whole items. Underneath, it parses and
  patches them with cosmic-pim, which it builds, SQLite included. An applet that only
  shows listings can leave it out: listings, views and the file-level calls need none of
  it. cosmic-pim's types never appear in the API, so a new cosmic-pim doesn't break your
  app.
- **Tokio.** The client talks D-Bus through zbus built for tokio, so its calls must run
  inside a tokio runtime. A libcosmic app already has one. If something else in your
  app turns on zbus's default async-io backend too, zbus still uses tokio for its
  sockets and tasks. Every call's future is `Send`, so it can be spawned or handed to
  iced.
- **chrono** types (`NaiveDate`, `DateTime`) appear in the API, and `chrono_tz::Tz`,
  re-exported as `syzygy_client::Tz`, with the `model` feature.

Connect once, and clone the `Client` wherever it's needed; clones share the connection:

```rust
use syzygy_client::Client;

let client = Client::connect().await?;
```

`Client::with_connection` takes a `zbus::Connection` you already have, on any bus. That
suits tests that run a private bus, as syzygy's own tests do.

The repository has three runnable examples in `crates/syzygy-client/examples/`:
`agenda` (the week ahead, kept current), `watch` (every change as it happens) and `edit`
(create, edit, complete and remove a task, with the `model` feature):

```sh
cargo run -p syzygy-client --example agenda
cargo run -p syzygy-client --example watch
cargo run -p syzygy-client --features model --example edit
```

## Showing data: views

A view is a listing that keeps itself current. It's a stream: the first item is the
listing as it is now, and another follows after each change to what it covers, whoever
made it: your app, another one, a sync, or someone editing a file by hand.

```rust
use chrono::{Days, Local};
use futures_util::StreamExt;

let today = Local::now().date_naive();
let mut agenda = client.watch_agenda(today, today + Days::new(7), &[]).await?;
while let Some(listing) = agenda.next().await {
    let occurrences = listing?; // Arc<[Occurrence]>
    // Show them.
}
```

| View | Listing | Covers |
|---|---|---|
| `watch_agenda(from, to, calendars)` | `Occurrence` | the events in those calendars, and the timezone |
| `watch_todos(calendars)` | `TodoSummary` | the tasks in those calendars, and the timezone |
| `watch_contacts(books)` | `ContactSummary` | the cards in those address books |
| `watch_dates(from, to, books)` | `ContactDate` | the birthdays and anniversaries in those address books |
| `watch_collections()` | `Collection` | calendars and address books coming, going, or being renamed |

- **The agenda** comes in an agenda's order: by the day each occurrence starts on,
  all-day ones first within a day, then by start.
- Each view subscribes before its first read, so nothing that happens in between is
  missed.
- A burst of changes, such as a sync pass, gives one listing, not one per change.
- A listing is shared (`Arc<[T]>`), so it is cheap to pass around, as in an iced
  message. Keep the latest; there's no patching to do.
- A listing that fails, say while syzygyd restarts, comes as an `Err`, and the view goes
  on to the next change. The stream ends only if the bus connection does.
- To look at another range, drop the view and make a new one. With iced, a subscription
  keyed by the range does exactly that.

## Reading once

```rust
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
for occurrence in client.occurrences(today, today + Days::new(7), &[]).await? {
    if let When::Date(day) = occurrence.start {
        println!("{day}: {} (all day)", occurrence.summary);
    }
}

// Tasks in one calendar, and a contact search.
let todos = client.todos(&["personal"]).await?;
let found = client.search_contacts("ada", &[]).await?;

// Birthdays and anniversaries in the month ahead.
for date in client.dates(today, today + Days::new(30), &[]).await? {
    let years = date.years.map(|n| format!(", {n} years")).unwrap_or_default();
    println!("{}: {} ({:?}{years})", date.date, date.display_name, date.kind);
}
```

- **Occurrences** from `occurrences` come all-day first, then by start. That suits one
  day. For several, sort by `occurrence.start.date()` first, or use `watch_agenda`,
  which does.
- An occurrence of a series carries `recurrence_id`, the instance's original start,
  which the [recurring event calls](#recurring-events) take.
- `todos` returns unfinished tasks first, then by due date and priority.
- `contacts` includes groups (`is_group`); `search_contacts` leaves them out. A search
  matches names, nicknames, emails, phone numbers (also by their digits alone),
  organisations, categories, and the usernames and addresses of social and chat
  accounts, ignoring case and a leading `@`.
- `dates` gives each birthday (`DateKind::Birthday`) and anniversary
  (`DateKind::Anniversary`) on the day it falls in the range, by date, then name.
  `years` is the age turned or the years married, when the card gives the year. One on
  29 February falls on 28 February in a common year, as Slate shows birthdays.

## Editing

With the `model` feature, events, tasks and contacts are read whole and edited field by
field:

```rust
let todo = client.todo("personal", "plants").await?;

client
    .edit_todo("personal", "plants", |todo| {
        todo.summary = "Water the tomatoes".into();
        todo.priority = Some(1);
    })
    .await?;
```

- **An edit is a closure.** It gets the item as the file has it now and changes what it
  will. Only the fields it changed are written, over what the file holds then; every
  other line stays as it was.
- **Conflicts are handled for you.** If someone else changes the file between the read
  and the write, whether another app, a sync or an editor, the write is refused, the
  item is read again, and the closure runs again on what is there now. So a closure
  should set fields, not count on running once. After five refusals in a row the call
  gives up with `Error::Conflict`.
- **An edit that changes nothing writes nothing.**
- **An editor form** that holds a copy while the user works should set the fields the
  user changed, so a change someone else made meanwhile to another field survives:

  ```rust
  // `opened` is the event as the editor opened it, `form` what the user made of it.
  client
      .edit_event("personal", &uid, |event| {
          if form.summary != opened.summary {
              event.summary.clone_from(&form.summary);
          }
          if form.location != opened.location {
              event.location.clone_from(&form.location);
          }
      })
      .await?;
  ```

  Setting the whole value (`*event = form.clone()`) works too, but writes back every
  field as the form had it.

**Creating.** Build the item and hand it over. It gets a fresh UID, which the call
returns, in a file of its own:

```rust
use syzygy_client::{Event, Time, Todo};

let tz = client.local_timezone().await?;
let start = today.and_hms_opt(15, 0, 0).unwrap();
let mut dentist = Event::new(
    "Dentist",
    Time::Zoned(start, tz),
    Time::Zoned(start + chrono::Duration::hours(1), tz),
);
dentist.alarms = vec![chrono::Duration::minutes(-15)];
let uid = client.create_event("personal", &dentist).await?;

let uid = client.create_todo("personal", &Todo::new("Try syzygy")).await?;
```

**Beyond time and place.** An `Event` also has:

- `status`: `EventStatus::Tentative`, `Confirmed` or `Cancelled`, when the file says;
- `busy`: whether it makes its time busy (true unless the file says it leaves it free);
- `privacy`: `Privacy::Public`, `Private` or `Confidential`;
- `categories`, a `url`, and its own `color`, a CSS colour name such as `turquoise`;
- `conferences`: where to join it, each a `uri`, a `label` and its `features` (`audio`,
  `video`, `phone`, and so on). Google's Meet links (`X-GOOGLE-CONFERENCE`) read as one
  too.

```rust
use syzygy_client::{Conference, EventStatus};

let mut review = dentist.clone();
review.summary = "Design review".into();
review.status = Some(EventStatus::Tentative);
review.conferences = vec![Conference::video("https://meet.jit.si/review").with_label("Join")];
let uid = client.create_event("work", &review).await?;
```

They follow an edit's [scope](#recurring-events) like every other field.

**The calls:**

| | Read | Create | Edit | Remove |
|---|---|---|---|---|
| Events | `event`, `event_at` | `create_event` | `edit_event`, `edit_occurrence` | `remove_event`, `remove_occurrence` |
| Tasks | `todo` | `create_todo` | `edit_todo`, `set_todo_done` | `remove_todo` |
| Contacts | `contact` | `create_contact` | `edit_contact` | `remove_contact` |
| Groups | `group` | `create_group` | `edit_group` | `remove_contact` |

- `set_todo_done(calendar, uid, done)` marks a task done or reopens it. Status,
  completion time and percentage change together, since apps disagree about which one
  they read.
- A removal takes only the item. Its file goes too, unless other items share it.
- A feed subscription, or a directory the user can't write, is read-only
  (`Collection::read_only`). Writes to it are refused with `Error::ReadOnly`.

## Recurring events

`event(calendar, uid)` gives a whole series, as its first occurrence and its rule show
it. `event_at(&occurrence)` gives what one occurrence shows when opened: that instance,
with any edit made to it alone, and the series' rule in `repeat`.

A calendar app's "which occurrences?" choice is a `Scope`:

| The user wants to | Call |
|---|---|
| edit this occurrence | `edit_occurrence(&occurrence, Scope::This, …)` |
| edit this and all following | `edit_occurrence(&occurrence, Scope::ThisAndFollowing, …)` |
| edit all of them | `edit_occurrence(&occurrence, Scope::All, …)` |
| delete this occurrence | `remove_occurrence(&occurrence, Scope::This)` |
| delete this and all following | `remove_occurrence(&occurrence, Scope::ThisAndFollowing)` |
| delete the whole series | `remove_occurrence(&occurrence, Scope::All)` |
| undo an edit to one occurrence | `revert_occurrence(&occurrence)` |

```rust
use chrono::Duration;
use syzygy_client::{Scope, Time};

fn later(time: Time) -> Time {
    match time {
        Time::Zoned(at, zone) => Time::Zoned(at + Duration::hours(1), zone),
        Time::Floating(at) => Time::Floating(at + Duration::hours(1)),
        date => date,
    }
}

// This occurrence and every other one, an hour later.
client
    .edit_occurrence(&occurrence, Scope::All, |event| {
        event.start = later(event.start);
        event.end = later(event.end);
    })
    .await?;
```

- The closure gets the occurrence as `event_at` gives it, whatever the scope.
- **`This`** saves the edit as the instance's own. Changing `repeat` is refused with
  `InvalidArgument`: one instance can't repeat.
- **`ThisAndFollowing`** ends the series before the instance, starts a new one there
  with a UID of its own, and edits that. From the first instance, it edits the whole
  series.
- **`All`** edits the series. A changed field changes for every instance, and a changed
  time moves every instance by as much. Instances edited alone keep their own changes
  and move along. Excluded instances stay excluded.
- A one-off event is edited or removed whatever the scope.

## Contacts

A `Contact` has a name in parts, emails, phones and web addresses as `Labeled` entries
(value, `kinds` such as `home`, `work` or `cell`, and whether it's `preferred`), postal
addresses, organisation and departments, title, note, birthday (with or without the
year) and categories.

```rust
use syzygy_client::{Contact, Labeled};

let mut ada = Contact::new("Ada Lovelace");
ada.emails.push(Labeled::with_kinds("ada@example.org", &["work"]));
let uid = client.create_contact("personal", &ada).await?;

client
    .edit_contact("personal", &uid, |contact| {
        contact.phones.push(Labeled::with_kinds("+44 20 1234", &["cell"]));
    })
    .await?;
```

- An entry read from a card keeps its line's parameters when it goes back. An entry from
  a labelled group (Apple's `item1.EMAIL` with an `item1.X-ABLabel`) is changed in place,
  label and all. Removing one from the list leaves it on the card, as cosmic-pim does.
- **Social and chat accounts** are `socials` and `chats`, lists of `Profile`: a
  `service`, a `username` and a `uri`. Each needs a link, or a username and the service
  it is on.

  ```rust
  use syzygy_client::Profile;

  ada.socials.push(Profile::social("Discord", "ada_l"));
  ada.socials.push(Profile::social("Instagram", "ada").with_link("https://www.instagram.com/ada"));
  ada.chats.push(Profile::chat("Matrix", "matrix:u/ada:example.org"));
  ```

  `Profile::link()` gives the link, or builds one from the username for well-known
  services such as Instagram, Mastodon (`@ada@example.social`), GitHub or Bluesky.

  They are written as RFC 9554's `SOCIALPROFILE` and as `IMPP` on a vCard 4.0 card, and
  as Apple writes them on a 3.0 one, so other apps show them. An entry read from a card
  keeps its spelling. One Apple labelled in a group is changed in place when only its
  address changes; changed further or removed, its group goes, label and all.
- **An anniversary** is `anniversary`, a date with or without the year, like
  `birthday`.
- **Friend groups** are either kind of grouping vCard has: a **group** card (below),
  which lists its members and lives in one address book, as iCloud keeps them; or a
  **category** on each contact, a tag that works across address books, as Nextcloud
  shows its groups.
- **Groups** are cards of their own. `group(book, uid)` gives a `Group`, its name and its
  members' UIDs. `create_group` and `edit_group` make and change them. Members named some
  other way than by UID, such as by email address, aren't listed and are kept. `contact`
  refuses a group, and `group` a person, with `InvalidArgument`.
- **Photos** aren't part of `Contact`, since they can be large. `contact_photo` gives one
  as bytes or a URI (which it doesn't fetch), `set_contact_photo(book, uid, bytes,
  "image/jpeg")` sets one, and `remove_contact_photo` removes it.

## Staying current by hand

Views cover what most apps show. For anything else, `changes()` is one stream of
everything syzygyd announces. Subscribe **before** your first read, so nothing that
happens in between is missed:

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

## Files and revisions

Below the `model` calls is the level the bus itself works at. It's for apps that bring
their own iCalendar or vCard handling, and it needs no `model` feature.

```rust
// The file behind an item, and its revision.
let item = client.calendar_item("personal", "dentist").await?;
println!("{} bytes at revision {}", item.text.len(), item.revision);
```

- `calendar_item` and `contact_item` read an item's whole file. A series and the
  overrides of its instances always share one file, and some servers keep several tasks
  in one, so pick your item out by UID. A revision belongs to the file.
- Each occurrence, task and contact in a listing carries the `revision` of its file, so
  you can write right after listing. You still need the item's text, though.
- `put_calendar_item(calendar, uid, text, Some(&revision))` and `put_contact_item` write
  a whole file. `None` creates the item, and is refused with `Conflict` if the UID is
  already there. The text must hold the UID you name, and no other UIDs than those
  already sharing the file.
- `remove_calendar_item(calendar, uid, &revision)` and `remove_contact_item` remove an
  item.
- A write refused with `Error::Conflict` means the file changed since your revision: read
  again, make your edit again on what's there now, and retry. Nobody's change is
  overwritten unseen.
- For series there are `exclude_occurrence`, `truncate_series`, `split_series` and
  `delete_override`, which take an occurrence's `recurrence_id` and the file's revision.
  Moving a series with `put_calendar_item` means moving its overrides' RECURRENCE-IDs
  and its EXDATEs too; see [`dbus-api.md`](dbus-api.md#calendar1-events-and-date-ranges).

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
| `InvalidArgument` | A malformed argument, or one that doesn't fit, such as a group asked for as a contact |
| `InvalidData` | A stored file couldn't be read as what it should be |
| `ReadOnly` | The collection, item or account can't be changed here |
| `Conflict` | The file changed since your revision, or the UID to create exists: read again and retry. The `model` calls do this themselves, and give up after five tries |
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
