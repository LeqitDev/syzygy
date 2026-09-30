# The NixOS side of syzygy:
# - its D-Bus service file and systemd user unit, so the session bus starts
#   it the first time a client calls io.github.leqitdev.Syzygy, and the
#   graphical session starts it to sync in the background;
# - its pop-launcher plugins for the COSMIC launcher;
# - syzygyctl on the PATH.
self:
{ config, lib, pkgs, ... }:

let
  cfg = config.services.syzygy;
  plugins = [ "agenda" "todo" "who" ];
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
        Start syzygyd with the graphical session, so accounts sync and
        reminders fire with no app open. Without it the session bus still
        starts syzygyd the first time something asks for it.
      '';
    };

    syncInterval = lib.mkOption {
      type = lib.types.ints.positive;
      default = 5;
      description = ''
        Minutes between the sync passes syzygyd runs on its own. It also
        syncs shortly after a change that needs uploading, when the network
        comes up and on resume, and leaves all of it to Slate's daemon while
        that runs.
      '';
    };

    useKeyring = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Keep account passwords and tokens in the Secret Service keyring,
        falling back to cosmic-pim's encrypted file when the keyring is locked
        or missing. Turned off, syzygyd always uses the encrypted file; the
        cosmic-pim apps decide for themselves.
      '';
    };

    logLevel = lib.mkOption {
      type = lib.types.str;
      default = "info";
      example = "syzygyd=debug,cosmic_pim_caldav=debug";
      description = "What syzygyd logs to the journal, as a tracing filter (SYZYGY_LOG).";
    };

    launcher.enable = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Install syzygy's plugins for the COSMIC launcher (pop-launcher):
        "agenda" for events, "todo" for open tasks, which are marked done when
        chosen, and "who" for contacts, who are written to or called when
        chosen.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    services.dbus.packages = [ cfg.package ];
    systemd.packages = [ cfg.package ];
    environment.systemPackages = [ cfg.package ];

    systemd.user.services.syzygyd = {
      # NixOS does not act on a packaged unit's [Install] section by itself.
      wantedBy = lib.mkIf cfg.startWithSession [ "graphical-session.target" ];
      environment = {
        SYZYGY_SYNC_INTERVAL = toString cfg.syncInterval;
        SYZYGY_LOG = cfg.logLevel;
      } // lib.optionalAttrs (!cfg.useKeyring) {
        COSMIC_PIM_NO_KEYRING = "1";
      };
    };

    # pop-launcher reads plugins from ~/.local/share and /etc, besides its own
    # package; /etc is the one a system configuration can add to.
    environment.etc = lib.mkIf cfg.launcher.enable (lib.listToAttrs (map
      (plugin: lib.nameValuePair "pop-launcher/plugins/syzygy-${plugin}" {
        source = "${cfg.package}/share/pop-launcher/plugins/syzygy-${plugin}";
      })
      plugins));
  };
}
