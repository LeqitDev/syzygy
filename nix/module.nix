# The NixOS side of syzygy: its D-Bus service file and systemd user unit, so
# the session bus starts it the first time a client calls
# io.github.leqitdev.Syzygy, and syzygyctl on the PATH.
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
  };

  config = lib.mkIf cfg.enable {
    services.dbus.packages = [ cfg.package ];
    systemd.packages = [ cfg.package ];
    environment.systemPackages = [ cfg.package ];
  };
}
