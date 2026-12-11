# syzygy: a shared PIM service for COSMIC, built on cosmic-pim

*Design note and phased plan. It supersedes `cosmic-pim-design-note.md` on the
`phase-*` branches, which describes the earlier, EDS-compatible line.*

## Summary

syzygy is one process that owns the user's calendars, tasks and contacts on COSMIC.
Every app, applet and sandboxed client reaches them through it: over D-Bus, or through
the Rust client crate. That is the role Evolution Data Server plays on GNOME and Akonadi
on KDE. syzygy speaks neither protocol; its interfaces are its own.

It is built on [cosmic-pim](https://github.com/Magnetar-OS/cosmic-pim) (MPL-2.0), the
library substrate under the Slate, Circle and Envelope apps. cosmic-pim provides:

- iCalendar and vCard handling (via calcard);
- recurrence (via rrule);
- vdir storage with a SQLite index;
- CalDAV and CardDAV sync;
- accounts, keyring credentials and OAuth2.

What it deliberately leaves out is the service. Its docs say "Cross-app queries need no
daemon" (00-suite.md): each app links the library and reads the files itself. syzygy is
that missing service:

- **One bus name instead of filesystem and keyring access.** A Flatpak app, the COSMIC
  time applet, a launcher plugin or a client in another language needs only `--talk-name`.
  cosmic-pim does not address sandboxing at all.
- **Per-item change signals.** cosmic-pim's watcher reports only that something changed
  under a root.
- **Cached tasks and contacts.** cosmic-pim re-reads and re-parses every `.ics` and `.vcf`
  on each `todos()` or `contacts()` call.
- **Every write goes through `save_and_queue`,** with the save and its writeback entry
  made under one collection lock. The apps still use the two-step form, which leaves a
  gap a concurrent pull can clobber.
- **One sync scheduler with a lock across the whole pass, one credential holder, and one
  reminder engine.** Today Circle, Slate and slate-daemon can each run a sync pass against
  the same collections.

COSMIC is the only target desktop.

## Non-goals

- **Mail.** Envelope owns it, and `cosmic-pim-sync` is built without its `mail` feature.
- **EDS or Akonadi wire compatibility.** GNOME and KDE clients are not targets.
- **A second storage format.** The files cosmic-pim writes are the data; syzygy adds no
  database of its own that could disagree with them.

## Decisions

1. **cosmic-pim is a git submodule** at `external/cosmic-pim`, pinned to one commit
   (currently `fb3501e`, 2026-09-30, its 2.0.0 line). It is cloned from the fork at
   `github.com/LeqitDev/cosmic-pim`, with upstream as a second remote.
   - Our crates declare the crates.io releases (`cosmic-pim-* = "2"`), and
     `[patch.crates-io]` builds them from the submodule. `syzygy-client` stays
     publishable, and dropping the submodule later is a one-line change.
   - Fixes we need are carried on a branch in the submodule and sent upstream.
   - The pin moves deliberately. cosmic-pim went through two major versions in its
     first three weeks and makes no stability promise to outside users.
2. **Toolchain:** Rust 1.98.1 and edition 2024, cosmic-pim's.
   - `rust-toolchain.toml` names it, and the flake takes it from rust-overlay.
   - The flake's `toolchain-pin` check fails if our channel and the submodule's differ.
3. **Scope:** events, tasks, contacts, and ICS feed subscriptions.
4. **Files stay the source of truth, at cosmic-pim's paths:**
   - `$XDG_DATA_HOME/calendars` and `$XDG_DATA_HOME/contacts` (vdir; the same paths as
     vdirsyncer);
   - `$XDG_CACHE_HOME/cosmic-pim/index.sqlite` (a disposable cache, shared by every
     process that opens it);
   - `$XDG_CONFIG_HOME/cosmic-pim/accounts.toml`.

   Slate, Circle, khal and khard see the same data. syzygy is the main writer but not the
   only one: writes by other processes are expected, picked up and announced like its
   own. syzygy's own state lives in `$XDG_STATE_HOME/syzygy/`.
5. **Items cross the bus as their verbatim `.ics` or `.vcf` bytes, plus a revision.**
   - Listings return small summary structs.
   - There is no flattened model over D-Bus. cosmic-pim's rules are to never rebuild an
     entry from field state and never re-serialise stored bytes, and its model types have
     no serde.
   - The revision is a BLAKE3 hash of the file's bytes, 16 hex characters, stable across
     daemon restarts. A write hands it back to say which version it edits.
6. **Runtime:** tokio and zbus 6.
   - cosmic-pim is blocking throughout, and its calendar `Store` holds one SQLite
     connection, so only one thread can use it at a time. A single **store worker**
     thread owns the stores and takes commands over a channel.
   - Sync passes run in `spawn_blocking`.
7. **Interfaces are versioned by suffix** (`…Calendar1`). A breaking change is a new
   interface name exported alongside the old one, never a changed signature. This is
   cosmic-pim's own rule for D-Bus.
8. **Bus name and app ID:** `io.github.leqitdev.Syzygy`, from the author's GitHub
   account, with object path `/io/github/leqitdev/Syzygy`. Renaming it later would be
   a data migration.
9. **License:** `syzygy-proto` and `syzygy-client` are MPL-2.0, like cosmic-pim's crates,
   so any app can link them. `syzygyd` and `syzygyctl` are GPL-3.0-or-later.
   - Every file carries an SPDX header, and the texts are in `LICENSES/`.
   - No MPL Exhibit B notice goes on the MPL crates.
10. **`syzygy-client`'s types are its own.** cosmic-pim-core is a private dependency of
    its `model` feature, used to parse and patch items, and none of its types appear in
    the API. cosmic-pim makes no stability promise, and a new major version of it must
    not be a breaking change for every app.

## Architecture

```
apps · applets · Flatpaks ──(syzygy-client, or any D-Bus library)──► io.github.leqitdev.Syzygy
syzygyd (tokio + zbus)
 ├─ bus layer      Collections1 · Calendar1 · Tasks1 · Contacts1   (phases 1–2)
 │                 Accounts1 · Sync1 (phase 3) · Reminders1 (phase 4)
 ├─ store worker   std thread: cosmic_pim_core::Store + ContactStore + Catalog
 │     ▲             Catalog: (collection, uid) → file, revision, kind, summary
 │     └── cosmic-pim's watcher on both roots: () → refresh + diff
 ├─ sync scheduler spawn_blocking(cosmic_pim_sync::sync_account), feed sweep   (phase 3)
 └─ reminders      index + todo alarms → org.freedesktop.Notifications       (phase 4)
disk (cosmic-pim's): vdir = truth · index.sqlite = shared cache · accounts.toml
```

- **The Catalog is the daemon's own map of every item.**
  - It stats each collection's files and re-reads only those whose (mtime, size)
    changed.
  - It diffs the result into `ItemsChanged(collection, added, modified, removed)`.
  - It answers task and contact listings from memory.
- **Event ranges come from `Store::occurrences`,** which is index-backed, with
  recurrences expanded and overrides merged.
- **Timezone changes:** `Store` reads the local timezone once when it opens, so the
  worker compares it with the system zone once a minute and re-opens the store when
  they differ; see Phase 1 for why this polls.

## Workspace

| Path | What |
|---|---|
| `crates/syzygy-proto` | Names, object paths, wire structs, the error enum, zbus proxies |
| `crates/syzygy-client` | Typed async API, a change stream and views that keep themselves current. Feature `model` reads and edits whole items as syzygy's own types. Examples in `examples/` |
| `crates/syzygyd` | The daemon: lib + main, so tests can drive it in-process |
| `crates/syzygyctl` | Command-line client for looking and watching |
| `crates/syzygy-launcher` | pop-launcher plugins for the COSMIC launcher: `agenda`, `todo`, `who` |
| `external/cosmic-pim` | The submodule |
| `data/`, `nix/` | D-Bus service file and interface XML, systemd user unit, launcher plugin files, NixOS module and VM test |
| `docs/` | This note; `client-guide.md` and `dbus-api.md` for app developers |

## Phases

### Phase 0: bootstrap

- [x] cosmic-pim as a pinned submodule, built through `[patch.crates-io]`
- [x] Workspace, toolchain file, crate skeletons, license texts
- [x] Flake: rust-overlay toolchain, submodules, dev shell, package, toolchain-pin check
- [x] This note and the README
- [x] The bus ID: `io.github.leqitdev.Syzygy`

### Phase 1: read service and change signals

- [x] `syzygy-proto` puts four interfaces on `/io/github/leqitdev/Syzygy`:
  - **`Collections1`:**
    - `List() → a(kind, id, name, color, read_only)`
    - signal `Changed()`
    - signal `ItemsChanged(s kind, s collection, a(s kind, s uid) added, …modified,
      …removed)`
  - **`Calendar1`:**
    - `Occurrences(s from, s to, as calendars) → a(calendar, uid, recurrence_id,
      all_day, start, end, summary, location)`
    - `Get(s calendar, s uid) → (s text, s revision)`
    - property `Timezone`
  - **`Tasks1`:** `List(as calendars)`, and `Get`, which is the same as `Calendar1.Get`.
  - **`Contacts1`:** `List(as books)`, which includes groups; `Search(s needle,
    as books)`, which leaves them out, as cosmic-pim's search does; and `Get`.

  Wire conventions:
  - dates and times are ISO 8601 strings;
  - optional values are empty strings;
  - an empty collection list means all.
- [x] `syzygyd`:
  - the store worker and the catalog;
  - cosmic-pim's watcher on both roots;
  - a check of the timezone once a minute;
  - the name claim, never queued, and logging through `SYZYGY_LOG`.
- [x] `syzygy-client`:
  - `Client::connect()`;
  - typed calls (`When` is a date, a zoned time or a floating time);
  - `changes()` as one stream;
  - an `ItemModel` behind the `model` feature (replaced after Phase 6 by the client's
    own types).
- [x] `syzygyctl`: `collections`, `agenda`, `todos`, `contacts`, `item`, `watch`
- [x] D-Bus service file, systemd user unit (`Type=dbus`, on demand), NixOS module
- [x] **Gate:** `crates/syzygyd/tests/read.rs` on a private bus with temporary
      directories:
  - [x] items come back byte-identical from `Get`, including a folded line, an X-
        property, a VTIMEZONE, a grouped vCard line and a photo;
  - [x] a weekly series with an override expands correctly across the end of summer
        time in Berlin. The instants are compared, so the result does not depend on the
        zone the tests run in;
  - [x] writes through cosmic-pim's `Store` and `ContactStore` from outside the daemon,
        as Slate and Circle make them, produce exactly one matching `ItemsChanged`
        each: an added, a modified and a removed event, then an added contact. A new
        calendar produces `Changed`;
  - [x] hand edits are announced, and a file that only had its timestamp touched is
        not;
  - [x] unknown collections and items answer `NotFound`, and bad or overlong date
        ranges answer `InvalidArgument`;
  - [x] `nix/activation-test.nix`: in a VM, the first `busctl --user call` starts
        `syzygyd` through the unit, and `syzygyctl` reads an event back.

What changed from the plan:

- **Kinds in the signals.** Collection ids are directory names under two roots, so a
  calendar and an address book can both be `personal`. Signals therefore carry the
  collection's kind, and each item carries its own kind (event, todo, contact).
- **Collections carry no account yet.** They get one in Phase 3, when there are
  accounts to name.
- **The timezone is polled, not followed through timedate1.** cosmic-pim reads the zone
  through jiff, which caches it for five minutes and cannot be told to forget it. A
  timedate1 signal could not make `Store::open` see the new zone any sooner, so the
  worker compares zones once a minute and re-opens the store when they differ.
  - The re-open cannot be tested end to end: a process cannot change its own system
    timezone. The test checks that `Timezone` is the zone cosmic-pim reads.
  - A zone passed to the store explicitly (a `Store::open` that takes it) would make
    the re-open immediate and testable. It is a candidate for upstream.
- **Categories come sorted and de-duplicated,** because cosmic-pim parses them that way.

### Phase 2: writes

- [x] **Item writes.** `Put(collection, uid, text, if_revision) → revision` and
      `Remove(collection, uid, if_revision)` on `Calendar1`, `Contacts1`, and `Tasks1`,
      where they are the same calls as on `Calendar1`.
  - An empty `if_revision` creates the item.
  - `Remove` always names a revision.
  - Summaries and occurrences carry their file's revision, so a client can write
    straight from a listing.
- [x] **Guarded writes, queued for sync, announced once.** Every write runs inside
      cosmic-pim-sync's `save_and_queue`, under the lock its sync passes take. In there
      it:
  1. re-reads the file, stat first and then the bytes;
  2. checks the revision;
  3. writes through cosmic-pim's guarded `atomic::write`.

  For a bound collection the upload or deletion is queued in the same step. The daemon
  rescans before and after and announces what the write changed, before it answers.
- [x] **Series edits** on `Calendar1`, through cosmic-pim's `Store`: `ExcludeOccurrence`,
      `TruncateSeries`, `SplitSeries` and `DeleteOverride`, each at an instance named by
      the recurrence id `Occurrences` gave it.
- [x] **Collections:** `Collections1.Create(kind, name, color) → id` and
      `Update(kind, id, name, color)`.
- [x] **Client:** typed calls for all of the above. With `model`, `ItemModel::with_event`,
      `with_todo` and `with_contact` edit through cosmic-pim's patchers, and
      `new_event`, `new_todo` and `new_contact` make new files (replaced after Phase 6).
      `syzygyctl` gains `put`, `rm` and `new-collection`.
- [x] **Gate:** `crates/syzygyd/tests/write.rs`:
  - [x] a created item is on disk and in `Get` byte for byte, is in `Occurrences`
        before the call answers, and is announced once;
  - [x] creating an existing UID, writing or removing at a stale revision, and writing
        a UID that isn't there are all refused;
  - [x] a change another program made after the client read the file is not
        overwritten: `Conflict`;
  - [x] the text must hold its UID, and no UID from another file;
  - [x] removing one of two tasks keeps the other byte for byte, and removing the last
        takes the file;
  - [x] contacts are written and removed like events;
  - [x] an edit through the model keeps the VTIMEZONE, X- properties, the override
        and the other client's PRODID;
  - [x] exclude, delete override, truncate (to nothing, too) and split produce the
        instances they should, and a stale revision is refused;
  - [x] in a calendar bound to a server, a new item queues a PUT and removing a
        server-known item queues a DELETE under the server's href;
  - [x] read-only collections refuse writes;
  - [x] collections are created (a calendar and an address book may share a name) and
        renamed; bad colors and empty names are refused.

What changed from the plan:

- **`Put` writes the client's text verbatim instead of saving through `Store::save`.**
  cosmic-pim's model saves patch only the properties it models. A client changing
  `STATUS`, or adding an X- property, through `Put` would have had its change dropped
  without a word. `Put` is the counterpart of `Get`: the whole file in, the whole file
  out, as with CalDAV. A Rust client that wants cosmic-pim's model gets it on the
  client side, through the `model` feature, with the same lossless patchers.
- **No patch to cosmic-pim was needed.** The guard is cosmic-pim's own `atomic::write`
  token, taken under `save_and_queue`'s lock. The submodule points at the fork
  (`LeqitDev/cosmic-pim`, upstream as a second remote) for when one is.
- **Series edits are guarded less tightly than `Put`.** cosmic-pim's `Store` writes
  without a token. The revision is checked under the collection lock just before the
  edit, which excludes sync passes; an app saving the same file at the same instant is
  not excluded.
- **Deleting a collection moves to Phase 3.** For a collection bound to an account,
  deleting it locally is undone by the next sync's provisioning, so it belongs with
  accounts.

### Phase 3: accounts and the sync owner

- [x] **`Accounts1`:** `List`, `Providers`, `AddPassword`, `SetPassword`, `SetEnabled`,
      `Remove(id, keep_copies)` and a `Changed` signal.
  - Accounts are cosmic-pim's own: `accounts.toml`, with secrets in the keyring under
    cosmic-pim's service name, or in its encrypted fallback. Slate, Circle and Envelope
    share them, and credentials never cross the bus.
  - `AddPassword` syncs the new account before it answers, and drops it again if that
    first pass fails. OAuth providers are refused until Phase 5.
- [x] **`Sync1`:**
  - `Sync(account)` waits for its pass, and `Status` reports each account's last one.
  - `Conflicts`, `KeepLocal(…, merged)` and `TakeRemote` settle conflicts.
  - The `Owner` and `Syncing` properties, and a `Finished(statuses)` signal.
- [x] **The scheduler** (`crates/syzygyd/src/sync.rs`) runs passes one at a time,
      through cosmic-pim-sync:
  - every five minutes (`SYZYGY_SYNC_INTERVAL`, in minutes), and once at start;
  - ten seconds after a write that queued an upload;
  - when NetworkManager reports `CONNECTED_GLOBAL`, and on resume (logind's
    `PrepareForSleep(false)`);
  - and when asked.

  The account store is reloaded before each pass, and a full pass also refreshes the
  ICS feeds that are due.
- [x] **Coexistence with Slate's daemon: defer to it** (the user's choice, 2026-09-30).
      While `com.magnetaros.Slate.Reminders` has an owner, `syzygyd` runs no passes of
      its own, and `Sync` goes to Slate's `Background.Sync`. When the name goes,
      `syzygyd` takes over and says so in `Owner`. Proposing a suite-wide sync-owner name
      upstream moved to Phase 7.
- [x] **Collections:** `Delete(kind, id)` deletes a local collection or a feed, and
      refuses one bound to an account. `Subscribe(name, url, color)` adds an ICS feed,
      fetched once before the call answers; a feed that cannot be fetched is not kept.
      `List` says which account a collection belongs to, and whether it is a feed.
- [x] **Session start:** the unit starts with `graphical-session.target`
      (`services.syzygy.startWithSession`), so sync runs with no app open.
- [x] **Client and CLI:** typed calls, and `changes()` also yields `Accounts`, `Synced`
      and `SyncOwner`. `syzygyctl` gains `accounts`, `providers`, `add-account`,
      `rm-account`, `sync`, `conflicts`, `resolve`, `subscribe` and `rm-collection`.
- [x] **Gate,** part one: `crates/syzygyd/tests/sync.rs`, against a real Radicale
      started for each test.
  - [x] An added account is listed, its calendar and address book are bound, and the
        server's event and card are there.
  - [x] An account that cannot be reached is not kept.
  - [x] Both directions:
    - a server-side change arrives with a pass and is announced;
    - a local write triggers its own pass and reaches the server;
    - a local removal deletes on the server.
  - [x] A conflict on the same property is listed with both texts. Keeping the local
        side pushes it, and taking the remote side writes the server's text here.
  - [x] Collections bound to an account cannot be deleted here; local ones can.
  - [x] Removing an account keeps its collections as local ones, or deletes them.
        Nothing on the server is touched.
  - [x] Feeds are subscribed, fetched, listed read-only and unsubscribed. A feed that
        cannot be fetched is refused.
  - [x] With a stand-in for Slate's daemon on the bus, `Owner` names it and `Sync` goes
        to it. When it leaves, `syzygyd` takes over.
- [x] **Gate,** part two: in `nix/activation-test.nix`, an account on a Radicale in the
      VM is added with `syzygyctl`, and its event shows in `agenda`. With no Secret
      Service in the VM, the password lands in cosmic-pim's encrypted fallback, not in
      the clear.

What changed from the plan:

- **The sync gate runs mostly in `cargo test`,** against a real Radicale started per
  test, rather than only in a VM. It is faster and covers more cases. The VM test
  covers what only a real session shows: activation, the keyring fallback, and
  `syzygyctl`.
- **Deleting a synced collection is refused, not done on the server.** cosmic-pim can
  create a calendar on a server (`mkcalendar`) but not delete one, and deleting only
  the local copy would be undone by the next pass.
- **Statuses of passes that Slate's daemon ran carry no counts.** Its `Sync` answers
  with lines of text meant for people, so those statuses record only who synced, and
  when.
- **Signals of different kinds reach a client in no particular order.** Each kind is a
  separate match rule, so, for example, `ItemsChanged` can arrive before the
  `Finished` of the pass that caused it. The client docs say so, and the tests pick a
  pass out by what it did.

### Phase 4: reminders

- [x] **`Reminders1`:**
  - `Upcoming(hours)`, up to a week ahead, and `Snooze(id, seconds)` and
    `Dismiss(id)` for any reminder it lists;
  - the signals `Fired(reminder)` and `Activated(reminder)`, the latter sent when the
    notification is clicked, so a calendar app can open the event;
  - an `Active` property.
- [x] **The engine** (`crates/syzygyd/src/reminders.rs`):
  - It plans 24 hours ahead from cosmic-pim's own reading of every alarm form
    (start-relative, end-relative and fixed-time), for each event occurrence and each
    open task.
  - It plans again when calendars change (the store worker's change counter), every
    ten minutes and on resume, and sleeps until the next alarm is due.
- [x] **Notifications** go through `org.freedesktop.Notifications`, with Open and Snooze
      (ten minutes) buttons, and stay up until dealt with.
  - An alarm is fired if it is caught within five minutes of going off, as in Slate.
  - Alarms missed while asleep or not running come as one "while you were away"
    notification.
  - What fired, was dismissed or snoozed is kept in
    `$XDG_STATE_HOME/syzygy/reminders.json`.
- [x] **Coexistence with Slate:** while Slate runs, it fires reminders itself, from its
      daemon (`com.magnetaros.Slate.Reminders`) or, without one, from the app
      (`com.magnetaros.Slate`), so `syzygyd` fires none. When Slate goes, `syzygyd`
      takes over from that moment and leaves what came due before to Slate.
- [x] **Client and CLI:** typed calls, `Change::ReminderFired` and
      `Change::ReminderActivated`, and `syzygyctl reminders`, `snooze` and `dismiss`.
- [x] **Gate:** `crates/syzygyd/tests/reminders.rs`, with a stand-in notification server
      on the bus:
  - [x] an event's alarm goes off once, with its text and buttons, and is remembered;
  - [x] a task's alarm, relative to its due time, goes off too;
  - [x] snoozing over the bus brings a reminder back, and the notification's Snooze
        button puts it off by ten minutes;
  - [x] clicking a notification sends `Activated` for its event;
  - [x] a dismissed reminder stays quiet, even one days ahead, past what the engine
        plans;
  - [x] two alarms missed while away come as one notification, and one from before
        the daemon last looked is left out;
  - [x] beside Slate, nothing is fired, and after Slate goes, only what comes due
        after the takeover.

What changed from the plan:

- **Deferring to Slate covers its app as well as its daemon.** Slate's app fires
  reminders itself when its daemon is not running, so either one on the bus means
  Slate is firing them.
- **Only an item's own alarms fire.** Slate falls back to a default alarm from its
  settings for events that carry none; `syzygyd` has no such setting yet.
- **Notification text is English.** syzygy has no translations yet; the text is kept
  to a summary, a time and a place.
- **Slate's app, alone, refreshes feeds too.** Without its daemon it fetches ICS feeds
  every five minutes. It does not sync accounts on a timer. `syzygyd` defers sync only
  to Slate's daemon, so while the app runs alone a feed may be fetched twice. The
  fetches are conditional GETs, so this is harmless.

### Phase 5: OAuth accounts, through COSMIC Accounts

- [x] **A bridge to COSMIC Accounts** (cosmic-utils/accounts, `dev.edfloreshz.Accounts`),
      in `crates/syzygyd/src/bridge.rs`; the user's choice, 2026-09-30. COSMIC Accounts
      is where the user signs in to Google or Microsoft once for the whole desktop. Its
      release builds carry the OAuth client ids, so syzygy needs none of its own.
  - **Linking.** An account there with calendar or contacts turned on, whose provider
    cosmic-pim can sync over DAV, becomes a cosmic-pim account:
    - its id is `cosmic-accounts-<id>`;
    - its URL is the endpoint COSMIC Accounts publishes;
    - it uses OAuth under cosmic-pim's provider of the same name.

    It lives in `accounts.toml`, so Slate and Circle sync it too. Google qualifies
    today; Microsoft does not (its calendars need Microsoft Graph).
  - **Tokens.** `Credentials.GetAccessToken` is asked for an access token; COSMIC
    Accounts shows its consent prompt the first time. The token is stored as the
    account's grant, and replaced whenever it is ten minutes from expiring. cosmic-pim
    never holds a refresh token, and never needs to renew one.
  - **Who decides.** COSMIC Accounts decides what is linked:
    - an account removed there, or with calendar and contacts turned off, goes here too,
      with its collections;
    - one disabled there is disabled here;
    - `Accounts1` refuses to change or remove a linked account, and `List` names COSMIC
      Accounts in `managed_by`;
    - a round that could not read every account lets go of nothing.
  - **When.** It follows COSMIC Accounts' presence on the bus, its `AccountAdded`,
    `AccountRemoved` and `AccountToggled` signals, and looks again every minute.
  - **Errors.** A refused token shows as the account's error in `Sync1.Status`, and the
    account is linked as soon as a token is granted.
- [x] **Gate:** `crates/syzygyd/tests/bridge.rs`, with a stand-in for COSMIC Accounts on
      the bus and a recording HTTP server for the provider:
  - [x] a Google account is linked with the right provider, URL, user and
        `managed_by`, and its first pass reaches the published endpoint with
        `Authorization: Bearer` and the token COSMIC Accounts handed over;
  - [x] a token near expiry is replaced, the next pass carries the new one, and a fresh
        token is not asked for again;
  - [x] a refused token links nothing and says why, and granting it later links the
        account;
  - [x] an account removed in COSMIC Accounts is removed here;
  - [x] a linked account cannot be removed, disabled or given a password here;
  - [x] Microsoft and mail-only accounts are left alone, and no token is asked for them.

What changed from the plan:

- **No sign-in flow in syzygy.** `BeginSignIn` would have had syzygy run
  cosmic-pim-auth's loopback flow with a client id someone must supply. Signing in is
  COSMIC Accounts' job, and it already has the ids and the UI.
- **The bridge is tested against stand-ins, not Google.** A token cannot carry a real
  sync against Radicale, which refuses anonymous principal lookups. The tests check the
  bridge's contract instead: what gets linked, and which token reaches the endpoint.
  Syncing itself is Phase 3's gate.

Known issues, for when it meets real Google:

- **Contacts will likely be refused.** COSMIC Accounts asks Google for
  `…/auth/contacts`, the People API scope. Google's CardDAV wants `…/auth/carddav`, which
  cosmic-pim's own Google manifest asks for. Until COSMIC Accounts adds that scope,
  expect contacts to show as unavailable (`contacts_error`), with calendars syncing.
  Asking them upstream is a Phase 7 item.
- **Consent can be asked again after an update.** COSMIC Accounts remembers consent by
  the caller's executable path. On NixOS that is a store path, which changes with every
  update of syzygy.

### Phase 6: consumers and packaging

- [x] **Plugins for the COSMIC launcher** (pop-launcher), in `crates/syzygy-launcher`.
      Each has its own prefix:
  - `agenda` lists the coming week's events. With more words, it finds the events from
    a month back to half a year ahead whose title or place contains them. Choosing one
    opens the calendar app, the default handler of `text/calendar`.
  - `todo` lists open tasks, matched on title and categories. Choosing one, or "Mark
    done" in its menu, marks it done. The write goes through cosmic-pim's patcher, so
    only the status lines change, and it carries the revision, so a task changed
    meanwhile is not overwritten.
  - `who` finds contacts, as `Contacts1.Search` does, leaving out groups. Choosing one
    writes them an email, or calls them if there is no address. The menu offers both.

  A search shows twelve results at most. Everything goes through the bus, so the
  plugin reads no files and holds no credentials. If `syzygyd` cannot be reached, it
  still reports each search as finished, with nothing found, so the launcher does not
  wait.
- [x] **NixOS module options** (`nix/module.nix`), next to `enable` and `package`:
  - `startWithSession` (default on): start with the graphical session, not only when
    first asked;
  - `syncInterval`: minutes between sync passes (default 5), which syzygyd reads from
    `SYZYGY_SYNC_INTERVAL`;
  - `useKeyring` (default on): turned off, it sets `COSMIC_PIM_NO_KEYRING` for syzygyd,
    so credentials go to cosmic-pim's encrypted file;
  - `logLevel`: the `SYZYGY_LOG` filter (default `info`);
  - `launcher.enable` (default on): install the launcher plugins.
- [x] **Gate:** `crates/syzygyd/tests/launcher.rs`, driving the plugin with
      pop-launcher's requests against the daemon:
  - [x] `agenda` lists the week ahead, a search finds an event three weeks out, and
        choosing it asks for the calendar app;
  - [x] choosing a task marks it done, from the result or its menu, and leaves the
        rest of the task as it was;
  - [x] choosing a contact writes an email, and the menu calls.

  The VM test adds:
  - [x] the options reach the unit's environment;
  - [x] the plugins are in `/etc/pop-launcher/plugins`;
  - [x] the binary the agenda plugin's `plugin.ron` names, run as pop-launcher runs
        it, answers a search from `syzygyd`.

What changed from the plan:

- **Three plugins, one binary.** pop-launcher ignores `args` in `plugin.ron` and hands
  every plugin the whole query, prefix included. Each plugin's file names the same
  binary, which goes by the query's first word.
- **Installed through `/etc`.** pop-launcher reads plugins from
  `~/.local/share/pop-launcher/plugins`, `/etc/pop-launcher/plugins` and its own
  package. A NixOS configuration can add only to `/etc`. The package carries the plugins
  in `share/pop-launcher/plugins`, and the module links them into `/etc`.
- **The protocol is written out, not imported.** The plugin models only the few
  messages it uses, as Slate's plugin does, rather than depending on the `pop-launcher`
  crate.
- **An event opens the calendar app, not the event.** There is no common way to ask a
  calendar app to show one event.
- **Text is English**, as with the reminders.
- **The Flatpak sample app and the time applet's agenda moved to Phase 7.**

### After Phase 6: a higher-level client

Asked for on 2026-10-01: "can the client provide a more high level interface for
contacts and calendar?" The user chose both an editing layer and self-updating views, and
syzygy's own types over cosmic-pim's. All of it is in `syzygy-client`, over the existing
bus.

- [x] **Own types** (feature `model`): `Event`, `Todo`, `Contact`, `Group`, `Photo`,
      `Time` (the stored form, with its timezone), `Repeat` and `Recurrence`,
      `Attendee`, `Labeled`, `Address`, `Birthday`, `Scope`.
  - Writing never builds a cosmic-pim value from an own one. It applies the fields that
    differ between what was read and what the app made of it onto the item as
    cosmic-pim reads it now, and cosmic-pim's patchers write the file.
  - Entries carry where they came from, privately: a `Labeled` its line's parameters,
    group and exact preference, an `Attendee` its line. So an entry left alone goes back
    as it was, however the list around it was reordered.
- [x] **Editing calls:**
  - tasks: `todo`, `create_todo`, `edit_todo`, `set_todo_done`, `remove_todo`;
  - contacts: `contact`, `create_contact`, `edit_contact`, `remove_contact`;
  - groups: `group`, `create_group`, `edit_group`;
  - photos: `contact_photo`, `set_contact_photo`, `remove_contact_photo`;
  - events: `event`, `event_at`, `create_event`, `edit_event`, `remove_event`, and by
    `Scope`: `edit_occurrence`, `remove_occurrence`, `revert_occurrence`.

  An edit is a closure over the item as it is now. A write refused with `Conflict` is
  read again and made again, up to five times. An edit that changes nothing writes
  nothing.
- [x] **Moving a series moves what hangs off it.** `Scope::All` carries an instance's
      changes onto the series, times as a shift. EXDATEs and overrides' RECURRENCE-IDs
      move with the series, as cosmic-pim's `Store::save_series` does on disk, redone on
      text. Every old override goes before any moved one is written, so a shift by one
      interval can't land one on its neighbour.
- [x] **Views** (no feature): `watch_agenda`, `watch_todos`, `watch_contacts` and
      `watch_collections`, each a stream of whole listings. A view subscribes before its
      first read, takes a burst of changes as one listing, and needs no cosmic-pim. The
      agenda comes by day, all-day first, then by start.
- [x] **Gate:** `crates/syzygyd/tests/client.rs`, 19 tests against the daemon:
  - [x] create, read, edit and remove for tasks, contacts and events;
  - [x] an edit keeps what the types don't carry: a VTIMEZONE, vendor lines, an
        override, a labelled group, a photo;
  - [x] a write refused for a conflict is made again on what is there now;
  - [x] each scope, for editing and removing;
  - [x] a moved series keeps its override attached and its excluded instance excluded,
        also when moved by exactly one interval;
  - [x] groups and photos;
  - [x] each view gives its first listing, a new one after a change it covers, and none
        for one it doesn't.

  Every future the client returns is `Send`, which a compile-time test checks.

What changed from the plan:

- **No async-closure retry helper.** Futures of async closures that borrow their
  captures are not `Send` as rustc checks them today, so `retry!` is a macro over async
  blocks.
- **cosmic-pim's patchers re-spell a few lines an edit didn't touch.** They stamp
  DTSTAMP and LAST-MODIFIED, lowercase a vCard `TYPE`, write CATEGORIES sorted, and write
  RRULE parts in calcard's order. The values are kept. It is what Slate's own saves do
  too, and the tests expect it.
- **Removing a labelled entry leaves it on the card**, as cosmic-pim's patcher does:
  grouped lines are only ever edited in place.

### After the client: richer contacts and events

Asked for on 2026-10-01: extensions to contacts and events. The user proposed "socials"
(usernames and links for Discord, Instagram, LinkedIn…) and asked about friend groups,
which vCard already has twice: group cards, and categories. They picked socials and
chats, birthdays and anniversaries on the bus, and an event's status, privacy and call
links, and said "i'd like to have it in syzygy": no cosmic-pim patch.

- [x] **`crates/syzygy-format`** (MPL-2.0) reads and writes what cosmic-pim keeps but
      doesn't model. It reads lines with cosmic-pim's own content-line reader, and
      writes with its patcher, so only the lines named change.
  - Cards: RFC 9554 `SOCIALPROFILE` (`SERVICE-TYPE`, `USERNAME`, `VALUE=text` for a
    username alone) and Apple's `X-SOCIALPROFILE` (`TYPE`, `X-USER`); `IMPP` with
    `SERVICE-TYPE` or Apple's `X-SERVICE-TYPE`; the anniversary as `ANNIVERSARY`,
    `X-ANNIVERSARY`, `X-EVOLUTION-ANNIVERSARY`, or Apple's `X-ABDATE` labelled
    `_$!<Anniversary>!$_`. A new entry is written in the card's dialect: the standard's
    spelling on 4.0, Apple's on 3.0. A URI-valued line with no address gets Apple's
    `x-apple:` placeholder and the username.
  - Events: `STATUS`, `TRANSP`, `CLASS`, `CATEGORIES`, `URL`, RFC 7986 `COLOR` and
    `CONFERENCE` (`VALUE=URI`, `FEATURE`, `LABEL`), and Google's `X-GOOGLE-CONFERENCE`,
    all from `Event::other`. cosmic-pim's patch of an event leaves those lines alone,
    so they are patched on after it, in the component found by UID and RECURRENCE-ID as
    cosmic-pim finds it.
- [x] **Client:** `Contact::socials`, `chats` (both `Vec<Profile>`) and `anniversary`;
      `Event::status`, `busy`, `privacy`, `categories`, `url`, `color`, `conferences`.
      `Profile::link` builds a link from a username for well-known services.
- [x] **Daemon:** the catalog keeps each card's handles and anniversary. `Search`
      matches handles. `Contacts1.Dates` lists birthdays (cosmic-pim's `birthdays`) and
      anniversaries (the same rules) in a range. Client `dates` and `watch_dates`,
      `syzygyctl dates`.
- [x] **Gate:** 24 unit tests in syzygy-format; in the daemon's tests, contacts and
      events with the new fields under each scope, an Apple card, search by handle,
      dates with a leap day and before a year began, the dates view, and a Radicale
      round trip.

What changed from the plan:

- **Lines are read with cosmic-pim's content lines, not calcard.** Each entry needs the
  line it came from to write back, which the line reader gives directly.
- **A chat account needs no address.** With a service and a username it gets Apple's
  `x-apple:` placeholder, as iOS writes such accounts, so a Discord name can be a chat
  account too.
- **A grouped account that is removed, or changed beyond its address, takes its group
  with it**, label and all, and an edited one is written again on a line of its own.
  Grouped emails and phones still stay on the card, as cosmic-pim does.
- **New entries come back after the others of their property.** A list is read in file
  order, and an entry is written next to its property's other lines.
- **No status or colour on the `Occurrence` wire type yet.** Occurrences come from
  cosmic-pim's index, which doesn't carry them; an agenda that wants to strike out
  cancelled events reads them with `event_at`.

### Phase 7: optional
- [ ] Propose a suite-wide sync-owner bus name to cosmic-pim, so that Slate, Circle and
      syzygyd all defer to whichever one holds it. Today only Slate's daemon has such a
      name, and it is Slate's own. The user posts it; syzygy drafts it.
- [ ] Ask COSMIC Accounts (cosmic-utils/accounts) to add Google's
      `https://www.googleapis.com/auth/carddav` scope, so linked Google accounts'
      contacts sync over CardDAV. The user posts it; syzygy drafts it.
- [ ] A Flatpak sample app with nothing but `--talk-name=io.github.leqitdev.Syzygy`
- [ ] An agenda in the COSMIC time applet
