{
  description = "Native music player for Jellyfin, Navidrome/OpenSubsonic, Plex, and Emby servers;  local folders,  WebDAV including a direct Nextcloud browser login path, Samba and NAS shares.";

  # Builds of master and of releases are in this cache, so they are downloaded, not compiled.
  nixConfig = {
    extra-substituters = [ "https://rufin.cachix.org" ];
    extra-trusted-public-keys = [
      "rufin.cachix.org-1:7+XHqna/b9jZpCorYvZIoE0UjLju4IKbXlJGt35+SNc="
    ];
  };

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  inputs.crane.url = "github:ipetkov/crane";

  outputs =
    {
      self,
      nixpkgs,
      crane,
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
    in
    {
      packages = forAllSystems (
        system:
        let
          pkgs = import nixpkgs { inherit system; };
          inherit (pkgs) lib;
          craneLib = crane.mkLib pkgs;
          workspaceManifest = builtins.fromTOML (builtins.readFile ./Cargo.toml);
          commonArgs = {
            pname = "rufin";
            version = workspaceManifest.workspace.package.version;
            cargoLock = ./packaging/linux/Cargo.lock;

            postUnpack = ''
              cp ${./packaging/linux/Cargo.toml} "$sourceRoot/Cargo.toml"
              cp ${./packaging/linux/Cargo.lock} "$sourceRoot/Cargo.lock"
            '';

            src = lib.fileset.toSource {
              root = ./.;
              fileset = lib.fileset.unions [
                ./.cargo
                ./Cargo.lock
                ./Cargo.toml
                ./CMakeLists.txt
                ./LICENSE
                ./README.md
                ./cmake
                ./crates
                ./vendor
                ./resources/avatars
                ./resources/icons/hicolor
                ./resources/app.rufin.rufin.desktop
                ./resources/app.rufin.rufin.metainfo.xml
                ./resources/themes
                ./locales
                ./radio-stations
                ./web
              ];
            };

            strictDeps = true;

            nativeBuildInputs = with pkgs; [
              cmake
              gettext
              ninja
              pkg-config
              wrapGAppsHook4
            ];

            buildInputs =
              with pkgs;
              [
                alsa-lib
                glib
                gtk4
                libadwaita
                glib-networking
                libGL
              ]
              ++ (with gst_all_1; [
                gstreamer
                gst-plugins-base
                gst-plugins-good
                gst-plugins-bad
                gst-plugins-ugly
                gst-libav
              ]);

            doCheck = false;
            CMAKE_GENERATOR = "Ninja";

            SSL_CERT_FILE = "${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt";
          };

          cargoArtifacts = craneLib.buildDepsOnly (
            commonArgs
            // {
              buildPhaseCargoCommand = "cargo build --release --locked --package rufin";
            }
          );

          # Each identity is an app of its own: its ID names its launcher, metadata and data.
          mkRufin =
            {
              pname,
              version,
              identity,
              appId,
            }:
            craneLib.mkCargoDerivation (
              commonArgs
              // {
                inherit pname version cargoArtifacts;
                doInstallCargoArtifacts = false;
                nativeBuildInputs = commonArgs.nativeBuildInputs ++ [
                  craneLib.removeReferencesToRustToolchainHook
                  craneLib.removeReferencesToVendoredSourcesHook
                ];

                # nixpkgs builds rustc on Linux with glibc malloc; the upstream toolchain uses
                # jemalloc, without which the release link of the workspace exceeds the 16 GB runner.
                LD_PRELOAD = "${pkgs.jemalloc}/lib/libjemalloc.so";

                configurePhase = "cmakeConfigurePhase";
                buildPhaseCargoCommand = "cmake --build . --parallel $NIX_BUILD_CORES";
                installPhaseCommand = "cmake --install .";

                cmakeFlags = [
                  (lib.cmakeFeature "RUFIN_BUILD_IDENTITY" identity)
                  (lib.cmakeFeature "RUFIN_PACKAGE" "Nix flake")
                  # The build has no repository to ask which commit it is from.
                  (lib.cmakeFeature "RUFIN_COMMIT" (self.shortRev or self.dirtyShortRev or ""))
                  (lib.cmakeBool "RUFIN_CARGO_FROZEN" true)
                ];

                postInstall = ''
                  substituteInPlace "$out/share/applications/${appId}.desktop" \
                    --replace-fail "Exec=rufin" "Exec=$out/bin/rufin"
                '';

                preFixup = ''
                  gappsWrapperArgs+=(
                    --set-default RUFIN_LOCALEDIR "$out/share/locale"
                    --set-default SSL_CERT_FILE "${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt"
                  )
                '';

                meta = {
                  description = "Native music player for Jellyfin, Navidrome/OpenSubsonic, Plex, and Emby servers;  local folders,  WebDAV including a direct Nextcloud browser login path, Samba and NAS shares.";
                  homepage = "https://rufin.app";
                  license = lib.licenses.gpl3Plus;
                  mainProgram = "rufin";
                  platforms = lib.platforms.linux;
                };
              }
            );
        in
        rec {
          rufin = mkRufin {
            pname = "rufin";
            inherit (commonArgs) version;
            identity = "stable";
            appId = "app.rufin.rufin";
          };

          # The Nightly app. `github:rufin-app/rufin-nightly` is this output at the commit of the
          # latest Nightly release, whose build is in the cache.
          rufin-nightly = mkRufin {
            pname = "rufin-nightly";
            version =
              let
                date = self.lastModifiedDate or "19700101";
              in
              "${commonArgs.version}-unstable-${builtins.substring 0 4 date}-${builtins.substring 4 2 date}-${builtins.substring 6 2 date}";
            identity = "nightly";
            appId = "app.rufin.rufin.Nightly";
          };

          default = rufin;
        }
      );

      apps = forAllSystems (system: {
        default = {
          type = "app";
          program = "${self.packages.${system}.default}/bin/rufin";
          meta.description = self.packages.${system}.default.meta.description;
        };
      });

      checks = forAllSystems (system: {
        default = self.packages.${system}.default;
      });

      devShells = forAllSystems (
        system:
        let
          pkgs = import nixpkgs { inherit system; };
          defaultShell = pkgs.mkShell {
            packages =
              with pkgs;
              [
                android-tools
                ast-grep
                cargo-deny
                cargo-nextest
                cmake
                curl
                debugedit
                desktop-file-utils
                fakeroot
                file
                gettext
                git
                jdk21
                just
                jq
                libarchive
                ninja
                pacman
                pkg-config
                rustup
                wavpack
                zstd
              ]
              ++ (with pkgs; [
                alsa-lib
                glib
                gtk4
                libadwaita
                glib-networking
                libGL
              ])
              ++ (with pkgs.gst_all_1; [
                gstreamer
                gst-plugins-base
                gst-plugins-good
                gst-plugins-bad
                gst-plugins-ugly
                gst-libav
              ]);

            GIO_EXTRA_MODULES = "${pkgs.glib-networking}/lib/gio/modules";
            JAVA_HOME = "${pkgs.jdk21}";
            RUSTUP_TOOLCHAIN = "stable";
            # Use Nix's linker to embed library paths with rustup toolchains.
            CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS = "-C linker-features=-lld";
          };
        in
        {
          default = defaultShell;
          packaging = pkgs.mkShell {
            inputsFrom = [ defaultShell ];
            inherit (defaultShell)
              JAVA_HOME
              RUSTUP_TOOLCHAIN
              CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS
              ;
            packages = with pkgs; [
              bubblewrap
              dbus
              docker-client
              flatpak
              flatpak-builder
            ];
          };
        }
      );

      formatter = forAllSystems (system: nixpkgs.legacyPackages.${system}.nixfmt);
    };
}
