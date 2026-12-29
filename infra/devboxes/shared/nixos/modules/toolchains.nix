# Toolchains for builds and tests: Rust through rustup (the version in
# the repo's rust-toolchain.toml, installed on the data disk), bun,
# Python 3.12, git and sccache, the libraries Tauri apps link on Linux,
# plus justrust when that backend is on.
{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.devbox.toolchains;
  # The pinned toolchain CI uses. Each checkout's rust-toolchain.toml
  # still decides per job; rustup installs any other version on demand.
  rustToolchain = (lib.importTOML ../../../../../rust-toolchain.toml).toolchain;
  rustEnv = {
    RUSTUP_HOME = "/srv/devbox/rustup";
    CARGO_HOME = "/srv/devbox/cargo";
    RUSTUP_AUTO_INSTALL = "1";
  };

  # What Tauri 2 links on Linux (https://v2.tauri.app/start/prerequisites/).
  tauriLibs = with pkgs; [
    webkitgtk_4_1
    gtk3
    libsoup_3
    librsvg
    libayatana-appindicator
    openssl
  ];
  # NixOS has no /usr/lib/pkgconfig, so put the .pc files of these and of
  # everything they require in one directory. The build fails if
  # pkg-config cannot resolve one of them.
  tauriPkgConfig =
    pkgs.runCommand "devbox-tauri-pkgconfig"
      {
        nativeBuildInputs = [ pkgs.pkg-config ];
        buildInputs = tauriLibs;
      }
      ''
        mkdir -p $out
        for dir in $(echo "$PKG_CONFIG_PATH" | tr : ' '); do
          for pc in "$dir"/*.pc; do
            if [ -e "$pc" ]; then ln -sf "$pc" $out/; fi
          done
        done
        export PKG_CONFIG_PATH=$out
        for lib in webkit2gtk-4.1 javascriptcoregtk-4.1 gtk+-3.0 libsoup-3.0 \
          librsvg-2.0 ayatana-appindicator3-0.1 openssl; do
          pkg-config --print-errors --cflags --libs "$lib" > /dev/null
        done
      '';
  jobEnv = rustEnv // {
    PKG_CONFIG_PATH = "${tauriPkgConfig}";
    # GTK's .pc files ask for -lz without saying where zlib is, and NixOS
    # has no /usr/lib to find it in.
    LIBRARY_PATH = lib.makeLibraryPath [ pkgs.zlib ];
  };
in
{
  options.devbox = {
    backend = lib.mkOption {
      type = lib.types.enum [
        "cargo"
        "justrust"
      ];
      default = "cargo";
      description = ''
        Default build backend. `cargo` is stock cargo with sccache;
        `justrust` runs `cargo ...` commands as `justrust ...` and needs
        {option}`devbox.toolchains.justrustPackage`.
      '';
    };

    toolchains = {
      justrustPackage = lib.mkOption {
        type = lib.types.nullOr lib.types.package;
        default = null;
        description = ''
          The justrust package (https://github.com/1jehuang/justrust). It is
          not in nixpkgs; set this to turn on the justrust backend. When set,
          jobs may also pick it with `--backend justrust`.
        '';
      };

      preinstallRust = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = "Install the pinned Rust toolchain on boot, before the scheduler takes jobs.";
      };

      packages = lib.mkOption {
        type = lib.types.listOf lib.types.package;
        readOnly = true;
        description = "Everything a job can run; on the scheduler's PATH and on builder's.";
      };

      environment = lib.mkOption {
        type = lib.types.attrsOf lib.types.str;
        readOnly = true;
        description = "Environment for jobs and builder's shells (rustup and cargo homes, the search paths of pkg-config and the linker).";
      };
    };
  };

  config = {
    assertions = [
      {
        assertion = config.devbox.backend != "justrust" || cfg.justrustPackage != null;
        message = "devbox.backend = \"justrust\" needs devbox.toolchains.justrustPackage.";
      }
    ];

    devbox.toolchains.environment = jobEnv;
    devbox.toolchains.packages =
      with pkgs;
      [
        rustup
        sccache
        # Linker, C compiler and build tools for crates with build scripts.
        gcc
        gnumake
        cmake
        pkg-config
        perl
        bun
        python312
        git
        openssh
        curl
        jq
        bash
        coreutils
        findutils
        gnugrep
        gnused
        gawk
        gnutar
        gzip
        xz
        zstd
        unzip
        which
        procps
        util-linux
        # A screen for the desktop app's window, and hands for the system's
        # dialogs in its tests.
        xorg.xorgserver
        xvfb-run
        xdotool
      ]
      ++ lib.optional (cfg.justrustPackage != null) cfg.justrustPackage;

    environment.systemPackages = cfg.packages;
    environment.variables = jobEnv;

    # Prebuilt binaries that build scripts download (and rustup's own,
    # which nixpkgs patches) find a dynamic loader.
    programs.nix-ld.enable = true;

    systemd.services.devbox-rust-toolchain = lib.mkIf cfg.preinstallRust {
      description = "Install the pinned Rust toolchain for devbox jobs";
      wantedBy = [ "multi-user.target" ];
      requires = [ "devbox-storage.service" ];
      after = [
        "devbox-storage.service"
        "network-online.target"
      ];
      wants = [ "network-online.target" ];
      environment = rustEnv;
      path = [ pkgs.rustup ];
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
        User = "builder";
        Group = "builder";
        TimeoutStartSec = "20min";
      };
      script = ''
        rustup toolchain install ${lib.escapeShellArg rustToolchain.channel} \
          --profile minimal \
          ${lib.concatMapStringsSep " " (c: "--component ${lib.escapeShellArg c}") (
            rustToolchain.components or [ ]
          )}
        rustup default ${lib.escapeShellArg rustToolchain.channel}
      '';
    };
  };
}
