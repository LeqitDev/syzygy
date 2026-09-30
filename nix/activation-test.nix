# A NixOS VM with the module enabled. What the cargo tests cannot show, since
# they run the daemon in-process on a bus of their own:
# - a user's first call to io.github.leqitdev.Syzygy reaches syzygyd through
#   the session bus and the systemd user unit;
# - the module's options reach the unit, and the COSMIC launcher's plugins
#   are installed where pop-launcher looks and answer from syzygyd;
# - an account added with syzygyctl syncs from a Radicale on the machine,
#   with its password in cosmic-pim's encrypted fallback, since the VM runs
#   no Secret Service.
self:
{ pkgs, ... }:

let
  crlf = lines: builtins.concatStringsSep "" (map (line: line + "\r\n") lines);
  launch = pkgs.writeText "launch.ics" (crlf [
    "BEGIN:VCALENDAR" "VERSION:2.0" "PRODID:-//test//EN"
    "BEGIN:VEVENT" "UID:launch" "DTSTAMP:20261001T000000Z"
    "DTSTART:20261005T090000Z" "DTEND:20261005T100000Z" "SUMMARY:Launch"
    "END:VEVENT" "END:VCALENDAR"
  ]);
  # Monthly, so the launcher, which searches around today, always finds it.
  bookClub = pkgs.writeText "book-club.ics" (crlf [
    "BEGIN:VCALENDAR" "VERSION:2.0" "PRODID:-//test//EN"
    "BEGIN:VEVENT" "UID:book-club" "DTSTAMP:20261001T000000Z"
    "DTSTART:20261001T180000Z" "DTEND:20261001T200000Z" "RRULE:FREQ=MONTHLY"
    "SUMMARY:Book club" "END:VEVENT" "END:VCALENDAR"
  ]);
  # Asks the agenda plugin what "agenda book" finds, as pop-launcher would:
  # the binary its plugin.ron names, the whole query, then an exit.
  askLauncher = pkgs.writeShellScript "ask-launcher" ''
    plugin=$(grep -o '/nix/store/[^"]*/syzygy-launcher' /etc/pop-launcher/plugins/syzygy-agenda/plugin.ron)
    printf '%s\n' '{"Search":"agenda book"}' '"Exit"' | "$plugin"
  '';
  standup = pkgs.writeText "standup.ics" (crlf [
    "BEGIN:VCALENDAR" "VERSION:2.0" "PRODID:-//test//EN"
    "BEGIN:VEVENT" "UID:standup" "DTSTAMP:20261001T000000Z"
    "DTSTART:20261006T080000Z" "DTEND:20261006T081500Z" "SUMMARY:Standup on the server"
    "END:VEVENT" "END:VCALENDAR"
  ]);
in
{
  name = "syzygy-activation";

  nodes.machine = {
    imports = [ self.nixosModules.default ];
    services.syzygy = {
      enable = true;
      syncInterval = 7;
      useKeyring = false;
    };
    services.radicale = {
      enable = true;
      settings = {
        server.hosts = [ "127.0.0.1:5232" ];
        auth.type = "none";
      };
    };
    environment.systemPackages = [ pkgs.curl ];
    users.users.alice = {
      isNormalUser = true;
      uid = 1000;
      # Starts alice's user manager, and with it her session bus, at boot.
      linger = true;
    };
  };

  testScript = ''
    as_alice = "su - alice -c 'XDG_RUNTIME_DIR=/run/user/1000 {}'"

    machine.wait_for_unit("multi-user.target")
    machine.wait_for_unit("user@1000.service")

    # A calendar with one event, where cosmic-pim keeps them.
    machine.succeed(as_alice.format(
        "mkdir -p ~/.local/share/calendars/personal ~/.local/share/contacts"
        " && cp ${launch} ~/.local/share/calendars/personal/launch.ics"
        " && cp ${bookClub} ~/.local/share/calendars/personal/book-club.ics"
    ))

    # Nothing runs until someone asks: there is no graphical session here.
    machine.fail(as_alice.format("systemctl --user is-active syzygyd.service"))
    reply = machine.succeed(as_alice.format(
        "busctl --user call io.github.leqitdev.Syzygy /io/github/leqitdev/Syzygy "
        "io.github.leqitdev.Syzygy.Collections1 List"
    ))
    assert '"calendar" "personal"' in reply, reply
    machine.succeed(as_alice.format("systemctl --user is-active syzygyd.service"))

    # The client sees the event, byte for byte.
    agenda = machine.succeed(as_alice.format(
        "syzygyctl agenda --from 2026-10-01 --to 2026-10-10"
    ))
    assert "launch\tLaunch" in agenda, repr(agenda)
    item = machine.succeed(as_alice.format("syzygyctl item calendar personal launch"))
    assert item == open("${launch}", newline="").read(), repr(item)

    # The module's options reach the unit.
    unit = machine.succeed(as_alice.format("systemctl --user show syzygyd.service -p Environment"))
    assert "SYZYGY_SYNC_INTERVAL=7" in unit, unit
    assert "COSMIC_PIM_NO_KEYRING=1" in unit, unit

    # The launcher plugins are where pop-launcher looks, and answer from syzygyd.
    for plugin in ["agenda", "todo", "who"]:
        machine.succeed(f"test -f /etc/pop-launcher/plugins/syzygy-{plugin}/plugin.ron")
    found = machine.succeed(as_alice.format("${askLauncher}"))
    assert '"name":"Book club"' in found, found
    assert found.rstrip().endswith('"Finished"'), found

    # An account on the machine's Radicale, with an event already there.
    machine.wait_for_open_port(5232)
    machine.succeed("curl -sf -u alice:x -X MKCALENDAR http://127.0.0.1:5232/alice/work/")
    machine.succeed(
        "curl -sf -u alice:x -X PUT -H 'Content-Type: text/calendar' "
        "--data-binary @${standup} http://127.0.0.1:5232/alice/work/standup.ics"
    )
    account = machine.succeed(as_alice.format(
        "echo secret | syzygyctl add-account --url http://127.0.0.1:5232/ alice"
    )).strip()
    assert account, "no account id"
    accounts = machine.succeed(as_alice.format("syzygyctl accounts"))
    assert account in accounts, accounts
    agenda = machine.succeed(as_alice.format(
        "syzygyctl agenda --from 2026-10-01 --to 2026-10-10"
    ))
    assert "standup\tStandup on the server" in agenda, repr(agenda)
    # The password went to cosmic-pim's encrypted fallback, not in the clear.
    machine.succeed(as_alice.format("test -s ~/.local/share/cosmic-pim/secrets.enc.json"))
    machine.fail(as_alice.format("grep -rq secret ~/.config/cosmic-pim"))
  '';
}
