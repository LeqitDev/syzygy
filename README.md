# syzygy

The shared calendar, task and contact service for the COSMIC desktop, in the
role Evolution Data Server plays on GNOME and Akonadi on KDE, written in Rust
and built on [cosmic-pim](https://github.com/Magnetar-OS/cosmic-pim).

One daemon, `syzygyd`, owns the user's calendars, tasks and contacts and
serves them on the session bus. Apps, applets and Flatpaks get them from it
instead of reading the files and the keyring themselves. They talk to it
through `syzygy-client`, or through plain D-Bus from any language.

The data stays where cosmic-pim keeps it: plain vdir collections of `.ics` and
`.vcf` files under `~/.local/share/calendars` and `~/.local/share/contacts`,
readable by khal, khard and the Slate and Circle apps alike.

## Status

Phase 6 is done. `syzygyd` serves calendars, tasks and contacts on
`io.github.leqitdev.Syzygy`, for reading and writing, and announces every
change to them, whoever made it. It syncs CalDAV and CardDAV accounts, the same
ones Slate, Circle and Envelope use, from the start of the session, and fires
the alarms of events and tasks as desktop notifications. It leaves syncing to
Slate's daemon while that runs, and reminders to Slate while either the daemon
or the app runs, so nothing is done twice. Google accounts added in COSMIC
Accounts are picked up and synced with the tokens it hands out. Contacts carry
their social and chat accounts and anniversaries, and events their status,
privacy and call links, in the standard properties other apps read. In the
COSMIC launcher, `agenda`, `todo` and `who` search events, tasks and contacts.

The design and the phased plan are in [`docs/design.md`](docs/design.md).

## For app developers

- [`docs/client-guide.md`](docs/client-guide.md): using syzygy from a Rust app
  through `syzygy-client`: views that keep themselves current, events, tasks and
  contacts edited field by field, series by scope, birthdays and anniversaries,
  accounts and reminders.
- [`docs/dbus-api.md`](docs/dbus-api.md): the D-Bus interfaces, for clients in any
  language, with [`data/io.github.leqitdev.Syzygy.xml`](data/io.github.leqitdev.Syzygy.xml)
  to generate bindings from.
- `crates/syzygy-client/examples`: an agenda, a change watcher and an editor, to
  run against your own data.

## Building

cosmic-pim is a git submodule:

```sh
git clone --recurse-submodules <this repository>
# or, in an existing checkout
git submodule update --init
```

`nix develop` provides the toolchain cosmic-pim is pinned to (Rust 1.98.1),
together with everything the tests need. `nix build` builds the package.

## On NixOS

The flake has a NixOS module:

```nix
{
  imports = [ syzygy.nixosModules.default ];
  services.syzygy = {
    enable = true;
    syncInterval = 10;   # minutes; 5 by default
    # useKeyring = false;       credentials in cosmic-pim's encrypted file
    # launcher.enable = false;  no launcher plugins
  };
}
```

## License

`syzygy-proto` and `syzygy-client` are MPL-2.0, like the cosmic-pim crates
they sit beside, so any app can link them. `syzygyd`, `syzygyctl` and
`syzygy-launcher` are GPL-3.0-or-later. The license texts are in [`LICENSES/`](LICENSES).
