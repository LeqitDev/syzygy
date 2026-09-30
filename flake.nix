{
  description = "syzygy — the shared calendar, task and contact service for COSMIC, built on cosmic-pim";

  inputs = {
    # cosmic-pim is a submodule at external/cosmic-pim, and the workspace
    # builds its crates from there (Nix ≥ 2.27).
    self.submodules = true;
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    # cosmic-pim pins a newer rustc than nixpkgs ships; rust-toolchain.toml
    # names it, and rust-overlay provides it.
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = { self, nixpkgs, flake-utils, rust-overlay }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [ rust-overlay.overlays.default ];
        };
        inherit (pkgs) lib;

        toolchain = pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;
        rustPlatform = pkgs.makeRustPlatform {
          cargo = toolchain;
          rustc = toolchain;
        };

        syzygy = rustPlatform.buildRustPackage {
          pname = "syzygy";
          version = (lib.importTOML ./Cargo.toml).workspace.package.version;

          src = lib.fileset.toSource {
            root = ./.;
            fileset = lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./crates
              ./data
              ./external/cosmic-pim
            ];
          };
          cargoLock.lockFile = ./Cargo.lock;

          # reqwest's native-tls, under cosmic-pim's CalDAV client.
          nativeBuildInputs = [ pkgs.pkg-config ];
          buildInputs = [ pkgs.openssl ];
          # The daemon's tests each run a private dbus-daemon, and the sync
          # tests a Radicale.
          nativeCheckInputs = [ pkgs.dbus pkgs.radicale ];

          # The daemon goes to libexec, since only the bus starts it, with the
          # files that let the session bus do so; so does the launcher plugin,
          # which pop-launcher starts. syzygyctl stays in bin. The interface
          # description is where binding generators look for it.
          postInstall = ''
            mkdir -p $out/libexec $out/share/dbus-1/services $out/lib/systemd/user
            install -Dm644 data/io.github.leqitdev.Syzygy.xml \
              $out/share/dbus-1/interfaces/io.github.leqitdev.Syzygy.xml
            mv $out/bin/syzygyd $out/libexec/syzygyd
            mv $out/bin/syzygy-launcher $out/libexec/syzygy-launcher
            for plugin in agenda todo who; do
              mkdir -p $out/share/pop-launcher/plugins/syzygy-$plugin
              substitute data/launcher/syzygy-$plugin.ron.in \
                $out/share/pop-launcher/plugins/syzygy-$plugin/plugin.ron \
                --subst-var-by libexecdir $out/libexec
            done
            substitute data/io.github.leqitdev.Syzygy.service.in \
              $out/share/dbus-1/services/io.github.leqitdev.Syzygy.service \
              --subst-var-by libexecdir $out/libexec
            substitute data/syzygyd.service.in $out/lib/systemd/user/syzygyd.service \
              --subst-var-by libexecdir $out/libexec
          '';

          meta = {
            description = "The shared calendar, task and contact service for COSMIC";
            license = with lib.licenses; [ gpl3Plus mpl20 ];
            platforms = lib.platforms.linux;
          };
        };

        # Our toolchain has to be the one cosmic-pim is released against.
        toolchain-pin =
          let
            ours = (lib.importTOML ./rust-toolchain.toml).toolchain.channel;
            theirs = (lib.importTOML ./external/cosmic-pim/rust-toolchain.toml).toolchain.channel;
          in
          pkgs.runCommand "syzygy-toolchain-pin" { } (
            if ours == theirs then
              "touch $out"
            else
              ''
                echo "rust-toolchain.toml says ${ours}, but external/cosmic-pim pins ${theirs}" >&2
                exit 1
              ''
          );
      in
      {
        devShells.default = pkgs.mkShell {
          packages = with pkgs; [
            toolchain
            cargo-nextest
            pkg-config
            openssl
            # A private session bus per daemon test.
            dbus
            # To look inside cosmic-pim's index.
            sqlite
            # CalDAV/CardDAV and Secret Service for the sync phase's tests.
            radicale
            gnome-keyring
          ];

          shellHook = ''
            echo "syzygy dev shell (rustc ${toolchain.version})"
          '';
        };

        packages = {
          inherit syzygy;
          default = syzygy;
        };

        checks = lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
          inherit syzygy toolchain-pin;
          nixos-activation = pkgs.testers.runNixOSTest (import ./nix/activation-test.nix self);
        };
      })
    // {
      # services.syzygy.enable = true; see nix/module.nix.
      nixosModules.default = import ./nix/module.nix self;
    };
}
