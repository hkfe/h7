# Toolchains for builds and tests: Rust through rustup (the version in
# the repo's rust-toolchain.toml, installed on the data disk), bun,
# Python 3.12, git and sccache, plus justrust when that backend is on.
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
  rustToolchain = (lib.importTOML ../../../../rust-toolchain.toml).toolchain;
  rustEnv = {
    RUSTUP_HOME = "/srv/devbox/rustup";
    CARGO_HOME = "/srv/devbox/cargo";
    RUSTUP_AUTO_INSTALL = "1";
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
        description = "Environment for jobs and builder's shells (rustup and cargo homes).";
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

    devbox.toolchains.environment = rustEnv;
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
      ]
      ++ lib.optional (cfg.justrustPackage != null) cfg.justrustPackage;

    environment.systemPackages = cfg.packages;
    environment.variables = rustEnv;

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
