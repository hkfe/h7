# The build scheduler (infra/devbox/scheduler) as a systemd service
# running as `builder`, with its config at /etc/devbox/scheduler.json and
# its socket at /run/devbox/scheduler.sock. `devbox-job` is on PATH for
# clients that ssh in as `builder`.
{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.devbox.scheduler;
  settings = cfg.settings // {
    inherit (config.devbox) backend;
  };
  int =
    description: default:
    lib.mkOption {
      type = lib.types.ints.unsigned;
      inherit default description;
    };
in
{
  options.devbox.scheduler = {
    package = lib.mkOption {
      type = lib.types.package;
      default = pkgs.callPackage ../scheduler-package.nix { };
      defaultText = lib.literalExpression "pkgs.callPackage ../scheduler-package.nix { }";
      description = "The devbox-scheduler package.";
    };

    # The keys of /etc/devbox/scheduler.json (the backend comes from
    # devbox.backend). Defaults suit the default size, Standard_F32as_v6:
    # 32 physical cores (no SMT) and 128 GB. 8 slots of 6 jobs oversubscribe
    # the cores 1.5x, which keeps them busy through cargo's serial steps
    # (linking, build scripts), and the memory floor holds new jobs back
    # before the box runs short.
    settings = {
      slots = int "Build slots, each with its own checkout and target dir." 8;
      jobs_per_slot = int "CARGO_BUILD_JOBS in each slot." 6;
      mem_floor_gb = int "No job starts while free memory is under this." 16;
      timeout_secs = int "Default hard limit for a job; it is killed after this." 3600;
      sccache_max_gb = int "sccache cache size." 100;
      disk_floor_gb = int "Below this much free disk, old slot target dirs are removed." 80;
    };
  };

  config = {
    environment.etc."devbox/scheduler.json".text = builtins.toJSON settings;

    environment.systemPackages = [ cfg.package ];

    systemd.services.devbox-scheduler = {
      description = "H7 devbox build scheduler";
      wantedBy = [ "multi-user.target" ];
      requires = [ "devbox-storage.service" ];
      after = [
        "devbox-storage.service"
        "devbox-rust-toolchain.service"
        "network-online.target"
      ];
      wants = [ "network-online.target" ];
      # Jobs inherit this environment and PATH.
      path = config.devbox.toolchains.packages;
      environment = config.devbox.toolchains.environment // {
        DEVBOX_CONFIG = "/etc/devbox/scheduler.json";
        DEVBOX_ROOT = "/srv/devbox";
        DEVBOX_RUN = "/run/devbox";
      };
      # A switch must not kill running jobs: a new scheduler takes over on
      # the next boot (the box deallocates when idle, so that is soon).
      restartIfChanged = false;
      serviceConfig = {
        ExecStart = lib.getExe' cfg.package "devbox-scheduler";
        User = "builder";
        Group = "builder";
        RuntimeDirectory = "devbox";
        RuntimeDirectoryMode = "0750";
        Restart = "on-failure";
        RestartSec = 5;
        LimitNOFILE = 65536;
        # Jobs run in this unit's cgroup, so stopping it stops them too;
        # the scheduler marks them failed on its next start.
        KillMode = "control-group";
      };
    };
  };
}
