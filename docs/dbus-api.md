# syzygy on D-Bus

This is the contract `syzygyd` offers on the session bus, for a client in any language.
Rust apps can use `syzygy-client` instead, which wraps all of it in typed calls, and adds
field-by-field editing and listings that keep themselves current; see
[`client-guide.md`](client-guide.md).

The machine-readable interface description is
[`data/io.github.leqitdev.Syzygy.xml`](../data/io.github.leqitdev.Syzygy.xml). Packages
install it as `share/dbus-1/interfaces/io.github.leqitdev.Syzygy.xml`. A test checks it
against the running daemon, so it can't drift from what's served.

## Reaching it

| | |
|---|---|
| Bus | session |
| Name | `io.github.leqitdev.Syzygy` |
| Object | `/io/github/leqitdev/Syzygy`, which carries every interface |
| Interfaces | `io.github.leqitdev.Syzygy.` + `Collections1`, `Calendar1`, `Tasks1`, `Contacts1`, `Accounts1`, `Sync1`, `Reminders1` |
| Errors | `io.github.leqitdev.Syzygy.Error.` + a name below |

- **Activation.** The name is bus-activatable: the first call starts `syzygyd` through
  its systemd user unit. A client never has to check whether it runs.
- **Flatpak.** `--talk-name=io.github.leqitdev.Syzygy` is the only permission a sandboxed
  client needs. It doesn't need the calendar files, the keyring or the network.
- **Versioning.** The interfaces are versioned by their suffix. A breaking change gets a
  new name, served beside the old one. Until syzygy's first release they may still change
  under the same name.

## Conventions

- **Collections** are named by kind and id. The kind is `"calendar"` or
  `"address-book"`, and the id is the collection's directory name. A calendar and an
  address book may share an id, such as `personal`.
- **Items** are named by collection and UID. `Get` returns the file that holds the item,
  byte for byte, with its revision. A file may hold more than one component: an event
  always shares its file with the overrides of its instances, and some servers keep
  several tasks in one file. So pick your item out by UID.
- **Revisions** are 16 hex characters, a hash of the file's bytes. They're per file,
  and stable across restarts.
- **Writes are guarded.** Every write names the revision it was made against, as read
  from `Get` or a listing, and is refused with `Conflict` if the file has changed since.
  An empty revision creates the item, and is refused with `Conflict` if the UID is
  already there. The text of a `Put` must hold its UID, and no other UIDs than those
  already sharing its file.
- **Missing values** are empty strings (and `0` for a task's priority).
- **Times** are ISO 8601:
  - `2026-10-03`: a date, for all-day values;
  - `2026-10-01T09:00:00+02:00`: a zoned time, given in the zone of `Calendar1.Timezone`;
  - `2026-10-01T09:00:00`: a floating time, the same wall-clock time wherever the viewer
    is;
  - `2026-10-01T07:00:00Z`: a UTC instant, for recurrence ids, completion, sync and alarm
    times.
- **Date ranges** are local dates, from inclusive to exclusive.
- **Enums** are kebab-case strings:
  - `ItemKind` is `event`, `todo` or `contact`;
  - `TodoStatus` is `needs-action`, `in-process`, `completed` or `cancelled`;
  - `AuthKind` is `password` or `oauth`;
  - `ConflictKind` is `both-edited`, `deleted-on-server` or `deleted-here`.
- **Collection filters.** Listing calls take a list of collection ids; an empty list
  means all of them.

## Interfaces

Signatures are D-Bus type strings. The struct types are spelled out in [Structs](#structs).

### Collections1: calendars, address books, and changes

| Method | In | Out | |
|---|---|---|---|
| `List` | | `a(ssssbsb)` [Collection](#collection) | Every calendar and address book, calendars first, each kind by name |
| `Create` | `s kind, s name, s color` | `s id` | A local collection. `color` is `#rrggbb`, or empty for the default |
| `Subscribe` | `s name, s url, s color` | `s id` | Subscribes to an ICS feed (`https`, `http`, `webcal`) as a read-only calendar |
| `Update` | `s kind, s id, s name, s color` | | Renames, and recolors unless `color` is empty |
| `Delete` | `s kind, s id` | | Deletes a local collection or a feed, with its contents. A synced one is refused |

| Signal | Args | |
|---|---|---|
| `Changed` | | A collection appeared, went, or changed its name, color or writability: `List` again |
| `ItemsChanged` | `s kind, s collection, a(ss) added, a(ss) modified, a(ss) removed` | Items in one collection changed, whoever changed them: a client, a sync, another app or an editor. Each entry is an [ItemRef](#itemref). An item that shares a file with a changed one counts as modified |

### Calendar1: events, and date ranges

| Method | In | Out | |
|---|---|---|---|
| `Occurrences` | `s from, s to, as calendars` | `a(sssbsssss)` [Occurrence](#occurrence) | Every occurrence overlapping the range, series expanded and overrides applied. All-day first, then by start |
| `Get` | `s calendar, s uid` | `(ss)` [Item](#item) | The file holding the event or task |
| `Put` | `s calendar, s uid, s text, s if_revision` | `s revision` | Writes an iCalendar document as the item's file |
| `Remove` | `s calendar, s uid, s if_revision` | | Removes the event or task, and its file unless others share it |
| `ExcludeOccurrence` | `s calendar, s uid, s recurrence_id, s if_revision` | `s revision` | "Delete this one": removes one instance of a series |
| `TruncateSeries` | same | `s revision` | "Delete this and all following". Empty if that was the first instance and the event is gone |
| `SplitSeries` | same | `s new_uid, s revision` | "Edit this and all following": the series ends before the instance, and a new one with `new_uid` carries on from it. `new_uid` is empty if that was the first instance: edit the whole series |
| `DeleteOverride` | same | `s revision` | Drops an instance's override, so the series' own instance shows again |

`recurrence_id` is an occurrence's `recurrence_id` as `Occurrences` gave it.

**Moving a series is yours to do in full.** A `Put` that moves a series' `DTSTART` must
move each override's `RECURRENCE-ID` and each `EXDATE` by the same amount. Both name
instances by their original start, so left behind, an override stands beside an instance
that no longer exists, and an excluded instance comes back. An override is keyed by its
`RECURRENCE-ID`, so remove every old one before writing any moved one: moved by exactly
one interval, an override lands on its neighbour's. `syzygy-client` does all of this in
`edit_event` and `edit_occurrence`.

| Property | Type | |
|---|---|---|
| `Timezone` | `s` | The IANA zone local dates are read in, such as `Europe/Berlin`. When it changes (announced by `PropertiesChanged`), fetch occurrences again |

### Tasks1: tasks

| Method | In | Out | |
|---|---|---|---|
| `List` | `as calendars` | `a(sssssssyysass)` [TodoSummary](#todosummary) | Every task, unfinished first, then by due date and priority |
| `Get`, `Put`, `Remove` | as in `Calendar1` | | The same calls; tasks live in calendars |

### Contacts1: contacts

| Method | In | Out | |
|---|---|---|---|
| `List` | `as books` | `a(ssssasasbs)` [ContactSummary](#contactsummary) | Every contact, groups included, by name |
| `Search` | `s needle, as books` | `a(ssssasasbs)` | Contacts, not groups, whose name, nickname, email, phone number, organisation, category, or social or chat username or address contains `needle`, ignoring case and a leading `@`. Phone numbers also match on their digits alone |
| `Dates` | `s from, s to, as books` | `a(sssssi)` [ContactDate](#contactdate) | The birthdays and anniversaries that fall on the dates `from` up to, not including, `to`, by date, then name. The range is limited as in `Calendar1.Occurrences` |
| `Get` | `s book, s uid` | `(ss)` [Item](#item) | The file holding the card |
| `Put` | `s book, s uid, s text, s if_revision` | `s revision` | Writes vCard text as the card's file |
| `Remove` | `s book, s uid, s if_revision` | | Removes the card, and its file unless others share it |

### Accounts1: where collections sync from

| Method | In | Out | |
|---|---|---|---|
| `List` | | `a(ssssssbs)` [Account](#account) | Every account, enabled or not |
| `Providers` | | `a(sssbs)` [Provider](#provider) | The services an account can be made for |
| `AddPassword` | `s provider, s display_name, s url, s username, s password` | `s id` | Adds a CalDAV/CardDAV account (see below) |
| `SetPassword` | `s id, s password` | | Replaces an account's password |
| `SetEnabled` | `s id, b enabled` | | Turns syncing it on or off |
| `Remove` | `s id, b keep_copies` | | Removes the account and forgets its secret. Its collections are kept as local ones, or deleted. The server is not touched |

`AddPassword`:
- With a `provider`, the provider's manifest supplies the URL. Without one, discovery
  starts at `url`.
- Unless another program owns sync, the account is synced before the call answers, and
  one that can't be reached or signed in to is not kept.
- The password goes to the keyring, or cosmic-pim's encrypted fallback, and never leaves
  the daemon again.

Accounts made in COSMIC Accounts carry its bus name in `managed_by`. They're changed and
removed there, and these calls refuse them with `ReadOnly`.

| Signal | Args | |
|---|---|---|
| `Changed` | | An account was added, removed or changed |

### Sync1: sync passes and conflicts

| Method | In | Out | |
|---|---|---|---|
| `Sync` | `s account` | `a(sssuuuuuuss)` [AccountStatus](#accountstatus) | Syncs one account, or every enabled one when empty, and answers when the pass is over. A running pass is waited for, not doubled |
| `Status` | | `a(sssuuuuuuss)` | How each account's last pass went |
| `Conflicts` | | `a(ssssss)` [Conflict](#conflict) | Resources both sides changed, waiting for a decision |
| `KeepLocal` | `s kind, s collection, s href, s merged` | | Settles a conflict for this device's side, or for `merged` if not empty |
| `TakeRemote` | `s kind, s collection, s href` | | Settles a conflict for the server's side |

| Signal | Args | |
|---|---|---|
| `Finished` | `a(sssuuuuuuss) statuses` | A pass ended |

| Property | Type | |
|---|---|---|
| `Owner` | `s` | Who runs sync passes: `io.github.leqitdev.Syzygy`, or Slate's daemon while it runs, which syzygyd then defers to and forwards `Sync` to |
| `Syncing` | `b` | Whether a pass is running |

### Reminders1: alarms as notifications

| Method | In | Out | |
|---|---|---|---|
| `Upcoming` | `u hours` | `a(sssssssss)` [Reminder](#reminder) | Reminders due in the next `hours` (a week at most), soonest first. Snoozed ones at their new time; fired and dismissed ones left out |
| `Snooze` | `s id, u seconds` | | Has a reminder, fired or still coming, go off `seconds` from now instead |
| `Dismiss` | `s id` | | Has a reminder, fired or still coming, not go off again |

| Signal | Args | |
|---|---|---|
| `Fired` | `(sssssssss) reminder` | A reminder went off. Several missed while away are shown as one notification, and each is still announced here |
| `Activated` | `(sssssssss) reminder` | Someone clicked the notification: an app showing calendars may open the event or task |

| Property | Type | |
|---|---|---|
| `Active` | `b` | Whether syzygyd fires reminders. It doesn't while Slate runs, which fires its own |

The `Timezone`, `Owner`, `Syncing` and `Active` properties announce changes through
`org.freedesktop.DBus.Properties.PropertiesChanged`.

## Structs

Each struct is a plain D-Bus struct of its fields, in this order.

### Collection

`(ssssbsb)`: `kind`, `id`, `name`, `color` (`#rrggbb`), `read_only` (writes are refused:
a feed, or a directory the user can't write), `account` (the account it syncs with, or
empty), `feed` (an ICS subscription).

### ItemRef

`(ss)`: `kind` (`event`, `todo`, `contact`), `uid`.

### Occurrence

`(sssbsssss)`:
- `calendar`, `uid`;
- `recurrence_id`: for an instance of a series, its original start in UTC, or empty;
- `all_day`;
- `start`, `end`: dates for all-day occurrences, zoned times otherwise. `end` is
  exclusive, so an all-day event on 3 October ends on the 4th;
- `summary`, `location`;
- `revision`: the revision of the file holding the event.

### TodoSummary

`(sssssssyysass)`:
- `calendar`, `uid`, `summary`;
- `status`;
- `start`, `due`: a date, zoned time or floating time, or empty;
- `completed`: UTC, or empty;
- `priority`: 1 highest to 9 lowest, 0 for none;
- `percent_complete`;
- `parent`: the UID of the task this one is a subtask of, or empty;
- `categories`: sorted, each once;
- `revision`.

### ContactSummary

`(ssssasasbs)`: `book`, `uid`, `display_name`, `organisation`, `emails`, `phones` (as
written), `is_group`, `revision`.

### ContactDate

`(sssssi)`:
- `book`, `uid`, `display_name`, as in [ContactSummary](#contactsummary);
- `kind`: `birthday` or `anniversary`. Anniversaries are read from `ANNIVERSARY`,
  `X-ANNIVERSARY`, `X-EVOLUTION-ANNIVERSARY`, or Apple's `X-ABDATE` labelled as one;
- `date`: the day it falls on in the range. One on 29 February falls on 28 February in a
  common year;
- `years`: the age turned or the years since the wedding, or -1 when the card gives no
  year.

### Item

`(ss)`: `text` (the whole file), `revision`.

### Account

`(ssssssbs)`:
- `id`, `display_name`;
- `provider`, or empty;
- `url`, where discovery starts;
- `username`;
- `auth`;
- `enabled`;
- `managed_by`: the bus name of the service that owns it, or empty.

### Provider

`(sssbs)`:
- `id`, `name`, `auth`;
- `usable`: an OAuth provider needs a client id configured first;
- `hint`: what a sign-in dialog should say, or empty.

### AccountStatus

`(sssuuuuuuss)`:
- `account`;
- `last_sync`: UTC, or empty;
- `synced_by`: the bus name that ran the pass;
- the counts `fetched`, `deleted`, `pushed`, `failed`, `conflicts` and `held`;
- `error`: why the account failed before reaching any collection, or empty;
- `contacts_error`: why its address books were not reached, or empty.

The counts are known only for passes syzygyd ran itself.

### Conflict

`(ssssss)`:
- `kind`, `collection`;
- `href`: the resource on the server, which names the conflict;
- `conflict`: a `ConflictKind`;
- `local`, `remote`: each side's text, empty for a deletion.

### Reminder

`(sssssssss)`:
- `id`: stable while the alarm, occurrence and time don't change; for `Snooze` and
  `Dismiss`;
- `kind`: `event` or `todo`;
- `calendar`, `uid`;
- `recurrence_id`: UTC, or empty;
- `summary`, `location`;
- `starts`: when the event starts or the task is due;
- `fires_at`: UTC.

## Errors

| Name (after `io.github.leqitdev.Syzygy.Error.`) | When |
|---|---|
| `NotFound` | No collection or item by that name |
| `InvalidArgument` | A malformed argument, such as a date that isn't one |
| `InvalidData` | The stored data can't be read as what it should be, such as a file that isn't UTF-8 |
| `ReadOnly` | The collection or item can't be written: a feed, a read-only directory, an account COSMIC Accounts manages |
| `Conflict` | The file changed since the revision the write named, or the UID to create is already there |
| `Failed` | Anything else: the store couldn't be read or written, a sync couldn't reach its server |

Each carries one argument, an English message for logs and developers. Word what you
show users yourself.

## From the shell

`busctl` and `gdbus` can call syzygyd directly, which helps when exploring or debugging:

```sh
S="io.github.leqitdev.Syzygy /io/github/leqitdev/Syzygy io.github.leqitdev.Syzygy"

busctl --user call $S.Collections1 List
# a(ssssbsb) 2 "calendar" "personal" "Personal" "#3584e4" false "" false "address-book" "personal" "Contacts" "#2d7dd2" false "" false

busctl --user --json=pretty call $S.Calendar1 Occurrences ssas 2026-10-01 2026-10-04 0

busctl --user call $S.Calendar1 Get ss personal dentist
# ss "BEGIN:VCALENDAR\r\nVERSION:2.0\r\n…END:VCALENDAR\r\n" "7d8de256e0ed126c"

busctl --user get-property $S.Calendar1 Timezone
# s "Europe/Berlin"

# Create a task (empty revision), from a file.
busctl --user call $S.Tasks1 Put ssss personal taxes "$(cat taxes.ics)" ""
# s "b00157746b5f9ccb"

# Watch what changes.
gdbus monitor --session --dest io.github.leqitdev.Syzygy --object-path /io/github/leqitdev/Syzygy
# /io/github/leqitdev/Syzygy: io.github.leqitdev.Syzygy.Collections1.ItemsChanged ('calendar', 'personal', [('todo', 'taxes')], @a(ss) [], @a(ss) [])
```

`gdbus call` shows an error's name, where `busctl` shows only its message:

```sh
gdbus call --session --dest io.github.leqitdev.Syzygy --object-path /io/github/leqitdev/Syzygy \
  --method io.github.leqitdev.Syzygy.Calendar1.Get personal nope
# Error: GDBus.Error:io.github.leqitdev.Syzygy.Error.NotFound: no item nope in personal
```

`$(cat …)` drops the file's last newline. `syzygyctl put` reads the text from stdin and
writes it byte for byte.

## Bindings

Generate bindings from the XML with the usual tools: `gdbus-codegen` for GLib,
`qdbusxml2cpp` for Qt, `zbus-xmlgen` for Rust (though `syzygy-proto` already has zbus
proxies, and `syzygy-client` typed calls). Libraries that introspect at run time, such
as Python's `dbus-fast`, need nothing but the name and path.
