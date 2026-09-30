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
   (currently `fb3501e`, 2026-09-30, its 2.0.0 line).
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
6. **Runtime:** tokio and zbus 5.
   - cosmic-pim is blocking throughout, and its calendar `Store` holds one SQLite
     connection, so only one thread can use it at a time. A single **store worker**
     thread owns the stores and takes commands over a channel.
   - Sync passes run in `spawn_blocking`.
7. **Interfaces are versioned by suffix** (`…Calendar1`). A breaking change is a new
   interface name exported alongside the old one, never a changed signature. This is
   cosmic-pim's own rule for D-Bus.
8. **Bus name and app ID:** `$ID` is the reverse-DNS form of a domain the author owns,
   `<reversed domain>.Syzygy`. The object path is `$ID` with the dots turned into slashes.
   The domain is to be filled in before Phase 1; renaming later is a data migration.
9. **License:** `syzygy-proto` and `syzygy-client` are MPL-2.0, like cosmic-pim's crates,
   so any app can link them. `syzygyd` and `syzygyctl` are GPL-3.0-or-later.
   - Every file carries an SPDX header, and the texts are in `LICENSES/`.
   - No MPL Exhibit B notice goes on the MPL crates.

## Architecture

```
apps · applets · Flatpaks ──(syzygy-client, or any D-Bus library)──► $ID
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
  worker re-opens it when `org.freedesktop.timedate1` reports a new one.

## Workspace

| Path | What |
|---|---|
| `crates/syzygy-proto` | Names, object paths, wire structs, the error enum, zbus proxies |
| `crates/syzygy-client` | Typed async API and a change stream. Feature `model` parses items into cosmic-pim's types |
| `crates/syzygyd` | The daemon: lib + main, so tests can drive it in-process |
| `crates/syzygyctl` | Command-line client for looking and watching |
| `external/cosmic-pim` | The submodule |
| `data/`, `nix/` | D-Bus service file, systemd user unit, NixOS module and VM tests (Phase 1) |

## Phases

### Phase 0: bootstrap

- [x] cosmic-pim as a pinned submodule, built through `[patch.crates-io]`
- [x] Workspace, toolchain file, crate skeletons, license texts
- [x] Flake: rust-overlay toolchain, submodules, dev shell, package, toolchain-pin check
- [x] This note and the README
- [ ] The domain for `$ID`

### Phase 1: read service and change signals

- [ ] `syzygy-proto`, on `/$ID_PATH`:
  - `Collections1`:
    - `List() → a(id, kind, name, color, read_only, account_id)`
    - signal `Changed()`
    - signal `ItemsChanged(s collection, as added, as modified, as removed)`
  - `Calendar1`:
    - `Occurrences(s from_date, s to_date, as collections) → a(collection, uid,
      recurrence_id, all_day, start, end, summary, location)`
    - `Get(s collection, s uid) → (s ics, s revision)`
  - `Tasks1`: `List(as collections)`, `Get`
  - `Contacts1`: `List(as books)`, `Search(s needle)`, `Get`
  - Dates are ISO 8601 strings, and an empty collection list means all.
- [ ] `syzygyd`: the store worker and Catalog, watchers on both roots, the timedate1
      follow, the name claim, bus activation and logging
- [ ] `syzygy-client`: `Client::connect()`, typed calls, `changes()` as a stream
- [ ] `syzygyctl`: collections, agenda, todos, contacts, get, watch
- [ ] D-Bus service file, systemd user unit, NixOS module
- [ ] **Gate:** tests on a private bus with temporary XDG directories, covering:
  - [ ] items come back byte-identical from `Get`;
  - [ ] a recurring event with an override expands correctly across a DST change;
  - [ ] a second process writing through cosmic-pim directly, as Slate does, produces
        exactly the expected `ItemsChanged`;
  - [ ] a timezone change re-reads occurrences;
  - [ ] a NixOS VM test shows the bus starting `syzygyd` on the first call.

### Phase 2: writes

- [ ] `Put(collection, text, if_revision) → (uid, revision)` and
      `Remove(collection, uid, if_revision)` on `Calendar1`, `Tasks1` and `Contacts1`.
      They save through cosmic-pim's store, inside `save_and_queue` for collections
      bound to an account.
- [ ] Revision check under the collection lock, answering `Conflict`. Upstream's
      `Store::save` is unguarded; patch it to use `write_event_if_unchanged`, and send
      that upstream.
- [ ] Series operations: exclude an occurrence, truncate, split, delete an override
- [ ] Collections: create, rename, recolor. Delete needs an upstream addition first.
- [ ] **Gate:**
  - [ ] a write reaches the file, plus a writeback entry for a bound collection;
  - [ ] a concurrent writer is answered with `Conflict`;
  - [ ] unmodelled lines survive byte for byte;
  - [ ] one write produces one `ItemsChanged`.

### Phase 3: accounts and the sync owner

- [ ] `Accounts1`: List, AddPassword (with discovery), Remove, SetEnabled. Credentials
      never leave the daemon.
- [ ] `Sync1`: SyncNow, per-account state, a Finished signal, conflicts with
      take-remote and keep-local
- [ ] Scheduler:
  - a five-minute tick, and a debounced pass after local writes;
  - network up (NetworkManager), resume (login1) and the feed sweep;
  - a lock across the whole pass, and `AccountStore::reload` before each pass.
- [ ] Coexistence with slate-daemon, decided when the phase starts. The default: defer
      to it while it owns `com.magnetaros.Slate.Reminders`, and propose a suite-wide
      sync-owner name upstream.
- [ ] **Gate:** a NixOS VM test with Radicale covering both directions and a conflict

### Phase 4: reminders

- [ ] `Reminders1`: Upcoming, Snooze, Dismiss, and a Fired signal. Covers VEVENT and
      VTODO alarms, fired as desktop notifications, with a digest of missed reminders on
      resume.
- [ ] Don't fire while slate-daemon owns its name

### Phase 5: OAuth accounts

- [ ] `Accounts1.BeginSignIn(provider) → authorize_url`. The client opens the URL, and
      the daemon runs cosmic-pim-auth's loopback listener and the token exchange.
- [ ] A bridge to cosmic-utils/accounts for tokens

### Phase 6: consumers and packaging

- [ ] A Flatpak sample app with nothing but `--talk-name=$ID`
- [ ] An agenda in the COSMIC time applet
- [ ] A pop-launcher plugin
- [ ] NixOS module options
