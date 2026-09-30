{
  description = "syzygy — a pure-Rust, EDS-compatible PIM daemon for COSMIC";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs = { self, nixpkgs, flake-utils }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = import nixpkgs { inherit system; };
        inherit (pkgs) lib;

        # The daemon, with the files that let the session bus start it: a
        # D-Bus service file and a systemd user unit, as upstream installs.
        # Like upstream's registry it lives in libexec; nobody runs it by hand.
        syzygy = pkgs.rustPlatform.buildRustPackage {
          pname = "syzygy";
          version = (lib.importTOML ./Cargo.toml).workspace.package.version;

          src = lib.fileset.toSource {
            root = ./.;
            fileset = lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./crates
              ./data
              ./vendor
              # The tests replay these GLib transcripts.
              ./tools/glib-error-probe/expected.tsv
              ./tools/keyfile-probe/expected.tsv
              ./tools/contact-probe/expected.tsv
              ./tools/book-query-probe/expected.tsv
              ./tools/gvariant-probe/expected.tsv
              ./tools/address-probe/expected.tsv
              ./tools/phone-probe/expected.tsv
              ./tools/collation-probe/expected.tsv
              # Inputs the fuzzers once found problems with, replayed by the tests.
              ./fuzz/regressions
            ];
          };
          cargoLock.lockFile = ./Cargo.lock;

          cargoBuildFlags = [ "-p" "syzygyd" ];
          # The daemon's tests each run a private dbus-daemon.
          nativeCheckInputs = [ pkgs.dbus ];

          postInstall = ''
            mkdir -p $out/libexec $out/share/dbus-1/services $out/lib/systemd/user
            mv $out/bin/syzygyd $out/libexec/syzygyd
            rmdir $out/bin
            substitute data/org.gnome.evolution.dataserver.Sources5.service.in \
              $out/share/dbus-1/services/org.gnome.evolution.dataserver.Sources5.service \
              --subst-var-by libexecdir $out/libexec
            substitute data/org.gnome.evolution.dataserver.AddressBook10.service.in \
              $out/share/dbus-1/services/org.gnome.evolution.dataserver.AddressBook10.service \
              --subst-var-by libexecdir $out/libexec
            substitute data/syzygyd.service.in $out/lib/systemd/user/syzygyd.service \
              --subst-var-by libexecdir $out/libexec
          '';

          meta = {
            description = "A pure-Rust PIM daemon that speaks the Evolution Data Server D-Bus protocol";
            license = lib.licenses.gpl2Plus;
            platforms = lib.platforms.linux;
          };
        };

        # Upstream EDS built under a prefixed set of D-Bus names, so it can run
        # side by side with syzygy for differential testing (design note, key
        # decision 8). Every service name becomes org.reference.*, so nothing
        # on the session bus collides with the names we claim.
        eds-reference = pkgs.evolution-data-server.overrideAttrs (old: {
          pname = "evolution-data-server-reference";
          cmakeFlags = (old.cmakeFlags or [ ]) ++ [
            "-DDBUS_SERVICES_PREFIX=org.reference"
          ];
          doCheck = false;
        });
      in
      {
        devShells.default = pkgs.mkShell {
          packages = with pkgs; [
            # Toolchain.
            rustc
            cargo
            clippy
            rustfmt
            rust-analyzer
            cargo-nextest
            # tools/fuzz/run.sh
            cargo-fuzz
            pkg-config
            sqlite

            # Proxy codegen from vendor/eds-dbus-xml; see tools/xmlgen.
            zbus-xmlgen

            # Recon and differential-testing tooling. We link none of the GLib
            # stack; it runs in other processes.
            dbus
            glib
            libsecret
            evolution-data-server
            # tools/collation-probe reads ICU's alphabetic index from its source
            # and library, the release EDS links.
            icu
            # A Secret Service for the registry probe's keyring lookups; it is
            # what COSMIC runs.
            gnome-keyring
          ];

          shellHook = ''
            export SYZYGY_EDS_SRC="${pkgs.evolution-data-server.src}"
            export SYZYGY_EDS_UPSTREAM="${pkgs.evolution-data-server}"
            export SYZYGY_ICU_SRC="${pkgs.icu.src}"
            echo "syzygy dev shell (rustc ${pkgs.rustc.version})"
            echo "  EDS source   : $SYZYGY_EDS_SRC"
            echo "  EDS upstream : $SYZYGY_EDS_UPSTREAM"
            echo "  ICU source   : $SYZYGY_ICU_SRC"
            echo "  reference EDS: nix build .#eds-reference"
          '';
        };

        packages = {
          inherit eds-reference syzygy;
          default = syzygy;
          eds-src = pkgs.evolution-data-server.src;
        };

        checks = lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
          inherit syzygy;
          nixos-activation = pkgs.testers.runNixOSTest (import ./nix/activation-test.nix self);
        };
      })
    // {
      # services.syzygy.enable = true; see nix/module.nix.
      nixosModules.default = import ./nix/module.nix self;
    };
}
