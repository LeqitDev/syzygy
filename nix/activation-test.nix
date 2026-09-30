# A NixOS VM with the module enabled: a user's first call to
# io.github.leqitdev.Syzygy has to reach syzygyd through the session bus and
# the systemd user unit, which the cargo tests cannot show, since they run the
# daemon in-process on a bus of their own.
self:
{ pkgs, ... }:

let
  launch = pkgs.writeText "launch.ics" (
    "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//test//EN\r\n"
    + "BEGIN:VEVENT\r\nUID:launch\r\nDTSTAMP:20261001T000000Z\r\n"
    + "DTSTART:20261005T090000Z\r\nDTEND:20261005T100000Z\r\n"
    + "SUMMARY:Launch\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
  );
in
{
  name = "syzygy-activation";

  nodes.machine = {
    imports = [ self.nixosModules.default ];
    services.syzygy.enable = true;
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
    ))

    # Nothing runs until someone asks.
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
  '';
}
