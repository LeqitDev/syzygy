# The NixOS side of syzygy: its D-Bus service file and systemd user unit, so
# the session bus starts it the first time a client calls
# io.github.leqitdev.Syzygy, the graphical session starts it to sync in the
# background, and syzygyctl is on the PATH.
self:
{ config, lib, pkgs, ... }:

let
  cfg = config.services.syzygy;
in
{
  options.services.syzygy = {
    enable = lib.mkEnableOption "syzygy, the shared calendar, task and contact service for COSMIC";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.syzygy;
      defaultText = lib.literalExpression "syzygy.packages.\${pkgs.stdenv.hostPlatform.system}.syzygy";
      description = "The syzygy package to use.";
    };

    startWithSession = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Start syzygyd with the graphical session, so accounts sync with no
        app open. Without it the session bus still starts syzygyd the first
        time something asks for it.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    services.dbus.packages = [ cfg.package ];
    systemd.packages = [ cfg.package ];
    # NixOS does not act on a packaged unit's [Install] section by itself.
    systemd.user.services.syzygyd.wantedBy = lib.mkIf cfg.startWithSession [ "graphical-session.target" ];
    environment.systemPackages = [ cfg.package ];
  };
}
